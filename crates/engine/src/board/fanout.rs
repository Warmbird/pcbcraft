//! Outward through-via dog-bones for one peripheral surface-mount footprint.

use super::{
    clearance::{ClearanceQuery, ObjectKind, ObstacleId, Overlay, index},
    drc::Outline,
    footprint_rule_area::Restriction,
    geometry::Contour,
    track::{self, Track, Via},
    view::{BoardTarget, BoardView, CopperLayers, FootprintView, PadView},
};
use crate::{CommandError, Session, net_classes::Property, schematic::Point};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

/// Preview or apply the outward dog-bones for one footprint.
pub const FANOUT: &str = "pcb.fanout";
const MAX_PADS: usize = 128;

/// The only read-only mode. Malformed `dry_run` never gains read-only authority.
pub fn is_preview(command: &str, params: &Value) -> bool {
    command == FANOUT && params.as_object().is_some() && matches!(params.get("dry_run"), None | Some(Value::Bool(true)))
}

/// Proposed copper for one pad, without allocated document identities.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Dogbone {
    pub from: Point,
    pub via_at: Point,
    pub layer: Uuid,
    pub width_nm: i64,
    pub via_diameter_nm: i64,
    pub via_drill_nm: i64,
}

/// The reason an individual pad did not receive a dog-bone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    NoNet,
    AlreadyRouted,
    UnsupportedPad,
    RuleConflict,
    CopperClearance,
    RuleArea,
    BoardEdge,
    Capacity,
}

/// A pad has either one exact candidate or an explicit reason it was omitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum PadOutcome {
    Fanned(Dogbone),
    Skipped(Skip),
}

/// Deterministic, disposable result scoped to one board, revision and footprint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub board: BoardTarget,
    pub revision: u64,
    pub footprint: String,
    pub pads: BTreeMap<String, PadOutcome>,
}

/// A footprint-local frame; side selection uses resolved board geometry, including bottom-side mirroring.
struct Frame {
    origin: Point,
    axes: [(f64, f64); 4],
    outer_row: [f64; 4],
    outer_copper: [f64; 4],
}

impl Frame {
    /// Project board points on a footprint axis, with the origin removed before rotation.
    fn projection(&self, point: Point, side: usize) -> f64 {
        let (x, y) = self.axes[side];
        (point.x_nm - self.origin.x_nm) as f64 * x + (point.y_nm - self.origin.y_nm) as f64 * y
    }

    /// Measure the pad ring in four directions. Rectangular land corners conservatively bound curved lands.
    fn new(footprint: &FootprintView<'_>) -> Self {
        let (sin, cos) = f64::from(footprint.rotation).to_radians().sin_cos();
        let mut frame = Self {
            origin: footprint.position,
            axes: [(cos, -sin), (sin, cos), (-cos, sin), (-sin, -cos)],
            outer_row: [f64::NEG_INFINITY; 4],
            outer_copper: [f64::NEG_INFINITY; 4],
        };
        for pad in footprint.pads.iter().filter(|pad| !pad.through_hole) {
            if let Some(corners) = pad.copper {
                for side in 0..4 {
                    frame.outer_row[side] = frame.outer_row[side].max(frame.projection(pad.center, side));
                    for corner in corners {
                        frame.outer_copper[side] = frame.outer_copper[side].max(frame.projection(corner, side));
                    }
                }
            }
        }
        frame
    }

    /// A peripheral land reaches the extreme center line on exactly one side. Test the land's
    /// projected extent, not exact center collinearity; interior and two-sided corner lands are refused.
    fn side(&self, pad: &PadView) -> Option<usize> {
        let corners = pad.copper?;
        let mut sides = (0..4).filter(|&side| {
            self.outer_row[side] + self.outer_row[(side + 2) % 4] > 4.
                && corners.iter().any(|&p| self.projection(p, side) + 2. >= self.outer_row[side])
        });
        let side = sides.next()?;
        sides.next().is_none().then_some(side)
    }

