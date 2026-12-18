//! A map handoff is distinct from the legacy bare-board export. Generate its assembly
//! tables and check summaries from the same immutable project as its plots.
use super::{Archive, BoardView, Content, Fabrication, FabricationOptions, Manifest, Project, RunRecord, run, zip_manifest};
use crate::board::{assembly, view::BoardTarget};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// Check results apply only to this logical snapshot, never to a later live revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub target: BoardTarget,
    pub snapshot_sha256: String,
    pub configuration: Option<Content>,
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
    pub accepted_findings: Vec<String>,
}

impl Handoff {
    /// Compare logical documents, not a revision counter that may repeat across openings.
    pub fn matches(&self, project: Arc<Project>) -> Result<bool, String> {
        Ok(project.board_target() == Some(self.target) && self.snapshot_sha256 == format!("{:x}", run::snapshot_digest(project)?))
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
    fabrication.files.extend(tables.files(&stem, fabrication.origin, None).map_err(|error| error.to_string())?);
    let snapshot_sha256 = match record {
        Some(run) => run.snapshot_sha256.clone(),
        None => format!("{:x}", run::snapshot_digest(Arc::new(project.clone()))?),
    };
    let effective = view.effective_rules();
    let drc = view.check_design(effective.values);
    let erc = crate::erc::run(project, record.map_or(0, |run| run.revision));
    let mut manifest = Manifest::from_outputs(&fabrication.files, content.is_some());
    manifest.handoff = Some(Handoff {
        target: view.target,
        snapshot_sha256,
        configuration: content.cloned(),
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
        accepted_findings: Vec::new(),
    });
    let archive = Archive::reviewed(zip_manifest(&fabrication.files, &manifest)?)?;
    Ok((manifest, Some(archive)))
}
