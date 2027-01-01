//! A map handoff is distinct from the legacy bare-board export. Generate its assembly
//! tables and check summaries from the same immutable project as its plots.
use super::{Archive, BoardView, Content, Fabrication, FabricationOptions, Manifest, Project, RunRecord, part_layers, run, zip_with_manifest};
use crate::board::{assembly, fill::Fill, view::BoardTarget};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

fn default_erc_scope() -> String {
    "base_population".into()
}

fn hash_edges(hasher: &mut Sha256, edges: &[pcbcraft_geometry::planar::Edge]) {
    hasher.update(edges.len().to_le_bytes());
    for edge in edges {
        match edge {
            pcbcraft_geometry::planar::Edge::Line { start_nm: [x, y] } => {
                hasher.update([0u8]);
                hasher.update(x.to_bits().to_le_bytes());
                hasher.update(y.to_bits().to_le_bytes());
            }
            pcbcraft_geometry::planar::Edge::Arc { start_nm: [sx, sy], center_nm: [cx, cy], radius_nm, sweep_rad } => {
                hasher.update([1u8]);
                hasher.update(sx.to_bits().to_le_bytes());
                hasher.update(sy.to_bits().to_le_bytes());
                hasher.update(cx.to_bits().to_le_bytes());
                hasher.update(cy.to_bits().to_le_bytes());
                hasher.update(radius_nm.to_bits().to_le_bytes());
                hasher.update(sweep_rad.to_bits().to_le_bytes());
            }
        }
    }
}