    /// Put the entire via beyond the copper ring. The extra two nanometres cover coordinate rounding.
    fn endpoint(&self, start: Point, side: usize, diameter: i64, spacing: i64, row: u8) -> Point {
        let distance = self.outer_copper[side] - self.projection(start, side)
            + diameter as f64 / 2.
            + spacing as f64
            + 2.
            + f64::from(row) * (diameter + spacing + 2) as f64;
        let (x, y) = self.axes[side];
        Point { x_nm: start.x_nm + (x * distance).round() as i64, y_nm: start.y_nm + (y * distance).round() as i64 }
    }
}

/// The immutable geometry and small added-copper overlay used for one footprint.
pub(crate) struct Planner {
    query: Arc<ClearanceQuery>,
    overlay: Overlay<'static>,
    layers: [Uuid; 2],
    outline: Outline,
    outline_edges: index::Tree,
    frame: Frame,
    footprint: FootprintView<'static>,
    sources: BTreeMap<String, usize>,
    wanted: BTreeSet<String>,
    already_routed: BTreeSet<usize>,
    next_object: usize,
    next_pad: usize,
    available: usize,
    outcomes: BTreeMap<String, PadOutcome>,
}

/// Reject unsupported board setups, missing outlines, or ineligible footprints before building
/// the full board obstacle index.
pub(in crate::board) fn check_supported(view: BoardView<'_>, footprint: &str) -> Result<([Uuid; 2], Outline, FootprintView<'static>), CommandError> {
    let layers: Vec<_> =
        view.layers().into_iter().filter(|layer| layer.purpose == super::setup::LayerPurpose::Copper).map(|layer| layer.id).collect();
    let [front, back] = layers[..] else {
        return Err(CommandError::Unavailable("Peripheral fan-out requires exactly two copper layers.".into()));
    };
    if !view.zones().is_empty() {
        return Err(CommandError::Unavailable("Peripheral fan-out does not yet support boards with copper zones.".into()));
    }
    let outline = view.outline_edges();
    if outline.polygons.is_empty() {
        return Err(CommandError::Unavailable("Peripheral fan-out requires a closed Board Outline.".into()));
    }
    let footprint = view.footprint(footprint).ok_or_else(|| CommandError::NotFound("unknown placed footprint".into()))?.into_owned();
    if footprint.pending_removal || footprint.pads.is_empty() || footprint.pads.len() > MAX_PADS {
        return Err(CommandError::InvalidParams(format!("Choose a current footprint with 1–{MAX_PADS} pads.")));
    }
    Ok(([front, back], outline, footprint))
}

impl Planner {
    /// Resolve the supported geometry once, then index contacts and plan pads in separate batches.
    pub(crate) fn new(query: Arc<ClearanceQuery>, footprint: &str) -> Result<Self, CommandError> {
        let view = query.authority().view().ok_or_else(|| CommandError::NotFound("unknown board target".into()))?;
        let (layers, outline, footprint) = check_supported(view, footprint)?;
        let outline_edges = outline.edge_tree();
        let wanted = footprint.pads.iter().map(|pad| format!("{}:{}", footprint.id, pad.number)).collect();
        let available = track::MAX_TRACKS.saturating_sub(view.tracks().len()).min(track::MAX_VIAS.saturating_sub(view.vias().len()));
        let frame = Frame::new(&footprint);
        Ok(Self {
            overlay: Overlay::shared(Arc::clone(&query), MAX_PADS * 2),
            query,
            layers,
            outline,
            outline_edges,
            frame,
            footprint,
            sources: BTreeMap::new(),
            wanted,
            already_routed: BTreeSet::new(),
            next_object: 0,
            next_pad: 0,
            available,
            outcomes: BTreeMap::new(),
        })
    }

    /// Completed object-scan and per-pad units for progress reporting.
    pub(crate) fn completed(&self) -> usize {
        self.next_object.saturating_add(self.next_pad)
    }

    /// Total object-scan and per-pad units for progress reporting.
    pub(crate) fn total(&self) -> usize {
        self.query.objects().len().saturating_add(self.footprint.pads.len())
    }

