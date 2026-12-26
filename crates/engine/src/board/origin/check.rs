//! Read-only check that groups manufacturing outputs by physical frame.

use super::{Frame, OriginRecord, Resolved, record_schema};
use crate::{
    CommandError, Session,
    board::{
        assembly::{self, variants::Variant},
        fabrication::{GerberSource, Manifest, read_manifest_from_zip, review::connectivity::MAX_TRANSPORT_BYTES},
        output_recipe::Recipe,
        view::BoardView,
    },
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Compare recorded coordinate origins across manufacturing outputs without editing the project.
pub const CHECK_OUTPUT_ORIGINS: &str = "pcb.check_output_origins";
/// Finding code emitted once per displaced frame.
pub const MIXED_ORIGINS_CODE: &str = "mixed_origins";
/// Maximum number of explicit output origin entries accepted in one command call.
pub const MAX_OUTPUTS: usize = 64;
/// Maximum byte length of an output's display name.
pub const MAX_OUTPUT_NAME: usize = 1024;

/// One named manufacturing output and the coordinate origin recorded for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputOrigin {
    pub name: String,
    #[serde(default, deserialize_with = "super::read_record")]
    pub origin: Option<OriginRecord>,
}

impl OutputOrigin {
    /// Validate that the name is non-empty within bounds and the origin point is in range.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() || self.name.len() > MAX_OUTPUT_NAME {
            return Err(format!("Output name must be 1 to {MAX_OUTPUT_NAME} bytes."));
        }
        self.origin.map_or(Ok(()), |origin| origin.validate())
    }
}

/// One displaced frame compared with the largest aligned group. Output and origin
/// arrays are parallel, with the reference outputs first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MixedOriginFinding {
    pub code: &'static str,
    pub severity: &'static str,
    pub outputs: Vec<String>,
    pub origins: Vec<OriginRecord>,
    pub reference_count: usize,
    /// Shift of the same feature in the displaced files, viewed from above (X right, Y up).
    pub offset: crate::schematic::Point,
    pub units: &'static str,
    pub message: String,
}

/// Report returned by [`check_output_origins`] and [`CHECK_OUTPUT_ORIGINS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OriginCheckReport {
    pub outputs: Vec<OutputOrigin>,
    pub findings: Vec<MixedOriginFinding>,
    pub unverified: Vec<String>,
    pub status: &'static str,
}

/// An output whose origin could not be worked out, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct UnverifiedOutput {
    name: String,
    reason: String,
}

/// The origin check an export returns with its files: those files against the ones the current
/// settings would give for the other kind of export.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ExportOriginCheck {
    #[serde(flatten)]
    report: OriginCheckReport,
    /// One entry for each name in the report's `unverified`, sorted the same way.
    unverified_reasons: Vec<UnverifiedOutput>,
}

/// A named output with its origin, or why that is unknown.
type NamedOrigin = (String, Result<OriginRecord, String>);

/// Marks an output that this export did not write.
const NOT_GENERATED: &str = "(not generated, from current settings)";

/// Run the shared origin check on the files of one export, `exported`, and on the outputs the
/// current settings would give, `current`, whose names are marked as not generated.
fn check_export_origins(exported: Vec<NamedOrigin>, current: Vec<NamedOrigin>) -> ExportOriginCheck {
    let exported_count = exported.len();
    let current = current.into_iter().map(|(name, origin)| (format!("{name} {NOT_GENERATED}"), origin));
    let mut unverified_reasons = Vec::new();
    let outputs: Vec<_> = exported
        .into_iter()
        .chain(current)
        .map(|(name, origin)| {
            let origin = origin.map_err(|reason| unverified_reasons.push(UnverifiedOutput { name: name.clone(), reason })).ok();
            OutputOrigin { name, origin }
        })
        .collect();
    unverified_reasons.sort_by(|a, b| a.name.cmp(&b.name));
    let mut report = compare(&outputs, exported_count);
    for finding in &mut report.findings {
        finding.message.push_str(" Files marked \"not generated\" are what the current settings would give; the others are from this export.");
    }
    ExportOriginCheck { report, unverified_reasons }
}

impl GerberSource<'_> {
    /// Name the files this source would give by what it selects.
    fn describe(self, recipes: &[Recipe]) -> String {
        let content = match self {
            Self::Defaults => return "default Gerber and drill files".into(),
            Self::Configuration(content) => content,
            Self::Recipe(recipe) => &recipe.content,
        };
        let files = match (content.gerber_layers.is_empty(), content.drill) {
            (false, true) => "Gerber and drill files",
            (false, false) => "Gerber files",
            (true, _) => "drill files",
        };
        match self {
            Self::Recipe(recipe) => {
                // Recipe IDs are unique, but names and file stems need not be.
                let label = format!("{files} of recipe \"{}\"", content.name);
                if recipes.iter().any(|other| other.id != recipe.id && other.content.name == content.name) {
                    format!("{label} ({})", recipe.id)
                } else {
                    label
                }
            }
            _ => format!("{files} of this configuration"),
        }
    }
}