/// Deterministic SHA-256 digest of a completed copper fill's retained geometry and clearances,
/// independent of in-memory fill generation counters.
pub(crate) fn fill_digest(fill: &Fill) -> Result<String, String> {
    let mut hasher = Sha256::new();
    hasher.update(fill.zones.len().to_le_bytes());
    for zone in &fill.zones {
        hasher.update(zone.id.as_bytes());
        hasher.update(zone.net.as_bytes());
        hasher.update(zone.layer.as_bytes());
        hasher.update(zone.clearance_nm.to_le_bytes());
        hasher.update(zone.edge_clearance_nm.to_le_bytes());
        hasher.update(zone.islands.len().to_le_bytes());
        for island in &zone.islands {
            let boundaries = island.region.boundaries().map_err(|error| error.to_string())?;
            hasher.update(boundaries.len().to_le_bytes());
            for boundary in boundaries {
                hash_edges(&mut hasher, &boundary.outer);
                hasher.update(boundary.holes.len().to_le_bytes());
                for hole in &boundary.holes {
                    hash_edges(&mut hasher, hole);
                }
            }
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Check results apply only to this logical snapshot, never to a later live revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub target: BoardTarget,
    pub snapshot_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill_sha256: Option<String>,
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
    #[serde(default = "default_erc_scope")]
    pub erc_scope: String,
    pub erc_findings: usize,
    pub drc_violations: usize,
    pub drc_fingerprint: Value,
    pub effective_rules: Value,
    pub freshness: String,
    pub accepted_findings: Vec<serde_json::Value>,
}

impl Handoff {
    /// Compare logical documents and copper fill content, not a session-local counter.
    pub fn matches(&self, project: Arc<Project>) -> Result<bool, String> {
        Ok(self.fill_matches(&project) && self.snapshot_sha256 == format!("{:x}", run::snapshot_digest(project)?))
    }

    /// Compare the recorded copper fill digest with the open project's current completed fill.
    pub fn fill_matches(&self, project: &Project) -> bool {
        project.board_view(self.target).is_some_and(|view| match &self.fill_sha256 {
            Some(expected) => view.completed_zone_fill().and_then(|(_, fill)| fill_digest(&fill).ok()).as_deref() == Some(expected.as_str()),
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
    neutral_net_names: bool,
) -> Result<(Manifest, Option<Archive>), String> {
    let project = view.project();
    let variant = project.selected_variant(&json!({"variant":options.variant})).map_err(|error| error.to_string())?;
    assembly::unsynchronized(project).map_err(|error| error.to_string())?;
    if fabrication.files.iter().any(|file| file.name.ends_with("-Assembly_Top.gbr") || file.name.ends_with("-Assembly_Bottom.gbr")) {
        // Only parts this build lists in the X3 layers can disagree with Placement.csv.
        for placement in project.board.footprints() {
            if part_layers::lists_part(project, placement, variant) && view.assembly_centroid(placement) != placement.reference_point() {
                return Err(
                    "Drill-map handoff with Gerber X3 assembly layers cannot combine an adopted centroid correction with profile-free Placement.csv; export without assembly layers or use pcb.export_assembly with the assembly profile."
                        .into(),
                );
            }
        }
    }
    let tables = assembly::Tables::new(project, variant).map_err(|error| error.to_string())?;
    let stem = match content {
        Some(content) => format!("{}{}", content.file_stem, assembly::variant_suffix(project, variant)),
        None => assembly::stem(project, variant),
    };
    tables.check_assembly_references().map_err(|error| error.to_string())?;
    let columns = content.and_then(|c| c.placement_columns.clone()).unwrap_or_else(assembly::PlacementColumn::defaults);
    fabrication.files.extend(tables.files(&stem, fabrication.origin, None, &columns));
    let snapshot_sha256 = match record {
        Some(run) => run.snapshot_sha256.clone(),
        None => format!("{:x}", run::snapshot_digest(Arc::new(project.clone()))?),
    };
    let fill_sha256 = if view.zones().is_empty() {
        None
    } else {
        let (_, fill) = view.completed_zone_fill().ok_or("Pour copper before generating a checked drill-map handoff.")?;
        Some(fill_digest(&fill)?)
    };
    let effective = view.effective_rules();
    let drc = view.check_design(effective.values);
    if drc.counts.get(&crate::board::drc::Kind::UnsupportedGeometry).copied().unwrap_or(0) > 0 {
        let detail = drc
            .violations
            .iter()
            .find(|issue| issue.kind == crate::board::drc::Kind::UnsupportedGeometry)
            .map_or("board contains unsupported geometry.", |issue| issue.message.as_str());
        return Err(format!("Drill-map DRC unavailable: {detail}"));
    }
    let erc = crate::erc::run(project, record.map_or(0, |run| run.revision));
    let mut manifest = Manifest::from_outputs(&fabrication.files, content.is_some());
    manifest.neutral_net_names = neutral_net_names;
    manifest.variant = options.variant;
    manifest.skip_unfitted_paste = options.skip_unfitted_paste;
    manifest.set_fabrication_origin(fabrication.origin.record()?);
    if erc.waived_truncated {
        return Err("The drill-map handoff cannot list all accepted ERC findings.".into());
    }
    manifest.handoff = Some(Handoff {
        target: view.target,
        snapshot_sha256,
        fill_sha256,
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
        erc_scope: default_erc_scope(),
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

/// One read-only snapshot job for deferred `pcb.export_fabrication` with `drill_maps: true`.
pub struct ExportJob {
    source: crate::board::work::Source,
    params: Value,
    recipe: Option<super::CapturedRun>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    result: Option<Result<Value, crate::CommandError>>,
}

impl crate::Session {
    /// Capture snapshot authority and validated parameters for a deferred drill-map fabrication
    /// export, leaving DRC, ERC, plot generation and ZIP assembly to the background worker.
    pub fn drill_map_export_job(&self, params: &Value) -> Result<ExportJob, crate::CommandError> {
        self.authorize_command(super::EXPORT_FABRICATION)?;
        self.refuse_stale(super::EXPORT_FABRICATION, params)?;
        self.validate_project_command(super::EXPORT_FABRICATION, params)?;
        let snapshot = self.snapshot().ok_or_else(|| crate::CommandError::Unavailable("No project is open.".into()))?;
        let recipe_id = super::requested_recipe(params)?;
        let board = params.get("board").and_then(Value::as_str);
        let configured_board = params.get("configuration").and_then(|c| c.get("board")).and_then(Value::as_str);
        let recipe_board =
            recipe_id.and_then(|id| snapshot.output_recipes().iter().find(|saved| saved.id == id)).map(|saved| saved.content.board.to_string());
        let target = snapshot.resolve_board(board.or(configured_board).or(recipe_board.as_deref()))?;
        let view = snapshot.board_view(target).ok_or_else(|| crate::CommandError::Unavailable("Board unavailable.".into()))?;
        let (fill_authority, fill_slot_stamp) = if view.zones().is_empty() {
            (snapshot.fill_authority(), None)
        } else {
            let (authority, observation) = view.observe_zone_fill();
            let stamp = match observation {
                crate::board::fill::FillObservation::Ready { stamp, .. } | crate::board::fill::FillObservation::Failed { stamp, .. } => Some(stamp),
                _ => None,
            };
            (authority, stamp)
        };
        let recipe = match recipe_id {
            Some(id) => {
                let capture = self.capture_fabrication_run(id, self.revision(), None)?;
                if capture.target() != target {
                    return Err(crate::CommandError::InvalidParams("The output recipe belongs to a different board.".into()));
                }
                Some(capture)
            }
            None => None,
        };
        let effective = view.effective_rules();
        Ok(ExportJob {
            source: crate::board::work::Source {
                snapshot,
                fill_authority,
                fill_slot_stamp,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target,
                effective,
            },
            params: params.clone(),
            recipe,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            result: None,
        })
    }
}

impl ExportJob {
    pub fn source(&self) -> &crate::board::work::Source {
        &self.source
    }

    pub fn cancellation(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.cancel.clone()
    }

    pub fn progress(&self) -> crate::board::work::Progress {
        crate::board::work::Progress { stage: "Exporting drill-map fabrication", completed: usize::from(self.result.is_some()), total: 1 }
    }

    pub fn run(&mut self) {
        if self.cancel.load(std::sync::atomic::Ordering::Relaxed) || !self.source.fill_current() {
            return;
        }
        let report = match &self.recipe {
            Some(capture) => super::fabrication_recipe_report(&self.source.snapshot, &self.params, capture),
            None => self.source.snapshot.export_fabrication_report(&self.params),
        };
        self.result = Some(report.map(|fabrication| json!({"revision": self.source.revision(), "fabrication": fabrication})));
    }

    pub fn take_result(&mut self) -> Option<Result<Value, crate::CommandError>> {
        let result = self.result.take()?;
        (!self.cancel.load(std::sync::atomic::Ordering::Relaxed) && self.source.fill_current()).then_some(result)
    }
}