    /// Walk source records once. After indexing, try at most one pad per yield; each pad tries
    /// at most three sites against the same source index and retained overlay.
    pub(crate) fn step(&mut self, budget: usize) -> Result<Option<Plan>, CommandError> {
        if self.next_object < self.query.objects().len() {
            let end = self.next_object.saturating_add(budget).min(self.query.objects().len());
            for (offset, object) in self.query.objects()[self.next_object..end].iter().enumerate() {
                match object.kind {
                    ObjectKind::Track | ObjectKind::Via => {
                        self.already_routed.insert(object.island);
                    }
                    ObjectKind::Pad if self.wanted.contains(&object.name) => {
                        self.sources.insert(object.name.clone(), self.next_object + offset);
                    }
                    _ => {}
                }
            }
            self.next_object = end;
            return Ok(None);
        }
        if let Some(pad) = self.footprint.pads.get(self.next_pad).cloned() {
            let outcome = self.pad(&pad, self.next_pad)?;
            if matches!(outcome, PadOutcome::Fanned(_)) {
                self.available -= 1;
            }
            self.outcomes.insert(pad.number, outcome);
            self.next_pad += 1;
            return Ok(None);
        }
        Ok(Some(Plan {
            board: self.footprint.board,
            revision: self.query.authority().revision(),
            footprint: self.footprint.id.clone(),
            pads: std::mem::take(&mut self.outcomes),
        }))
    }

    /// Give unsupported lands and electrical refusals explicit report reasons.
    fn pad(&mut self, pad: &PadView, ordinal: usize) -> Result<PadOutcome, CommandError> {
        let name = format!("{}:{}", self.footprint.id, pad.number);
        let (Some(CopperLayers::Resolved { layers, .. }), Some(&source)) = (&pad.copper_layers, self.sources.get(&name)) else {
            return Ok(PadOutcome::Skipped(Skip::UnsupportedPad));
        };
        let Some(side) = self.frame.side(pad).filter(|_| !pad.through_hole && layers.len() == 1) else {
            return Ok(PadOutcome::Skipped(Skip::UnsupportedPad));
        };
        let object = &self.query.objects()[source];
        match object.intended_nets.len() {
            _ if self.already_routed.contains(&object.island) => Ok(PadOutcome::Skipped(Skip::AlreadyRouted)),
            0 => Ok(PadOutcome::Skipped(Skip::NoNet)),
            1 if self.available == 0 => Ok(PadOutcome::Skipped(Skip::Capacity)),
            1 => self.dogbone(pad, source, layers[0], side, ordinal),
            _ => Ok(PadOutcome::Skipped(Skip::RuleConflict)),
        }
    }
    /// Resolve sizes using the addressed pad's captured policy, with board preferences as the fallback.
    fn sizes(&self, object: &str) -> Result<(i64, i64, i64, i64, i64), CommandError> {
        let authority = self.query.authority();
        let rule = authority.rules().values;
        if let Some(policy) = authority.class_rules().and_then(|context| context.rules_for(object)) {
            let (diameter, drill) = policy.via_sizes(None, None)?;
            return Ok((policy.track_width(None)?, diameter, drill, policy.clearance_nm()?, policy.value(Property::EdgeClearanceNm)?));
        }
        let (width, diameter, drill) = (rule.preferred_track_width_nm, rule.preferred_via_diameter_nm, rule.preferred_via_drill_nm);
        rule.validate_sizes(width, diameter, drill).map_err(CommandError::InvalidParams)?;
        Ok((width, diameter, drill, rule.clearance_nm, rule.edge_clearance_nm))
    }

    /// Disallow contact with any other shape in this slice, even where the shared query
    /// permits a same-net connection. Joining existing planes is a separate operation.
    fn clear(&self, contour: &Contour, layers: &[Uuid], source: usize) -> Result<bool, CommandError> {
        Ok(self
            .overlay
            .probe(contour, layers, Some(ObstacleId::Source(source)))?
            .decisions
            .iter()
            .all(|decision| !decision.touches && !decision.conflicting_nets && !decision.clearance_violation))
    }