impl BoardView<'_> {
    /// Compare generated fabrication files with the placement file `recipe` would give, or without
    /// one with the placement file of an export without recipe or configuration.
    pub(in crate::board) fn fabrication_origin_check(
        self,
        manifest: &Manifest,
        recipe: Option<&Recipe>,
        variant: Option<&Variant>,
    ) -> ExportOriginCheck {
        let exported = manifest
            .coordinate_members()
            .map(|(name, origin)| (name.to_owned(), origin.ok_or_else(|| "The file has no recorded origin.".to_owned())))
            .collect();
        let project = self.project();
        let (stem, origin) = match recipe {
            Some(saved) => (format!("{}{}", saved.content.file_stem, assembly::variant_suffix(project, variant)), self.recipe_assembly_origin(saved)),
            None => (assembly::stem(project, variant), self.placement_origin()),
        };
        check_export_origins(exported, vec![(format!("{stem}-Placement.csv"), origin.and_then(Resolved::record))])
    }

    /// Compare a placement file with the Gerber and drill files `source` would give. Without a
    /// source, compare it with the default files and with those of each saved recipe of this
    /// board; a valid recipe always selects Gerber or drill files.
    pub(in crate::board) fn assembly_origin_check(
        self,
        placement: String,
        origin: Result<OriginRecord, String>,
        source: Option<GerberSource<'_>>,
    ) -> ExportOriginCheck {
        let recipes = self.project().output_recipes();
        let sources = match source {
            Some(source) => vec![source],
            None => {
                let saved = recipes.iter().filter(|recipe| recipe.content.board == self.target.board);
                std::iter::once(GerberSource::Defaults).chain(saved.map(GerberSource::Recipe)).collect()
            }
        };
        let current = sources.iter().map(|source| source.describe(recipes)).zip(self.gerber_origins(&sources)).collect();
        check_export_origins(vec![(placement, origin)], current)
    }
}

/// Group by the resolved physical origin, not the name used to select it. Break
/// equal-size ties by board X then Y; sort names inside each group for stable warnings.
pub fn check_output_origins(outputs: &[OutputOrigin]) -> OriginCheckReport {
    compare(outputs, 0)
}

/// [`check_output_origins`], with the group that holds the first `exported` outputs as the
/// reference whatever its size, so every finding names the files an export wrote. The files of
/// one export share one origin; with none, the largest group is the reference.
fn compare(outputs: &[OutputOrigin], exported: usize) -> OriginCheckReport {
    let anchor = outputs[..exported].iter().find_map(|output| Some(output.origin?.at)).map(|at| (at.x_nm, at.y_nm));
    let mut groups = BTreeMap::<_, Vec<(&str, OriginRecord)>>::new();
    let mut unverified = Vec::new();
    for output in outputs {
        if let Some(origin) = output.origin
            && origin.validate().is_ok()
            && let Some(frame) = origin.normalized()
        {
            groups.entry((frame.origin.x_nm, frame.origin.y_nm)).or_default().push((&output.name, origin));
        } else {
            unverified.push(output.name.clone());
        }
    }
    unverified.sort();
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(at, group)| (Some(*at) != anchor, std::cmp::Reverse(group.len())));
    let mut groups: Vec<_> = groups.into_iter().map(|(_, group)| group).collect();
    for group in &mut groups {
        group.sort_by_key(|&(name, origin)| (name, origin.kind));
    }
    let mut findings = Vec::new();
    if let Some((reference, others)) = groups.split_first() {
        for shifted in others {
            let offset = Frame { origin: shifted[0].1.at }.to_output(reference[0].1.at);
            let outputs: Vec<_> = reference.iter().chain(shifted).map(|&(name, _)| name.to_owned()).collect();
            let origins = reference.iter().chain(shifted).map(|&(_, origin)| origin).collect();
            let (base, moved) = outputs.split_at(reference.len());
            let message = format!(
                "{} ({}) relative to {} ({}): X {:+} nm, Y {:+} nm (top view, Y up).",
                moved.join(", "),
                shifted[0].1.describe(),
                base.join(", "),
                reference[0].1.describe(),
                offset.x_nm,
                offset.y_nm
            );
            findings.push(MixedOriginFinding {
                code: MIXED_ORIGINS_CODE,
                severity: "warning",
                outputs,
                origins,
                reference_count: reference.len(),
                offset,
                units: "nm",
                message,
            });
        }
    }
    let status = if !unverified.is_empty() || outputs.is_empty() {
        "unverified"
    } else if findings.is_empty() {
        "aligned"
    } else {
        "warning"
    };
    OriginCheckReport { outputs: outputs.to_vec(), findings, unverified, status }
}

