//! A map handoff is distinct from the legacy bare-board export. Generate its assembly
//! tables and check summaries from the same immutable project as its plots.
use super::{Archive, BoardView, Content, Fabrication, FabricationOptions, Manifest, Project, RunRecord, run, zip_with_manifest};
use crate::board::{assembly, view::BoardTarget};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

/// Check results apply only to this logical snapshot, never to a later live revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub target: BoardTarget,
    pub snapshot_sha256: String,
    pub fill_generation: Option<u64>,
    pub non_plated_drills: bool,
    pub configuration: Option<Content>,
    /// Resolved selection, including board-dependent filenames not knowable from layer IDs alone.
    pub required_members: BTreeSet<String>,
    pub recipe_capture: Option<Value>,
    pub origin: Value,
    pub units: String,
    pub variant: Option<Uuid>,
    pub drill_chart_offset_nm: i64,
    pub symbols: Value,
    pub erc_findings: usize,
    pub drc_violations: usize,
    pub drc_fingerprint: Value,
    pub effective_rules: Value,
    pub freshness: String,
    pub accepted_findings: Vec<serde_json::Value>,
}

impl Handoff {
    /// Compare logical documents, not a revision counter that may repeat across openings.
    pub fn matches(&self, project: Arc<Project>) -> Result<bool, String> {
        Ok(self.fill_matches(&project) && self.snapshot_sha256 == format!("{:x}", run::snapshot_digest(project)?))
    }

    /// Invalidate a cached comparison even when pouring did not edit the documents.
    pub fn fill_matches(&self, project: &Project) -> bool {
        project.board_view(self.target).is_some_and(|view| match self.fill_generation {
            Some(expected) => view.completed_zone_fill().is_some_and(|(generation, _)| generation == expected),
            None => view.zones().is_empty(),
        })
    }
}

pub(super) fn package(
    view: BoardView<'_>,
    fabrication: &mut Fabrication,
    options: FabricationOptions,
    content: Option<&Content>,
    record: Option<&RunRecord>,
) -> Result<(Manifest, Option<Archive>), String> {
    let project = view.project();
    let variant = project.selected_variant(&json!({"variant":options.variant})).map_err(|error| error.to_string())?;
    assembly::unsynchronized(project).map_err(|error| error.to_string())?;
    let tables = assembly::Tables::new(project, variant).map_err(|error| error.to_string())?;
    let stem = content.map_or_else(|| assembly::stem(project, variant), |content| content.file_stem.clone());
    tables.check_assembly_references().map_err(|error| error.to_string())?;
    let columns = content.and_then(|c| c.placement_columns.clone()).unwrap_or_else(assembly::PlacementColumn::defaults);
    fabrication.files.extend(tables.files(&stem, fabrication.origin, None, &columns));
    let snapshot_sha256 = match record {
        Some(run) => run.snapshot_sha256.clone(),
        None => format!("{:x}", run::snapshot_digest(Arc::new(project.clone()))?),
    };
    let fill_generation = if view.zones().is_empty() {
        None
    } else {
        Some(view.completed_zone_fill().ok_or("Pour copper before generating a checked drill-map handoff.")?.0)
    };
    let effective = view.effective_rules();
    let drc = view.check_design(effective.values);
    if let Some(issue) = drc.violations.iter().find(|issue| issue.kind == crate::board::drc::Kind::UnsupportedGeometry) {
        return Err(format!("Drill-map DRC unavailable: {}", issue.message));
    }
    let erc = crate::erc::run(project, record.map_or(0, |run| run.revision));
    let mut manifest = Manifest::from_outputs(&fabrication.files, content.is_some());
    manifest.variant = options.variant;
    manifest.set_fabrication_origin(fabrication.origin.record()?);
    if erc.waived_truncated {
        return Err("The drill-map handoff cannot list all accepted ERC findings.".into());
    }
    manifest.handoff = Some(Handoff {
        target: view.target,
        snapshot_sha256,
        fill_generation,
        non_plated_drills: fabrication.files.iter().any(|file| file.name.ends_with("-NPTH.drl")),
        configuration: content.cloned(),
        required_members: fabrication.files.iter().map(|file| file.name.clone()).collect(),
        recipe_capture: record.map(|run| {
            json!({
                "recipe":run.recipe, "recipe_sha256":run.recipe_sha256, "snapshot_id":run.snapshot_id,
                "source_revision":run.source_revision, "revision":run.revision, "captured_at_utc":run.captured_at_utc, "prior_drc":run.drc,
            })
        }),
        origin: json!(fabrication.origin),
        units: "mm".into(),
        variant: options.variant,
        drill_chart_offset_nm: options.drill_chart_offset_nm,
        symbols: json!(view.drill_map_symbols()),
        erc_findings: erc.total_findings,
        drc_violations: drc.total,
        drc_fingerprint: json!(drc.fingerprint),
        effective_rules: json!(effective),
        freshness: "current_at_capture".into(),
        accepted_findings: erc.waived.iter().map(|entry| json!({"erc":entry})).chain(drc.waived.iter().map(|entry| json!({"drc":entry}))).collect(),
    });
    let archive = Archive::reviewed(zip_with_manifest(&fabrication.files, &manifest)?)?;
    Ok((manifest, Some(archive)))
}