    /// Try the nearest outward site first and at most two staggered rows, retaining the first clear pair.
    fn dogbone(&mut self, pad: &PadView, source: usize, layer: Uuid, side: usize, ordinal: usize) -> Result<PadOutcome, CommandError> {
        let object = &self.query.objects()[source];
        let Ok((width, diameter, drill, spacing, edge)) = self.sizes(&object.name) else {
            return Ok(PadOutcome::Skipped(Skip::RuleConflict));
        };
        let mut reason = Skip::BoardEdge;
        for row in 0..3 {
            let via_at = self.frame.endpoint(pad.center, side, diameter, spacing, row);
            if !crate::wire::valid_point(&via_at) {
                continue;
            }
            let track = Contour::segment(pad.center, via_at, width)?;
            let via = Contour::capsule(via_at, via_at, diameter as f64 / 2.);
            if !self.outline.allows_copper_indexed(&self.outline_edges, &track, edge)
                || !self.outline.allows_copper_indexed(&self.outline_edges, &via, edge)
            {
                continue;
            }
            if self.query.authority().restricted_area(&track, &[layer], Restriction::Tracks)?.is_some()
                || self.query.authority().restricted_area(&via, &self.layers, Restriction::Vias)?.is_some()
            {
                if reason == Skip::BoardEdge {
                    reason = Skip::RuleArea;
                }
                continue;
            }
            if !self.clear(&track, &[layer], source)? || !self.clear(&via, &self.layers, source)? {
                reason = Skip::CopperClearance;
                continue;
            }
            // These UUIDs address only this private overlay. Selected copper gets real IDs on Apply.
            self.overlay.add(Uuid::from_u128(2 * ordinal as u128 + 1), track, vec![layer], Some(source))?;
            self.overlay.add(Uuid::from_u128(2 * ordinal as u128 + 2), via, self.layers.to_vec(), Some(source))?;
            return Ok(PadOutcome::Fanned(Dogbone {
                from: pad.center,
                via_at,
                layer,
                width_nm: width,
                via_diameter_nm: diameter,
                via_drill_nm: drill,
            }));
        }
        Ok(PadOutcome::Skipped(reason))
    }
}

/// Construct ordinary track and via records for both preview validation and Apply. The worker
/// validates the complete replacement snapshot even for previews, then discards its candidate.
pub(crate) fn candidate(snapshot: &crate::Project, plan: &Plan) -> Result<(Option<crate::Project>, BTreeSet<Uuid>), CommandError> {
    if !plan.pads.values().any(|outcome| matches!(outcome, PadOutcome::Fanned(_))) {
        return Ok((None, BTreeSet::new()));
    }
    let mut candidate = snapshot.clone();
    let mut tracks = candidate.board.tracks.clone();
    let mut vias = candidate.board.vias.clone();
    let mut added = BTreeSet::new();
    for dogbone in plan.pads.values().filter_map(|outcome| match outcome {
        PadOutcome::Fanned(dogbone) => Some(dogbone),
        PadOutcome::Skipped(_) => None,
    }) {
        let (track_id, via_id) = (crate::fresh_id()?, crate::fresh_id()?);
        tracks.push(Track {
            id: track_id,
            locked: false,
            layer: dogbone.layer,
            width_nm: dogbone.width_nm,
            start: dogbone.from,
            end: dogbone.via_at,
        });
        vias.push(Via {
            id: via_id,
            net_assignment: None,
            locked: false,
            at: dogbone.via_at,
            diameter_nm: dogbone.via_diameter_nm,
            drill_nm: dogbone.via_drill_nm,
            test_points: Default::default(),
        });
        added.extend([track_id, via_id]);
    }
    track::validate(&candidate, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    let board = Arc::make_mut(&mut candidate.board);
    board.tracks = tracks;
    board.vias = vias;
    Ok((Some(candidate), added))
}

impl Session {
    /// Headless and synchronous callers drain the same job used by the editor workers.
    pub(crate) fn fanout(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(FANOUT, params)?;
        while !job.step(1024) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Fan-out was not prepared".into()))?;
        let (_, report) = self.commit_copper_edit_with_report(prepared)?;
        report.ok_or_else(|| CommandError::Unavailable("Fan-out report is unavailable".into()))
    }
}