/// JSON Schema for the `outputs` array parameter on [`CHECK_OUTPUT_ORIGINS`].
pub(crate) fn outputs_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "maxItems": MAX_OUTPUTS,
        "items": {
            "type": "object",
            "properties": {
                "name": {"type": "string", "minLength": 1, "maxLength": MAX_OUTPUT_NAME},
                "origin": record_schema()
            },
            "required": ["name"],
            "additionalProperties": false
        }
    })
}

/// Validate the `outputs` array parameter value.
pub(crate) fn parse_outputs(value: &Value) -> Result<Vec<OutputOrigin>, String> {
    let outputs: Vec<OutputOrigin> = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    if outputs.is_empty() || outputs.len() > MAX_OUTPUTS {
        return Err(format!("`outputs` must list 1 to {MAX_OUTPUTS} output origin records."));
    }
    for output in &outputs {
        output.validate()?;
    }
    Ok(outputs)
}

impl Session {
    /// Answer [`CHECK_OUTPUT_ORIGINS`] over any combination of a fabrication/assembly ZIP
    /// `package`, a saved output `recipe` on the board, and separately exported `outputs`.
    /// Edits nothing.
    pub(crate) fn check_output_origins_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;

        let package = params.get("package").filter(|value| !value.is_null());
        let package_name = params.get("package_name").filter(|value| !value.is_null());
        let recipe = params.get("recipe").filter(|value| !value.is_null());
        let outputs = params.get("outputs").filter(|value| !value.is_null());

        if package.is_none() && recipe.is_none() && outputs.is_none() {
            return Err(CommandError::InvalidParams("Specify at least one of `package`, `recipe` or `outputs`.".into()));
        }
        if package_name.is_some() && package.is_none() {
            return Err(CommandError::InvalidParams("`package_name` requires `package`.".into()));
        }

        let mut entries = Vec::new();

        if let Some(package) = package {
            let text = package.as_str().ok_or_else(|| CommandError::InvalidParams("`package` must be base64 text.".into()))?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(text)
                .map_err(|_| CommandError::InvalidParams("`package` must be the base64 of a manufacturing ZIP.".into()))?;
            if bytes.len() > MAX_TRANSPORT_BYTES {
                return Err(CommandError::InvalidParams("`package` must decode to at most 8 MiB.".into()));
            }
            let manifest = read_manifest_from_zip(&bytes).map_err(CommandError::InvalidParams)?;
            let name = match package_name {
                Some(value) => value
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= MAX_OUTPUT_NAME)
                    .ok_or_else(|| CommandError::InvalidParams(format!("`package_name` must be 1 to {MAX_OUTPUT_NAME} bytes.")))?
                    .to_owned(),
                None => "package".to_owned(),
            };
            // Exclude the two coordinate-free BOMs and bound expansion of untrusted manifests.
            for (member, origin) in manifest.coordinate_members() {
                if entries.len() >= 80 || member.is_empty() || member.len() > MAX_OUTPUT_NAME {
                    return Err(CommandError::InvalidParams("Invalid package member name or more than 80 outputs.".into()));
                }
                if let Some(record) = origin {
                    record.validate().map_err(CommandError::InvalidParams)?;
                }
                entries.push(OutputOrigin { name: format!("{name}/{member}"), origin });
            }
            if entries.is_empty() {
                entries.push(OutputOrigin { name, origin: None });
            }
        }

        if let Some(recipe) = recipe {
            let recipe_id = serde_json::from_value::<Uuid>(recipe.clone())
                .ok()
                .filter(|id| !id.is_nil())
                .ok_or_else(|| CommandError::InvalidParams("`recipe` must identify an output recipe by non-nil UUID.".into()))?;
            let saved = project
                .output_recipes()
                .iter()
                .find(|saved| saved.id == recipe_id)
                .ok_or_else(|| CommandError::InvalidParams(format!("Output recipe {recipe_id} is not saved in this project.")))?;
            if saved.content.board != target.board {
                return Err(CommandError::InvalidParams("The output recipe belongs to a different board.".into()));
            }
            // A stale layer, missing outline or unsupported selection cannot establish
            // the frame of a run. Keep the recipe visible without inventing defaults.
            let origin = if let Some(adoption) = &saved.content.assembly_profile {
                project.assembly_profiles().get(adoption).filter(|_| view.assembly_profiles().contains(adoption)).and_then(|profile| {
                    view.recipe_assembly_origin(saved).and_then(Resolved::record).ok().map(|record| record.with_bottom(profile.content.bottom_side))
                })
            } else {
                view.recipe_origin(saved).and_then(Resolved::record).ok()
            };
            entries.push(OutputOrigin { name: saved.content.name.clone(), origin });
        }

        if let Some(outputs) = outputs {
            entries.extend(parse_outputs(outputs).map_err(CommandError::InvalidParams)?);
        }

        let report = check_output_origins(&entries);
        serde_json::to_value(report).map_err(|error| CommandError::Unavailable(error.to_string()))
    }
}
