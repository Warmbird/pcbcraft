//! Targeted one-click stitching of disconnected copper pour islands.
//!
//! Starts from the exact current retained fill and the same per-net reference and island
//! classification as the canvas (`Fill::island_connectivity`). For each floating or split
//! retained patch of the selected pour, searches deterministically for a legal through-via
//! site to physically reachable same-net copper on another copper layer (another layer of
//! the same multi-layer zone, another same-net zone, or same-net pads/tracks/arcs/vias in
//! the baseline reference component).
//!
//! Every candidate via is verified by refilling and running a complete, cancellable DRC
//! check on a private board clone: incomplete or truncated checks fail closed, regressions
//! relative to baseline DRC are rejected, and every reported repair must physically join
//! the original baseline reference terminals (never merely a newly assigned via or a
//! re-ranked component, and never comparing transient component IDs across fills).
use super::region::{
    BaselineSummary, BrowserChannel, Prepared, PreparedIsland, check_cancel, compute_fill_and_diagnostics, evaluate_candidate_with_fill,
    flagged_vias, incomplete_verification_error, island_covers_disk, optional, run_check_incremental,
};
use crate::{
    CommandError, Project, Session,
    board::{
        class_rules,
        clearance::{BoardGeometry, ObjectKind, RouteBatch, index::BlockedTree},
        drc::{self, Kind, Report},
        fill::{self, Fill, IslandComponent, IslandStatus, diagnostics_for_fill_incremental},
        footprint_rule_area::{CopperKeepouts, Restriction},
        geometry::Contour,
        track::{self, CopperItems, Land, Via, preparation::CopperEditJob},
        via_nets,
        view::{BoardTarget, BoardView},
        work::yield_unit,
    },
    nets::NetAddress,
    schematic::Point,
};
use pcbcraft_geometry::planar::{Operation, Regions};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, atomic::AtomicBool},
};
use uuid::Uuid;

/// Stitch disconnected retained copper islands of one selected pour to reachable same-net copper.
pub const STITCH_POUR_ISLANDS: &str = "pcb.stitch_pour_islands";

/// Maximum generated raw candidate positions per `(patch, destination)` pair.
const MAX_RAW_CANDIDATES_PER_DEST: usize = 256;
/// Maximum accepted prefiltered candidate positions retained per disconnected patch.
const MAX_PREFILTER_PER_PATCH: usize = 512;
/// Maximum `(destination, site)` prefilter evaluations per disconnected patch so a patch with
/// many overlapping destinations cannot perform unbounded work in one run.
const MAX_PREFILTER_EVALS_PER_PATCH: usize = 1024;
/// Maximum full refill + DRC verification trials per disconnected patch.
const MAX_DRC_TRIALS_PER_PATCH: usize = 16;
/// Maximum total full refill + DRC verification trials across the entire request.
const MAX_TOTAL_DRC_TRIALS: usize = 64;
/// Maximum recorded skip entries in the returned report so diagnostics stay bounded.
const MAX_REPORTED_SKIPS: usize = 64;
/// Maximum random UUID attempts before falling back to a deterministic unused group UUID.
const MAX_FRESH_GROUP_ATTEMPTS: usize = 64;

type Terminal = (String, String);

#[derive(Default, Clone, Debug)]
struct ComponentInfo {
    intrinsic: Option<usize>,
    net: Option<Uuid>,
    nets: BTreeSet<Uuid>,
    unknown: bool,
    pads: BTreeSet<Terminal>,
}

impl ComponentInfo {
    fn observe_intrinsic(&mut self, intrinsic: usize) {
        self.unknown |= self.intrinsic.is_some_and(|previous| previous != intrinsic);
        self.intrinsic = Some(intrinsic);
    }

    fn observe_net(&mut self, net: Uuid) {
        self.unknown |= self.net.is_some_and(|previous| previous != net);
        self.net = Some(net);
        self.nets.insert(net);
    }
}

/// Reconstruct the exact per-component terminal sets and net-reference election matching
/// `fill::connectivity::classify`, using `Fill::island_connectivity` so native and
/// browser-worker fills yield identical component graphs. Yields cooperatively in bounded chunks.
async fn analyze_components_incremental(
    view: BoardView<'_>,
    fill: &Fill,
    lands: &[Land],
    canceled: &AtomicBool,
) -> Result<(BTreeMap<IslandComponent, ComponentInfo>, BTreeMap<Uuid, IslandComponent>), CommandError> {
    check_cancel(canceled)?;
    let project = view.project();
    let items = CopperItems { lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
    let intrinsic = via_nets::node_membership_with_arcs(project, items, &project.board_intent_memberships());
    let persistent = fill::persistent_memberships(view).unwrap_or_default();
    let nets: Vec<_> = intrinsic.iter().map(|member| member.and_then(|id| persistent.get(&id).copied().flatten())).collect();
    let via_start = lands.len() + items.tracks.len();
    let mut groups = BTreeMap::<IslandComponent, ComponentInfo>::new();
    for (id, members) in fill.members.iter().enumerate() {
        if id % 64 == 0 {
            check_cancel(canceled)?;
            yield_unit().await;
        }
        let group = groups.entry(IslandComponent::Copper(id)).or_default();
        for (index, &node) in members.iter().enumerate() {
            if index > 0 && index % 64 == 0 {
                yield_unit().await;
                check_cancel(canceled)?;
            }
            let assigned_via = node.checked_sub(via_start).and_then(|i| items.vias.get(i)).is_some_and(|via| via.net_assignment.is_some());
            group.unknown |= nets[node].is_none() && (intrinsic[node].is_some() || node < lands.len() || assigned_via);
            if let Some(member) = intrinsic[node] {
                group.observe_intrinsic(member);
            }
            if let Some(net) = nets[node] {
                group.observe_net(net);
                if let Some(land) = lands.get(node) {
                    group.pads.insert(land.key.clone());
                }
            }
        }
    }

    let mut seen_islands = 0usize;
    for (zone_idx, zone) in fill.zones.iter().enumerate() {
        for island_idx in 0..zone.islands.len() {
            seen_islands += 1;
            if seen_islands % 64 == 0 {
                check_cancel(canceled)?;
                yield_unit().await;
            }
            let Some(conn) = fill.island_connectivity(zone_idx, island_idx) else {
                continue;
            };
            let group = groups.entry(conn.component).or_default();
            if matches!(conn.component, IslandComponent::Copper(_)) && group.net.is_none() {
                group.unknown = true;
            }
            group.observe_net(zone.net);
        }
    }

    let mut winners: BTreeMap<Uuid, ((Reverse<usize>, Terminal), IslandComponent)> = BTreeMap::new();
    let mut batch = RouteBatch::default();
    for (&component, group) in &groups {
        batch.visit().await;
        if !group.unknown
            && let (Some(net), Some(first)) = (group.net, group.pads.first())
        {
            let score = (Reverse(group.pads.len()), first.clone());
            match winners.get(&net) {
                Some((best, _)) if *best <= score => {}
                _ => {
                    winners.insert(net, (score, component));
                }
            }
        }
    }
    let refs = winners.into_iter().map(|(net, (_, component))| (net, component)).collect();
    Ok((groups, refs))
}

/// True when `report` contains a physical `Short` involving `zone_net` or when any copper
/// component touching `zone_net` has conflicting/unknown membership.
fn net_is_shorted(view: BoardView<'_>, zone_net: Uuid, report: &Report, groups: &BTreeMap<IslandComponent, ComponentInfo>) -> bool {
    let persistent = fill::persistent_memberships(view).unwrap_or_default();
    let net_indices: BTreeSet<usize> = persistent.iter().filter_map(|(&idx, &mapped)| (mapped == Some(zone_net)).then_some(idx)).collect();
    if report.violations.iter().any(|v| v.kind == Kind::Short && v.nets.iter().any(|n| net_indices.contains(&n.net))) {
        return true;
    }
    groups.values().any(|group| group.nets.contains(&zone_net) && group.unknown)
}

/// Status string used in structured reports, matching canvas review terminology.
fn status_str(status: IslandStatus) -> &'static str {
    match status {
        IslandStatus::Connected => "connected",
        IslandStatus::Floating => "floating",
        IslandStatus::Split => "split",
        IslandStatus::Unanchored => "unanchored",
        IslandStatus::Unknown => "unknown",
    }
}

/// Parse an optional non-nil UUID parameter.
fn optional_uuid(params: &Value, name: &str) -> Result<Option<Uuid>, CommandError> {
    match params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .and_then(|text| Uuid::parse_str(text).ok())
            .filter(|id| !id.is_nil())
            .map(Some)
            .ok_or_else(|| CommandError::InvalidParams(format!("{name} must be a non-nil UUID"))),
    }
}

/// Parse a required non-nil UUID parameter.
fn required_uuid(params: &Value, name: &str) -> Result<Uuid, CommandError> {
    optional_uuid(params, name)?.ok_or_else(|| CommandError::InvalidParams(format!("{name} must be a non-nil UUID")))
}

/// Resolve valid through-via dimensions from net-class rules or board defaults, honoring explicit
/// overrides without allowing weakened limits.
fn resolve_via_sizes(
    project: &Project,
    address: NetAddress,
    values: crate::board::rules::Values,
    params: &Value,
) -> Result<(i64, i64), CommandError> {
    let explicit_diameter = optional(params, "via_diameter_nm")?;
    let explicit_drill = optional(params, "via_drill_nm")?;
    let resolved = project.resolve_net_assignment(address)?;
    let policy = class_rules::Applied { nets: vec![address], bindings: resolved.bindings, resolution: resolved.resolution };
    let (diameter_nm, drill_nm) = if policy.has_dimensions() {
        policy.via_sizes(explicit_diameter, explicit_drill)?
    } else {
        let d = explicit_diameter.unwrap_or(values.preferred_via_diameter_nm);
        let r = explicit_drill.unwrap_or(values.preferred_via_drill_nm);
        if r <= 0 || r >= d {
            return Err(CommandError::InvalidParams("the via drill must be positive and smaller than its diameter".into()));
        }
        if d < values.min_via_diameter_nm
            || d > values.max_via_diameter_nm
            || r < values.min_via_drill_nm
            || r > values.max_via_drill_nm
            || d - r < 2 * values.min_annular_ring_nm
        {
            return Err(CommandError::InvalidParams("via dimensions violate the board's via or annular ring limits".into()));
        }
        (d, r)
    };
    if !(track::MIN_VIA_DRILL_NM..diameter_nm).contains(&drill_nm) || diameter_nm > track::MAX_VIA_DIAMETER_NM {
        return Err(CommandError::InvalidParams("via dimensions are outside supported board limits".into()));
    }
    Ok((diameter_nm, drill_nm))
}

/// One retained patch of the selected pour extracted from the baseline fill.
struct TargetPatch<'a> {
    layer: Uuid,
    status: IslandStatus,
    witness: Option<Point>,
    prepared: Option<PreparedIsland<'a>>,
    repaired_by: Option<Point>,
    failure_reason: Option<String>,
}

/// One physically reachable same-net destination on another copper layer.
/// Spanning copper items are stored once with their reached layers rather than duplicated per layer.
enum Destination<'a> {
    PourIsland { layer: Uuid, prepared: PreparedIsland<'a>, witness: Option<Point> },
    CopperItem { layers: &'a [Uuid], contour: &'a Contour, bounds: [f64; 4], anchor: Point, copper: std::sync::OnceLock<Result<Regions, String>> },
}

impl Destination<'_> {
    fn reaches_other_layer(&self, src_layer: Uuid) -> bool {
        match self {
            Self::PourIsland { layer, .. } => *layer != src_layer,
            Self::CopperItem { layers, .. } => layers.iter().any(|&layer| layer != src_layer),
        }
    }

    fn bounds(&self) -> [f64; 4] {
        match self {
            Self::PourIsland { prepared, .. } => prepared.bounds,
            Self::CopperItem { bounds, .. } => *bounds,
        }
    }

    fn kind_priority(&self) -> u8 {
        match self {
            Self::PourIsland { .. } => 0,
            Self::CopperItem { .. } => 1,
        }
    }

    /// Lazily resolve exact planar copper for a non-pour destination item.
    fn copper_region(&self) -> Result<&Regions, CommandError> {
        match self {
            Self::PourIsland { prepared, .. } => Ok(prepared.region),
            Self::CopperItem { contour, copper, .. } => copper
                .get_or_init(|| fill::contour_copper_region(contour))
                .as_ref()
                .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}"))),
        }
    }
}

/// Verify that a retained island of `(zone_id, layer)` containing `witness` is `Connected` in
/// `cand_fill` and physically joins every terminal in `orig_ref_terminals` without unknown/shorted
/// membership. Never compares transient `IslandComponent` IDs across fills.
async fn witness_reaches_original_reference(
    cand_fill: &Fill,
    cand_groups: &BTreeMap<IslandComponent, ComponentInfo>,
    zone_id: Uuid,
    zone_net: Uuid,
    layer: Uuid,
    witness: Point,
    orig_ref_terminals: &BTreeSet<Terminal>,
) -> Result<bool, CommandError> {
    let mut batch = RouteBatch::default();
    let mut selected = None;
    for (idx, zone) in cand_fill.zones.iter().enumerate() {
        batch.visit().await;
        if zone.id == zone_id && zone.layer == layer {
            selected = Some((idx, zone));
            break;
        }
    }
    let Some((z_idx, zone)) = selected else { return Ok(false) };
    let wx = witness.x_nm as f64;
    let wy = witness.y_nm as f64;
    for (i_idx, island) in zone.islands.iter().enumerate() {
        batch.visit().await;
        if let Some([min_x, min_y, max_x, max_y]) = island.region.bounds_nm()
            && (wx < min_x - 1.0 || wx > max_x + 1.0 || wy < min_y - 1.0 || wy > max_y + 1.0)
        {
            continue;
        }
        let inside = island.region.contains([witness.x_nm, witness.y_nm]).map_err(|e| CommandError::Unavailable(e.to_string()))? == Some(true);
        if !inside {
            continue;
        }
        let Some(conn) = cand_fill.island_connectivity(z_idx, i_idx) else {
            return Ok(false);
        };
        if conn.status != IslandStatus::Connected {
            return Ok(false);
        }
        let IslandComponent::Copper(_) = conn.component else {
            return Ok(false);
        };
        let Some(group) = cand_groups.get(&conn.component) else {
            return Ok(false);
        };
        if group.unknown || group.net != Some(zone_net) || orig_ref_terminals.is_empty() {
            return Ok(false);
        }
        for terminal in orig_ref_terminals {
            batch.visit().await;
            if !group.pads.contains(terminal) {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    Ok(false)
}

/// Compute a conservative overlap bounding box for valid via centers between a source patch
/// and a reachable destination on another copper layer.
///
/// For a destination pour island, the whole via disk must fit inside both pours, so both
/// bounds are inset by `radius`. For a non-pour copper item (track, arc, pad, via), any via
/// whose outer circle reaches inside the destination copper can make positive-area annular
/// contact, so the destination bounds are expanded conservatively by the full outer `radius`.
fn overlap_box(src_bounds: [f64; 4], dst: &Destination<'_>, diameter_nm: i64) -> Option<[i64; 4]> {
    let dst_bounds = dst.bounds();
    let radius = diameter_nm / 2 + diameter_nm % 2;
    let (inset_src, expand_dst) = match dst {
        Destination::PourIsland { .. } => (radius, -radius),
        Destination::CopperItem { .. } => (radius, radius),
    };
    let x0 = ((src_bounds[0].ceil() as i64).saturating_add(inset_src)).max((dst_bounds[0].floor() as i64).saturating_sub(expand_dst));
    let y0 = ((src_bounds[1].ceil() as i64).saturating_add(inset_src)).max((dst_bounds[1].floor() as i64).saturating_sub(expand_dst));
    let x1 = ((src_bounds[2].floor() as i64).saturating_sub(inset_src)).min((dst_bounds[2].ceil() as i64).saturating_add(expand_dst));
    let y1 = ((src_bounds[3].floor() as i64).saturating_sub(inset_src)).min((dst_bounds[3].ceil() as i64).saturating_add(expand_dst));
    (x0 <= x1 && y0 <= y1).then_some([x0, y0, x1, y1])
}

/// Generate deterministic candidate positions inside the overlap of one source patch and one
/// reachable destination, prioritizing well-centered sites and expanding coarse-to-fine.
/// Returns `(candidates, truncated)` where `truncated` is true if the overlap could hold more
/// distinct positions than the deterministic search cap generated.
fn generate_candidates(src_bounds: [f64; 4], src_witness: Option<Point>, dst: &Destination<'_>, diameter_nm: i64) -> (Vec<Point>, bool) {
    let Some([x0, y0, x1, y1]) = overlap_box(src_bounds, dst, diameter_nm) else {
        return (Vec::new(), false);
    };
    let cx = x0.midpoint(x1);
    let cy = y0.midpoint(y1);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut truncated = false;

    let mut push = |p: Point| -> bool {
        if out.len() >= MAX_RAW_CANDIDATES_PER_DEST {
            return false;
        }
        if seen.insert((p.x_nm, p.y_nm)) {
            out.push(p);
        }
        true
    };

    // Tier 0: preferred anchors (overlap center, verified patch witness, destination centerline/anchor).
    if !push(Point { x_nm: cx, y_nm: cy }) {
        return (out, true);
    }
    if let Some(w) = src_witness
        && (x0..=x1).contains(&w.x_nm)
        && (y0..=y1).contains(&w.y_nm)
        && !push(w)
    {
        return (out, true);
    }
    match dst {
        Destination::PourIsland { witness: Some(w), .. } => {
            if (x0..=x1).contains(&w.x_nm) && (y0..=y1).contains(&w.y_nm) && !push(*w) {
                return (out, true);
            }
        }
        Destination::PourIsland { witness: None, .. } => {}
        Destination::CopperItem { contour, anchor, .. } => {
            let clamp_to_box = |p: Point| Point { x_nm: p.x_nm.clamp(x0, x1), y_nm: p.y_nm.clamp(y0, y1) };
            if !push(clamp_to_box(*anchor)) {
                return (out, true);
            }
            if let Some([a, b]) = contour.track_centerline() {
                // Sample midpoint first, then binary subdivisions along the segment, clamped onto
                // the permitted source overlap box so side-overlapping tracks probe their closest strip.
                for &(num, den) in &[(1, 2), (1, 4), (3, 4), (1, 8), (3, 8), (5, 8), (7, 8), (0, 1), (1, 1)] {
                    let px = a.x_nm + ((b.x_nm - a.x_nm) as i128 * num / den) as i64;
                    let py = a.y_nm + ((b.y_nm - a.y_nm) as i128 * num / den) as i64;
                    if !push(clamp_to_box(Point { x_nm: px, y_nm: py })) {
                        return (out, true);
                    }
                }
            } else if let Some(arc) = contour.arc_geometry() {
                let samples = arc.sample_segments(16);
                let mid = samples.len() / 2;
                let mut order = Vec::with_capacity(samples.len());
                order.push(samples[mid]);
                for offset in 1..=samples.len() {
                    if let Some(i) = mid.checked_sub(offset) {
                        order.push(samples[i]);
                    }
                    if mid + offset < samples.len() {
                        order.push(samples[mid + offset]);
                    }
                }
                for p in order {
                    if !push(clamp_to_box(p)) {
                        return (out, true);
                    }
                }
            }
        }
    }

    // Tier 1: coarse-to-fine deterministic grid over the overlap box, ordered outward from center.
    let width = (x1 - x0).max(0);
    let height = (y1 - y0).max(0);
    let span = width.max(height);
    if span == 0 {
        return (out, truncated);
    }
    let coarse = (span / 6).max(diameter_nm).max(100_000);
    let medium = (coarse / 2).max(diameter_nm / 2).max(100_000);
    let fine = (medium / 2).max(diameter_nm / 4).max(100_000);
    let mut steps = vec![coarse];
    if medium < coarse {
        steps.push(medium);
    }
    if fine < medium {
        steps.push(fine);
    }
    for step in steps {
        let mut xs = Vec::new();
        let mut x = x0;
        let cols = width / step + 1;
        let rows = height / step + 1;
        // Include the optional right and bottom endpoints in the sort budget.
        if (cols + i64::from(width % step != 0)).saturating_mul(rows + i64::from(height % step != 0)) > 4096 {
            truncated = true;
            // Sample a bounded 16x16 deterministic grid spanning the full overlap box.
            let sx = (width / 15).max(1);
            let sy = (height / 15).max(1);
            let mut ring = Vec::new();
            for r in 0..=15 {
                let py = if r == 15 { y1 } else { (y0 + r * sy).min(y1) };
                for c in 0..=15 {
                    let px = if c == 15 { x1 } else { (x0 + c * sx).min(x1) };
                    let dx = (px - cx) as i128;
                    let dy = (py - cy) as i128;
                    ring.push((dx * dx + dy * dy, py, px));
                }
            }
            ring.sort_unstable();
            for (_, py, px) in ring {
                if !push(Point { x_nm: px, y_nm: py }) {
                    return (out, true);
                }
            }
            continue;
        }
        xs.reserve(cols as usize + 1);
        for _ in 0..cols {
            xs.push(x.min(x1));
            x = x.saturating_add(step);
        }
        if xs.last().copied() != Some(x1) {
            xs.push(x1);
        }
        let mut ys = Vec::with_capacity(rows as usize + 1);
        let mut y = y0;
        for _ in 0..rows {
            ys.push(y.min(y1));
            y = y.saturating_add(step);
        }
        if ys.last().copied() != Some(y1) {
            ys.push(y1);
        }
        let mut ring = Vec::with_capacity(xs.len() * ys.len());
        for &py in &ys {
            for &px in &xs {
                let dx = (px - cx) as i128;
                let dy = (py - cy) as i128;
                ring.push((dx * dx + dy * dy, py, px));
            }
        }
        ring.sort_unstable();
        for (_, py, px) in ring {
            if !push(Point { x_nm: px, y_nm: py }) {
                return (out, true);
            }
        }
    }
    (out, truncated)
}

/// Subtract any drilled holes (existing board holes or already-accepted stitch via drills) that
/// pass through `layer` and overlap `probe_bounds` from `region`.
async fn subtract_layer_holes(
    mut region: Regions,
    layer: Uuid,
    probe_bounds: [f64; 4],
    drilled_holes: &[(String, Contour, Option<Vec<Uuid>>)],
    nearby: BTreeSet<usize>,
    accepted_vias: &[Via],
) -> Result<Regions, CommandError> {
    let mut batch = RouteBatch::default();
    for hole_idx in nearby {
        batch.visit().await;
        let (_, hole_contour, hole_layers) = &drilled_holes[hole_idx];
        if hole_layers.as_ref().is_some_and(|layers| !layers.contains(&layer)) {
            continue;
        }
        let hole_region =
            fill::contour_copper_region(hole_contour).map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
        region = region.boolean(&hole_region, Operation::Difference).map_err(|e| CommandError::Unavailable(e.to_string()))?;
        if region.is_empty() {
            return Ok(region);
        }
    }
    for via in accepted_vias {
        batch.visit().await;
        if via.drill_nm <= 0 || !via.reaches(layer) {
            continue;
        }
        let r = via.drill_nm as f64 / 2.0;
        let vx = via.at.x_nm as f64;
        let vy = via.at.y_nm as f64;
        if vx + r < probe_bounds[0] - 1.0 || vx - r > probe_bounds[2] + 1.0 || vy + r < probe_bounds[1] - 1.0 || vy - r > probe_bounds[3] + 1.0 {
            continue;
        }
        let hole_region = Regions::circle([via.at.x_nm, via.at.y_nm], via.drill_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
        region = region.boolean(&hole_region, Operation::Difference).map_err(|e| CommandError::Unavailable(e.to_string()))?;
        if region.is_empty() {
            return Ok(region);
        }
    }
    Ok(region)
}

/// True when `region` has strictly positive planar area above numerical error.
fn has_positive_area(region: &Regions) -> Result<bool, CommandError> {
    if region.is_empty() {
        return Ok(false);
    }
    let area = region.area().map_err(|e| CommandError::Unavailable(e.to_string()))?;
    Ok(area.value_nm2 > area.error_bound_nm2.max(0.0))
}

/// True when a candidate via at `at` makes genuine positive-area annular copper contact with
/// `dst` on at least one reached copper layer other than `src_layer`, strictly outside the
/// candidate via's own drill void and any drilled holes in destination material.
async fn destination_contacts_via(
    dst: &Destination<'_>,
    src_layer: Uuid,
    at: Point,
    diameter_nm: i64,
    drill_nm: i64,
    drilled_holes: &[(String, Contour, Option<Vec<Uuid>>)],
    hole_tree: &BlockedTree,
    accepted_vias: &[Via],
) -> Result<bool, CommandError> {
    let radius = diameter_nm as f64 / 2.0;
    let via_bounds = [at.x_nm as f64 - radius, at.y_nm as f64 - radius, at.x_nm as f64 + radius, at.y_nm as f64 + radius];
    let dst_bounds = dst.bounds();
    if via_bounds[2] < dst_bounds[0] - 1.0
        || via_bounds[0] > dst_bounds[2] + 1.0
        || via_bounds[3] < dst_bounds[1] - 1.0
        || via_bounds[1] > dst_bounds[3] + 1.0
    {
        return Ok(false);
    }

    let nearby = hole_tree.candidates_incremental(via_bounds, 1.0, &mut RouteBatch::default()).await;
    match dst {
        Destination::PourIsland { layer, prepared, .. } => {
            if *layer == src_layer || !island_covers_disk(prepared, at, diameter_nm)? {
                return Ok(false);
            }
            // Full disk coverage guarantees annular contact unless a drill removes material.
            let near_accepted = accepted_vias.iter().any(|via| {
                via.drill_nm > 0
                    && via.reaches(*layer)
                    && (via.at.x_nm as f64 - at.x_nm as f64).hypot(via.at.y_nm as f64 - at.y_nm as f64) <= radius + via.drill_nm as f64 / 2.0 + 1.0
            });
            if nearby.is_empty() && !near_accepted {
                return Ok(true);
            }
            let outer = Regions::circle([at.x_nm, at.y_nm], diameter_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            let drill = Regions::circle([at.x_nm, at.y_nm], drill_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            let annulus = outer.boolean(&drill, Operation::Difference).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            let effective = subtract_layer_holes(annulus, *layer, via_bounds, drilled_holes, nearby, accepted_vias).await?;
            if effective.is_empty() {
                return Ok(false);
            }
            let overlap = effective.boolean(prepared.region, Operation::Intersection).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            has_positive_area(&overlap)
        }
        Destination::CopperItem { layers, contour, .. } => {
            let outer_contour = Contour::capsule(at, at, radius);
            if outer_contour.gap(contour) > 0.0 {
                return Ok(false);
            }
            let outer = Regions::circle([at.x_nm, at.y_nm], diameter_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            let drill = Regions::circle([at.x_nm, at.y_nm], drill_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            let annulus = outer.boolean(&drill, Operation::Difference).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            let dst_copper = dst.copper_region()?;
            let overlap = annulus.boolean(dst_copper, Operation::Intersection).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            if overlap.is_empty() {
                return Ok(false);
            }
            let mut batch = RouteBatch::default();
            for &layer in *layers {
                batch.visit().await;
                if layer == src_layer {
                    continue;
                }
                let effective = subtract_layer_holes(overlap.clone(), layer, via_bounds, drilled_holes, nearby.clone(), accepted_vias).await?;
                if has_positive_area(&effective)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }
}

/// True when the proposed through-via drill at `at` (together with existing board holes and
/// already-accepted stitch via drills) would completely remove the physical copper of any
/// intersected terminal land on any of its layers. Tested independently of which destination
/// qualified the site so an alternate solid destination cannot bypass a destroyed terminal.
async fn drill_destroys_terminal_land(
    lands: &[Land],
    land_contours: &[Contour],
    land_tree: &BlockedTree,
    at: Point,
    drill_nm: i64,
    drilled_holes: &[(String, Contour, Option<Vec<Uuid>>)],
    hole_tree: &BlockedTree,
    accepted_vias: &[Via],
    canceled: &AtomicBool,
) -> Result<bool, CommandError> {
    let drill_r = drill_nm as f64 / 2.0;
    let drill_contour = Contour::capsule(at, at, drill_r);
    let drill_bounds = [at.x_nm as f64 - drill_r, at.y_nm as f64 - drill_r, at.x_nm as f64 + drill_r, at.y_nm as f64 + drill_r];
    let near_lands = land_tree.candidates_incremental(drill_bounds, 1.0, &mut RouteBatch::default()).await;
    if near_lands.is_empty() {
        return Ok(false);
    }
    let mut drill_region: Option<Regions> = None;
    let mut batch = RouteBatch::default();
    for land_idx in near_lands {
        batch.visit().await;
        check_cancel(canceled)?;
        let land_contour = &land_contours[land_idx];
        if drill_contour.gap(land_contour) > 0.0 {
            continue;
        }
        let drill = match &drill_region {
            Some(region) => region,
            None => {
                let region = Regions::circle([at.x_nm, at.y_nm], drill_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
                drill_region.insert(region)
            }
        };
        let land_copper = fill::contour_copper_region(land_contour)
            .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
        let remaining = land_copper.boolean(drill, Operation::Difference).map_err(|e| CommandError::Unavailable(e.to_string()))?;
        if !has_positive_area(&remaining)? {
            return Ok(true);
        }
        let land = &lands[land_idx];
        let land_bounds = land_contour.bounds();
        let near_holes = hole_tree.candidates_incremental(land_bounds, 1.0, &mut RouteBatch::default()).await;
        for &layer in &land.layers {
            batch.visit().await;
            check_cancel(canceled)?;
            let effective = subtract_layer_holes(remaining.clone(), layer, land_bounds, drilled_holes, near_holes.clone(), accepted_vias).await?;
            if !has_positive_area(&effective)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Verify that a retained island of `(zone_id, layer)` containing `witness` in `cand_fill`
/// survives the trial and accepted through-via drills with positive copper area, and if the
/// trial via's drill touches the island, retains positive annular copper contact outside the drill.
/// Returns `Ok(false)` when a destructive trial drills away the island's copper.
async fn patch_survives_trial_drills(
    cand_fill: &Fill,
    zone_id: Uuid,
    layer: Uuid,
    witness: Point,
    trial_via: &Via,
    accepted_vias: &[Via],
) -> Result<bool, CommandError> {
    let mut batch = RouteBatch::default();
    let Some(zone) = cand_fill.zones.iter().find(|z| z.id == zone_id && z.layer == layer) else {
        return Ok(false);
    };
    let wx = witness.x_nm as f64;
    let wy = witness.y_nm as f64;
    let drill_r = trial_via.drill_nm as f64 / 2.0;
    let drill_bounds = [
        trial_via.at.x_nm as f64 - drill_r,
        trial_via.at.y_nm as f64 - drill_r,
        trial_via.at.x_nm as f64 + drill_r,
        trial_via.at.y_nm as f64 + drill_r,
    ];
    for island in &zone.islands {
        batch.visit().await;
        let Some(bounds) = island.region.bounds_nm() else {
            continue;
        };
        if wx < bounds[0] - 1.0 || wx > bounds[2] + 1.0 || wy < bounds[1] - 1.0 || wy > bounds[3] + 1.0 {
            continue;
        }
        let inside = island.region.contains([witness.x_nm, witness.y_nm]).map_err(|e| CommandError::Unavailable(e.to_string()))? == Some(true);
        if !inside {
            continue;
        }
        let overlaps_trial_drill = trial_via.drill_nm > 0
            && trial_via.reaches(layer)
            && !(drill_bounds[2] < bounds[0] - 1.0
                || drill_bounds[0] > bounds[2] + 1.0
                || drill_bounds[3] < bounds[1] - 1.0
                || drill_bounds[1] > bounds[3] + 1.0);
        let overlaps_accepted_drill = accepted_vias.iter().any(|via| {
            via.drill_nm > 0
                && via.reaches(layer)
                && {
                    let r = via.drill_nm as f64 / 2.0;
                    let vx = via.at.x_nm as f64;
                    let vy = via.at.y_nm as f64;
                    !(vx + r < bounds[0] - 1.0 || vx - r > bounds[2] + 1.0 || vy + r < bounds[1] - 1.0 || vy - r > bounds[3] + 1.0)
                }
        });
        if !overlaps_trial_drill && !overlaps_accepted_drill {
            return Ok(true);
        }
        let mut surviving = island.region.clone();
        if overlaps_trial_drill {
            let trial_drill =
                Regions::circle([trial_via.at.x_nm, trial_via.at.y_nm], trial_via.drill_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            surviving = surviving.boolean(&trial_drill, Operation::Difference).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            if !has_positive_area(&surviving)? {
                return Ok(false);
            }
        }
        for via in accepted_vias {
            batch.visit().await;
            if via.drill_nm <= 0 || !via.reaches(layer) {
                continue;
            }
            let r = via.drill_nm as f64 / 2.0;
            let vx = via.at.x_nm as f64;
            let vy = via.at.y_nm as f64;
            if vx + r < bounds[0] - 1.0 || vx - r > bounds[2] + 1.0 || vy + r < bounds[1] - 1.0 || vy - r > bounds[3] + 1.0 {
                continue;
            }
            let hole = Regions::circle([via.at.x_nm, via.at.y_nm], via.drill_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            surviving = surviving.boolean(&hole, Operation::Difference).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            if !has_positive_area(&surviving)? {
                return Ok(false);
            }
        }
        if overlaps_trial_drill {
            let outer =
                Regions::circle([trial_via.at.x_nm, trial_via.at.y_nm], trial_via.diameter_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            let drill =
                Regions::circle([trial_via.at.x_nm, trial_via.at.y_nm], trial_via.drill_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            let annulus = outer.boolean(&drill, Operation::Difference).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            let contact = annulus.boolean(&surviving, Operation::Intersection).map_err(|e| CommandError::Unavailable(e.to_string()))?;
            if !has_positive_area(&contact)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    Ok(false)
}

/// Check fast full-span geometric clearance against nearby foreign copper items and mechanical
/// openings using `BoardGeometry`'s spatial index.
/// Returns `(hard_short_or_mech, clearance_tight)` where `hard_short_or_mech` means physical
/// overlap (`gap <= 0`) with a foreign conductor or mechanical opening.
async fn foreign_obstacle_status(
    geometry: &BoardGeometry,
    at: Point,
    diameter_nm: i64,
    clearance_nm: i64,
    copper_stack: &[Uuid],
    zone_intrinsic_nets: &BTreeSet<usize>,
) -> (bool, bool) {
    let radius = diameter_nm as f64 / 2.0;
    let via_contour = Contour::capsule(at, at, radius);
    let via_bounds = [at.x_nm as f64 - radius, at.y_nm as f64 - radius, at.x_nm as f64 + radius, at.y_nm as f64 + radius];
    let mut tight = false;
    let mut batch = RouteBatch::default();
    for idx in geometry.candidates_near_incremental(via_bounds, clearance_nm as f64 + 2.0, copper_stack, &mut batch).await {
        batch.visit().await;
        let item = &geometry.items[idx];
        if item.mechanical {
            let gap = via_contour.gap(&item.contour);
            if gap <= 0.0 {
                return (true, true);
            }
            if gap < clearance_nm as f64 {
                tight = true;
            }
            continue;
        }
        if geometry.is_tie_bridge(idx) {
            tight = true;
            continue;
        }
        let same_net = item.intended_nets.len() == 1 && zone_intrinsic_nets.contains(&item.intended_nets[0]);
        if same_net {
            continue;
        }
        let gap = via_contour.gap(&item.contour);
        if gap <= 0.0 {
            return (true, true);
        }
        if gap < clearance_nm as f64 {
            tight = true;
        }
    }
    (false, tight)
}

/// Convert a DRC `Kind` to its stable snake_case string name.
fn kind_name(kind: Kind) -> String {
    serde_json::to_value(kind).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_else(|| format!("{kind:?}"))
}

impl Session {
    fn synchronous_island_stitch_job(&self, params: &Value) -> Result<CopperEditJob, CommandError> {
        // Synchronous dispatch cannot service a browser worker, even when compiled for the web.
        Ok(self.prepare_copper_edit(STITCH_POUR_ISLANDS, params)?.with_browser_fill(false))
    }

    /// Stitch disconnected retained copper islands of one selected pour in one fresh stitch group
    /// and one undo step, or preview without editing when `dry_run` is true.
    pub(crate) fn stitch_pour_islands(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.synchronous_island_stitch_job(params)?;
        while !job.step(128) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Island stitch planning returned no candidate".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Island stitch planning returned no report".into()))
    }
}

/// Cooperative, cancellable island-stitching planner shared across desktop, browser, and MCP.
pub(super) async fn prepare(
    project: Arc<Project>,
    target: BoardTarget,
    params: &Value,
    canceled: Arc<AtomicBool>,
    browser: Option<BrowserChannel>,
) -> Prepared {
    check_cancel(&canceled)?;
    let zone_id = required_uuid(params, "zone")?;
    let requested_layer = optional_uuid(params, "layer")?;
    let caller_group = optional_uuid(params, "group")?;
    let dry_run = params["dry_run"].as_bool().unwrap_or(false);

    let zone = project.board.zones.iter().find(|z| z.id == zone_id).ok_or_else(|| CommandError::NotFound(format!("unknown zone {zone_id}")))?;
    if let Some(layer) = requested_layer
        && !zone.layers.contains(&layer)
    {
        return Err(CommandError::InvalidParams(format!("layer {layer} is not part of zone {zone_id}")));
    }
    if let Some(group) = caller_group
        && project.board.vias.iter().any(|via| via.stitch_group == Some(group))
    {
        return Err(CommandError::InvalidParams(format!("stitch group {group} is already used by existing vias; choose a fresh group UUID")));
    }

    let net = zone.net;
    let address = NetAddress { project: project.id, scope: project.net_scope(), net };
    let net_state = project.via_net_state(address);
    if net_state != "active" {
        return Err(CommandError::InvalidParams(format!("the zone's net is {net_state}; resolve it before stitching disconnected islands")));
    }

    let view = project.board_view(target).ok_or_else(|| CommandError::NotFound("board is unavailable".into()))?;
    if !view.zone_fill_enabled() {
        return Err(CommandError::Unavailable("Pour copper before stitching disconnected islands".into()));
    }

    let effective = view.effective_rules();
    let values = effective.values;
    let (diameter_nm, drill_nm) = resolve_via_sizes(&project, address, values, params)?;

    // Determine target layers in deterministic physical copper stackup order.
    let copper_stack = track::copper_stack(&project);
    let target_layers: Vec<Uuid> = if let Some(layer) = requested_layer {
        vec![layer]
    } else {
        let mut layers: Vec<_> = copper_stack.iter().copied().filter(|l| zone.layers.contains(l)).collect();
        for &l in &zone.layers {
            if !layers.contains(&l) {
                layers.push(l);
            }
        }
        layers
    };

    // Obtain exact current retained fill (reuse ready cache when present, else compute).
    let (baseline_fill, baseline_problems) = match view.filled_zones() {
        Some(Ok(fill)) => {
            let problems = diagnostics_for_fill_incremental(view, &fill, &canceled)
                .await
                .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
            (fill, problems)
        }
        Some(Err(msg)) => return Err(CommandError::Unavailable(format!("cannot verify stitching vias: zone fill is unavailable: {msg}"))),
        None => {
            let (fill, problems) = compute_fill_and_diagnostics(&project, target, values, &canceled, browser.as_ref()).await?;
            let Some(fill) = fill else {
                let detail = problems.first().map(|p| p.message.as_str()).unwrap_or("zone fill is unavailable");
                return Err(CommandError::Unavailable(format!("cannot verify stitching vias: {detail}")));
            };
            (fill, problems)
        }
    };

    // Ensure every targeted layer of the selected pour is present in the retained fill.
    for &layer in &target_layers {
        if !baseline_fill.zones.iter().any(|entry| entry.id == zone_id && entry.layer == layer) {
            return Err(CommandError::Unavailable(format!(
                "cannot verify stitching vias: zone fill is unavailable for zone {zone_id} on layer {layer}"
            )));
        }
    }

    // Verify baseline DRC before planning so incomplete or truncated boards fail closed.
    let baseline_report =
        run_check_incremental(project.clone(), target, effective.clone(), Some(baseline_fill.clone()), baseline_problems, &canceled).await?;
    if let Some(error) = incomplete_verification_error(&baseline_report) {
        return Err(error);
    }
    if baseline_report.violations.len() < baseline_report.total {
        return Err(CommandError::Unavailable("the board has too many design findings to verify stitching vias".into()));
    }
    let baseline_summary = BaselineSummary::from_report(&baseline_report);

    // Build shared board geometry & component analysis matching canvas island classification,
    // stepping incrementally so a single poll never triggers a synchronous whole-board contact build.
    let (geometry, _, _) = BoardGeometry::try_with_physical_islands_incremental(view, &canceled)
        .await
        .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
    let (baseline_groups, baseline_refs) = analyze_components_incremental(view, &baseline_fill, &geometry.lands, &canceled).await?;
    let shorted = net_is_shorted(view, net, &baseline_report, &baseline_groups);
    let baseline_ref_comp = (!shorted).then(|| baseline_refs.get(&net).copied()).flatten();
    let orig_ref_terminals: BTreeSet<Terminal> = baseline_ref_comp
        .and_then(|comp| baseline_groups.get(&comp))
        .filter(|group| !group.unknown && group.net == Some(net))
        .map(|group| group.pads.clone())
        .unwrap_or_default();

    // Collect intrinsic net indices for keepout pad-net exceptions and fast foreign-obstacle ranking.
    let mut zone_intrinsic_nets: BTreeSet<usize> =
        fill::persistent_memberships(view).unwrap_or_default().into_iter().filter_map(|(idx, mapped)| (mapped == Some(net)).then_some(idx)).collect();
    if let Some(&idx) = project.board_intent_memberships().ids.get(&net) {
        zone_intrinsic_nets.insert(idx);
    }
    let zone_intrinsic_vec: Vec<usize> = zone_intrinsic_nets.iter().copied().collect();

    // Classify every retained island of the selected pour on target layers.
    let mut already_connected_entries: Vec<(Uuid, Option<Point>)> = Vec::new();
    let mut preserved_connected_witnesses: Vec<(Uuid, Point)> = Vec::new();
    let mut patches: Vec<TargetPatch<'_>> = Vec::new();

    for &layer in &target_layers {
        let Some((z_idx, zone_fill)) = baseline_fill.zones.iter().enumerate().find(|(_, z)| z.id == zone_id && z.layer == layer) else {
            continue;
        };
        let mut order: Vec<(usize, Option<Point>, [f64; 4])> = Vec::with_capacity(zone_fill.islands.len());
        for (i_idx, island) in zone_fill.islands.iter().enumerate() {
            yield_unit().await;
            check_cancel(&canceled)?;
            let witness = fill::island_point(island);
            let bounds = island.region.bounds_nm().unwrap_or([0.0; 4]);
            order.push((i_idx, witness, bounds));
        }
        order.sort_by(|a, b| {
            let key = |entry: &(usize, Option<Point>, [f64; 4])| match entry.1 {
                Some(p) => (0u8, p.y_nm, p.x_nm),
                None => (1u8, entry.2[1].round() as i64, entry.2[0].round() as i64),
            };
            key(a).cmp(&key(b)).then_with(|| a.0.cmp(&b.0))
        });

        for (i_idx, witness, _bounds) in order {
            yield_unit().await;
            check_cancel(&canceled)?;
            let conn = baseline_fill
                .island_connectivity(z_idx, i_idx)
                .ok_or_else(|| CommandError::Unavailable("zone fill connectivity classification is unavailable".into()))?;
            if conn.status == IslandStatus::Connected {
                already_connected_entries.push((layer, witness));
                if let Some(w) = witness {
                    preserved_connected_witnesses.push((layer, w));
                }
                continue;
            }
            let island = &zone_fill.islands[i_idx];
            let prepared =
                island.region.bounds_nm().map(|b| PreparedIsland { region: &island.region, bounds: b, boundaries: island.region.boundaries().ok() });
            let initial_reason = if shorted {
                Some("net_shorted".to_owned())
            } else if conn.status == IslandStatus::Unknown {
                Some("unknown_connectivity".to_owned())
            } else if conn.status == IslandStatus::Unanchored || baseline_ref_comp.is_none() || orig_ref_terminals.is_empty() {
                Some("no_net_reference".to_owned())
            } else if copper_stack.len() < 2 {
                Some("no_other_layer_copper".to_owned())
            } else if witness.is_none() || prepared.is_none() {
                Some("no_interior_copper".to_owned())
            } else {
                None
            };
            patches.push(TargetPatch { layer, status: conn.status, witness, prepared, repaired_by: None, failure_reason: initial_reason });
        }
    }

    // Build reachable destinations on OTHER copper layers belonging strictly to the baseline
    // reference component (never orphans, split components, or unknown copper).
    let mut destinations: Vec<Destination<'_>> = Vec::new();
    let mut dest_layers: BTreeSet<Uuid> = BTreeSet::new();
    let has_repairable = patches.iter().any(|p| p.failure_reason.is_none());
    if has_repairable && let Some(ref_comp @ IslandComponent::Copper(ref_id)) = baseline_ref_comp {
        // 1. Connected retained pour islands (same multi-layer zone on other layers + other same-net zones).
        for (z_idx, z_fill) in baseline_fill.zones.iter().enumerate() {
            if z_fill.net != net {
                continue;
            }
            for (i_idx, island) in z_fill.islands.iter().enumerate() {
                yield_unit().await;
                check_cancel(&canceled)?;
                let Some(conn) = baseline_fill.island_connectivity(z_idx, i_idx) else {
                    continue;
                };
                if conn.status != IslandStatus::Connected || conn.component != ref_comp {
                    continue;
                }
                let Some(bounds) = island.region.bounds_nm() else {
                    continue;
                };
                dest_layers.insert(z_fill.layer);
                destinations.push(Destination::PourIsland {
                    layer: z_fill.layer,
                    prepared: PreparedIsland { region: &island.region, bounds, boundaries: island.region.boundaries().ok() },
                    witness: fill::island_point(island),
                });
            }
        }
        // 2. Other physically reachable same-net copper items (pads, tracks, arcs, vias) in the reference component.
        if let Some(ref_nodes) = baseline_fill.members.get(ref_id) {
            for (offset, &node) in ref_nodes.iter().enumerate() {
                if offset % 64 == 0 {
                    yield_unit().await;
                    check_cancel(&canceled)?;
                }
                let Some(item) = geometry.items.get(node).filter(|item| !item.mechanical) else {
                    continue;
                };
                if item.kind == ObjectKind::Other {
                    continue;
                }
                if item.layers.is_empty() {
                    continue;
                }
                dest_layers.extend(item.layers.iter().copied());
                destinations.push(Destination::CopperItem {
                    layers: &item.layers,
                    contour: &item.contour,
                    bounds: item.contour.bounds(),
                    anchor: item.at,
                    copper: std::sync::OnceLock::new(),
                });
            }
        }
    }

    let dest_tree = BlockedTree::build_incremental(&destinations, Destination::bounds, &canceled)
        .await
        .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;

    // Prebuild cooperative keepout, hole, terminal-land, and spatial acceleration structures for candidate prefiltering.
    let keepouts = CopperKeepouts::forbidding_incremental(view, &[Restriction::Vias], &canceled)
        .await
        .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
    let drilled_holes = drc::drilled_holes_incremental(view, &canceled)
        .await
        .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
    let hole_tree = BlockedTree::build_incremental(&drilled_holes, |(_, contour, _)| contour.bounds(), &canceled)
        .await
        .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
    let mut land_contours = Vec::with_capacity(geometry.lands.len());
    for chunk in geometry.lands.chunks(64) {
        check_cancel(&canceled)?;
        land_contours.extend(chunk.iter().map(Land::contour));
        yield_unit().await;
    }
    let land_tree = BlockedTree::build_incremental(&land_contours, Contour::bounds, &canceled)
        .await
        .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
    let mut occupied: BTreeSet<(i64, i64)> = BTreeSet::new();
    let mut existing_groups = BTreeSet::new();
    for chunk in project.board.vias.chunks(64) {
        check_cancel(&canceled)?;
        for via in chunk {
            occupied.insert((via.at.x_nm, via.at.y_nm));
            existing_groups.extend(via.stitch_group);
        }
        yield_unit().await;
    }
    let hole_to_hole_limit = effective.hole_spacing.hole_to_hole_nm.unwrap_or(0);

    // Choose a single fresh non-colliding stitch group UUID with bounded retries and a deterministic
    // non-nil unused fallback so this step always terminates and observes cancellation.
    let stitch_group = match caller_group {
        Some(group) => group,
        None => {
            let mut chosen = None;
            for _ in 0..MAX_FRESH_GROUP_ATTEMPTS {
                check_cancel(&canceled)?;
                let fresh = crate::fresh_id()?;
                if !existing_groups.contains(&fresh) {
                    chosen = Some(fresh);
                    break;
                }
            }
            match chosen {
                Some(group) => group,
                None => {
                    let seed = zone_id.as_u128() ^ 0x5354_4954_4348_5F47_524F_5550_0000_0001u128;
                    let mut fallback = None;
                    let mut batch = RouteBatch::default();
                    for step in 0..=(existing_groups.len() as u128 + 1) {
                        batch.visit().await;
                        let raw = seed.wrapping_add(step);
                        if raw == 0 {
                            continue;
                        }
                        let candidate = Uuid::from_u128(raw);
                        if !candidate.is_nil() && !existing_groups.contains(&candidate) {
                            fallback = Some(candidate);
                            break;
                        }
                    }
                    fallback.ok_or_else(|| CommandError::Unavailable("could not allocate a fresh stitch group UUID".into()))?
                }
            }
        }
    };

    let mut accepted_vias: Vec<Via> = Vec::new();
    let mut accepted_patch_counts: Vec<usize> = Vec::new();
    let mut accepted_project: Project = (*project).clone();
    let mut skipped_entries: Vec<(Uuid, Point, String)> = Vec::new();
    let mut total_drc_trials: usize = 0;

    let mut record_skip = |layer: Uuid, at: Point, reason: String| {
        if skipped_entries.len() < MAX_REPORTED_SKIPS {
            skipped_entries.push((layer, at, reason));
        }
    };

    let via_radius_nm = diameter_nm / 2 + diameter_nm % 2;

    for patch_idx in 0..patches.len() {
        yield_unit().await;
        check_cancel(&canceled)?;
        if patches[patch_idx].repaired_by.is_some() || patches[patch_idx].failure_reason.is_some() {
            continue;
        }
        let src_layer = patches[patch_idx].layer;
        let src_witness = patches[patch_idx].witness;
        let Some(src_bounds) = patches[patch_idx].prepared.as_ref().map(|p| p.bounds) else {
            patches[patch_idx].failure_reason = Some("no_interior_copper".to_owned());
            continue;
        };

        struct RankedCandidate {
            tight: u8,
            kind: u8,
            extra_patches: Reverse<usize>,
            dist_sq: i128,
            at: Point,
        }

        // Gather all reachable destinations on OTHER copper layers that overlap this patch.
        // Cache source coverage and destination-independent blocks per coordinate while allowing
        // destination-specific misses (e.g. a cutout in one reference layer) to be retried on
        // other reference layers at the exact same XY coordinate.
        let mut raw_candidates: Vec<RankedCandidate> = Vec::new();
        let any_dest_on_other_layer = dest_layers.iter().any(|&l| l != src_layer);
        let mut any_overlap_box = false;
        let mut any_inconclusive_sampling = false;
        let mut search_truncated = false;
        let mut source_covers_cache: BTreeMap<(i64, i64), bool> = BTreeMap::new();
        let mut permanently_rejected_sites: BTreeSet<(i64, i64)> = BTreeSet::new();
        let mut accepted_sites = BTreeSet::new();
        let mut prefilter_evals: usize = 0;
        let mut saw_prefilter_block: Option<String> = None;

        let nearby_dests = dest_tree.candidates_incremental(src_bounds, via_radius_nm as f64, &mut RouteBatch::default()).await;
        for (dst_visit, dst_idx) in nearby_dests.into_iter().enumerate() {
            if dst_visit % 4 == 0 {
                yield_unit().await;
                check_cancel(&canceled)?;
            }
            if prefilter_evals >= MAX_PREFILTER_EVALS_PER_PATCH || accepted_sites.len() >= MAX_PREFILTER_PER_PATCH {
                search_truncated = true;
                break;
            }
            let dst = &destinations[dst_idx];
            if !dst.reaches_other_layer(src_layer) {
                continue;
            }
            let Some([ox0, oy0, ox1, oy1]) = overlap_box(src_bounds, dst, diameter_nm) else {
                continue;
            };
            // Prove exact planar disjointness for pour-to-pour pairs whose bounding boxes overlap
            // only in empty space (e.g. complementary L-shapes), so `no_reachable_overlap` is
            // still reported honestly when absence is mathematically proven.
            if let (Some(src_prepared), Destination::PourIsland { prepared: dst_prepared, .. }) = (patches[patch_idx].prepared.as_ref(), dst) {
                let common = src_prepared
                    .region
                    .boolean(dst_prepared.region, Operation::Intersection)
                    .map_err(|e| CommandError::Unavailable(e.to_string()))?;
                if common.is_empty() {
                    continue;
                }
            }
            any_overlap_box = true;
            let (pts, truncated) = generate_candidates(src_bounds, src_witness, dst, diameter_nm);
            if truncated {
                search_truncated = true;
            }
            if pts.is_empty() {
                any_inconclusive_sampling = true;
                continue;
            }
            let cx = ox0.midpoint(ox1);
            let cy = oy0.midpoint(oy1);
            let box_points: i128 = ((ox1 - ox0) as i128 + 1).saturating_mul((oy1 - oy0) as i128 + 1);
            let mut tested_for_dst: usize = 0;
            for at in pts {
                yield_unit().await;
                check_cancel(&canceled)?;
                if prefilter_evals >= MAX_PREFILTER_EVALS_PER_PATCH || accepted_sites.len() >= MAX_PREFILTER_PER_PATCH {
                    search_truncated = true;
                    break;
                }
                prefilter_evals += 1;
                tested_for_dst += 1;
                let key = (at.x_nm, at.y_nm);
                if permanently_rejected_sites.contains(&key) || accepted_sites.contains(&key) {
                    continue;
                }
                let Some(src_prepared) = patches[patch_idx].prepared.as_ref() else {
                    continue;
                };
                let src_ok = match source_covers_cache.get(&key) {
                    Some(&ok) => ok,
                    None => {
                        let ok = island_covers_disk(src_prepared, at, diameter_nm)?;
                        source_covers_cache.insert(key, ok);
                        ok
                    }
                };
                if !src_ok {
                    permanently_rejected_sites.insert(key);
                    continue;
                }
                if !destination_contacts_via(dst, src_layer, at, diameter_nm, drill_nm, &drilled_holes, &hole_tree, &accepted_vias).await? {
                    // Destination-specific miss (e.g. a void or cutout on this layer): do NOT
                    // mark `key` rejected so other reference destinations at the same XY still test it.
                    continue;
                }
                if occupied.contains(&key) {
                    permanently_rejected_sites.insert(key);
                    saw_prefilter_block.get_or_insert_with(|| "occupied".to_owned());
                    record_skip(src_layer, at, "occupied".to_owned());
                    continue;
                }
                // Check drill overlap against nearby existing holes and already-accepted vias.
                let drill_r = drill_nm as f64 / 2.0;
                let drill_contour = Contour::capsule(at, at, drill_r);
                let drill_bounds = [at.x_nm as f64 - drill_r, at.y_nm as f64 - drill_r, at.x_nm as f64 + drill_r, at.y_nm as f64 + drill_r];
                let near_holes = hole_tree.candidates_incremental(drill_bounds, hole_to_hole_limit as f64 + 1.0, &mut RouteBatch::default()).await;
                let mut hits_hole = false;
                for (h_step, h_idx) in near_holes.into_iter().enumerate() {
                    if h_step > 0 && h_step % 32 == 0 {
                        yield_unit().await;
                        check_cancel(&canceled)?;
                    }
                    if drc::violates_drill_spacing(drill_contour.gap(&drilled_holes[h_idx].1), hole_to_hole_limit) {
                        hits_hole = true;
                        break;
                    }
                }
                if !hits_hole {
                    hits_hole = accepted_vias.iter().any(|existing| {
                        let existing_drill = Contour::capsule(existing.at, existing.at, existing.drill_nm as f64 / 2.0);
                        drc::violates_drill_spacing(drill_contour.gap(&existing_drill), hole_to_hole_limit)
                    });
                }
                if hits_hole {
                    permanently_rejected_sites.insert(key);
                    saw_prefilter_block.get_or_insert_with(|| "hole_to_hole".to_owned());
                    record_skip(src_layer, at, "hole_to_hole".to_owned());
                    continue;
                }
                // Independently reject any site whose drill destroys a terminal land's physical
                // copper across the full span, even if another solid destination passed above.
                if drill_destroys_terminal_land(
                    &geometry.lands,
                    &land_contours,
                    &land_tree,
                    at,
                    drill_nm,
                    &drilled_holes,
                    &hole_tree,
                    &accepted_vias,
                    &canceled,
                )
                .await?
                {
                    permanently_rejected_sites.insert(key);
                    saw_prefilter_block.get_or_insert_with(|| "terminal_drill_conflict".to_owned());
                    record_skip(src_layer, at, "terminal_drill_conflict".to_owned());
                    continue;
                }
                // Check footprint via keepouts on the full through-via span.
                let via_contour = Contour::capsule(at, at, diameter_nm as f64 / 2.0);
                if keepouts
                    .blocks_via(&via_contour, &copper_stack, &zone_intrinsic_vec)
                    .await
                    .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?
                {
                    permanently_rejected_sites.insert(key);
                    saw_prefilter_block.get_or_insert_with(|| "rule_area".to_owned());
                    record_skip(src_layer, at, "rule_area".to_owned());
                    continue;
                }
                // Fast foreign-obstacle check via spatial index: hard overlaps are skipped immediately;
                // tight sites are deprioritized.
                let (hard_short, tight) =
                    foreign_obstacle_status(&geometry, at, diameter_nm, values.clearance_nm, &copper_stack, &zone_intrinsic_nets).await;
                if hard_short {
                    permanently_rejected_sites.insert(key);
                    saw_prefilter_block.get_or_insert_with(|| "short".to_owned());
                    record_skip(src_layer, at, "short".to_owned());
                    continue;
                }
                // Count how many OTHER still-unrepaired patches of this pour on other layers this
                // through-via would also cover, so one via repairs multiple patches when possible.
                let mut extra_patches = 0usize;
                let vx = at.x_nm as f64;
                let vy = at.y_nm as f64;
                let vr = diameter_nm as f64 / 2.0;
                for (other_idx, other) in patches.iter().enumerate() {
                    if other_idx > 0 && other_idx % 16 == 0 {
                        yield_unit().await;
                        check_cancel(&canceled)?;
                    }
                    if other_idx == patch_idx || other.layer == src_layer || other.repaired_by.is_some() || other.failure_reason.is_some() {
                        continue;
                    }
                    if let Some(other_prep) = other.prepared.as_ref()
                        && vx - vr >= other_prep.bounds[0] - 1.0
                        && vx + vr <= other_prep.bounds[2] + 1.0
                        && vy - vr >= other_prep.bounds[1] - 1.0
                        && vy + vr <= other_prep.bounds[3] + 1.0
                        && island_covers_disk(other_prep, at, diameter_nm)?
                    {
                        extra_patches += 1;
                    }
                }
                let dx = (at.x_nm - cx) as i128;
                let dy = (at.y_nm - cy) as i128;
                accepted_sites.insert(key);
                raw_candidates.push(RankedCandidate {
                    tight: u8::from(tight),
                    kind: dst.kind_priority(),
                    extra_patches: Reverse(extra_patches),
                    dist_sq: dx * dx + dy * dy,
                    at,
                });
            }
            if truncated || (tested_for_dst as i128) < box_points {
                any_inconclusive_sampling = true;
            }
        }

        if raw_candidates.is_empty() {
            let reason = if !any_dest_on_other_layer {
                "no_other_layer_copper".to_owned()
            } else if !any_overlap_box {
                "no_reachable_overlap".to_owned()
            } else if search_truncated || any_inconclusive_sampling {
                "bounded_search_exhausted".to_owned()
            } else {
                saw_prefilter_block.unwrap_or_else(|| "no_reachable_overlap".to_owned())
            };
            patches[patch_idx].failure_reason = Some(reason);
            continue;
        }

        raw_candidates.sort_unstable_by_key(|c| (c.tight, c.kind, c.extra_patches, c.dist_sq, c.at.y_nm, c.at.x_nm));

        let mut last_trial_reason: Option<String> = None;
        let mut hit_trial_budget = false;
        let mut placed_for_patch = false;

        for (patch_drc_trials, cand) in raw_candidates.into_iter().enumerate() {
            let at = cand.at;
            yield_unit().await;
            check_cancel(&canceled)?;
            if patch_drc_trials >= MAX_DRC_TRIALS_PER_PATCH || total_drc_trials >= MAX_TOTAL_DRC_TRIALS {
                hit_trial_budget = true;
                break;
            }
            if project.board.vias.len() + accepted_vias.len() + 1 > track::MAX_VIAS {
                return Err(CommandError::CapExceeded(format!("a board can hold at most {} vias", track::MAX_VIAS)));
            }
            total_drc_trials += 1;

            let trial_id = crate::fresh_id()?;
            let trial_via = Via {
                id: trial_id,
                net_assignment: Some(address),
                locked: false,
                stitch_group: Some(stitch_group),
                protection: None,
                at,
                diameter_nm,
                drill_nm,
                span: None,
                test_points: Default::default(),
            };
            let mut trial_vias = accepted_vias.clone();
            trial_vias.push(trial_via.clone());

            let (cand_project, cand_fill_opt, cand_report) =
                evaluate_candidate_with_fill(&project, target, &effective, &trial_vias, &canceled, browser.as_ref()).await?;

            if cand_report.violations.len() < cand_report.total {
                return Err(CommandError::Unavailable("the board has too many design findings to verify stitching vias".into()));
            }
            let Some(cand_fill) = cand_fill_opt else {
                return Err(CommandError::Unavailable("cannot verify stitching vias: refill returned no fill".into()));
            };

            let placed_map: BTreeMap<Uuid, Via> = trial_vias.iter().cloned().map(|v| (v.id, v)).collect();
            let flagged = flagged_vias(&cand_report, &placed_map);
            if let Some(&kind) = flagged.get(&trial_id).or_else(|| flagged.values().next()) {
                let reason = kind_name(kind);
                last_trial_reason = Some(reason.clone());
                record_skip(src_layer, at, reason);
                continue;
            }
            if let Some(regression) = baseline_summary.first_regression(&cand_report) {
                let reason = kind_name(regression);
                last_trial_reason = Some(reason.clone());
                record_skip(src_layer, at, reason);
                continue;
            }

            // Post-fill physical proof against the ORIGINAL reference terminals (no transient ID comparison).
            let Some(cand_view) = cand_project.board_view(target) else {
                return Err(CommandError::Unavailable("cannot verify stitching vias: board view unavailable".into()));
            };
            let cand_lands = track::lands_incremental(cand_view, &canceled)
                .await
                .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
            let (cand_groups, _) = analyze_components_incremental(cand_view, &cand_fill, &cand_lands, &canceled).await?;
            if net_is_shorted(cand_view, net, &cand_report, &cand_groups) {
                let reason = "short".to_owned();
                last_trial_reason = Some(reason.clone());
                record_skip(src_layer, at, reason);
                continue;
            }

            let Some(w) = src_witness else {
                last_trial_reason = Some("no_interior_copper".to_owned());
                continue;
            };
            if !witness_reaches_original_reference(&cand_fill, &cand_groups, zone_id, net, src_layer, w, &orig_ref_terminals).await?
                || !patch_survives_trial_drills(&cand_fill, zone_id, src_layer, w, &trial_via, &accepted_vias).await?
            {
                let reason = "not_connected_after_refill".to_owned();
                last_trial_reason = Some(reason.clone());
                record_skip(src_layer, at, reason);
                continue;
            }

            // Ensure no previously connected or already-repaired patch regressed or was drilled away.
            let mut preserved_ok = true;
            for (step, &(pl, pw)) in preserved_connected_witnesses.iter().enumerate() {
                if step > 0 && step % 16 == 0 {
                    yield_unit().await;
                    check_cancel(&canceled)?;
                }
                if !witness_reaches_original_reference(&cand_fill, &cand_groups, zone_id, net, pl, pw, &orig_ref_terminals).await?
                    || !patch_survives_trial_drills(&cand_fill, zone_id, pl, pw, &trial_via, &accepted_vias).await?
                {
                    preserved_ok = false;
                    break;
                }
            }
            if preserved_ok {
                for (step, other) in patches.iter().enumerate() {
                    if step > 0 && step % 16 == 0 {
                        yield_unit().await;
                        check_cancel(&canceled)?;
                    }
                    if other.repaired_by.is_some()
                        && let Some(ow) = other.witness
                        && (!witness_reaches_original_reference(&cand_fill, &cand_groups, zone_id, net, other.layer, ow, &orig_ref_terminals).await?
                            || !patch_survives_trial_drills(&cand_fill, zone_id, other.layer, ow, &trial_via, &accepted_vias).await?)
                    {
                        preserved_ok = false;
                        break;
                    }
                }
            }
            if !preserved_ok {
                let reason = "connectivity_regression".to_owned();
                last_trial_reason = Some(reason.clone());
                record_skip(src_layer, at, reason);
                continue;
            }

            // Verify every newly joined target patch also retains physical copper and annular
            // contact outside the drill; reject a destructive trial rather than crediting or
            // hiding lost material. Indirect shared-component repairs whose copper is untouched
            // by the drill remain valid.
            let mut newly_repaired: Vec<usize> = Vec::new();
            let mut destructive_drill = false;
            for (step, other) in patches.iter().enumerate() {
                if step > 0 && step % 16 == 0 {
                    yield_unit().await;
                    check_cancel(&canceled)?;
                }
                if other.repaired_by.is_some() {
                    continue;
                }
                let Some(ow) = other.witness else {
                    continue;
                };
                if witness_reaches_original_reference(&cand_fill, &cand_groups, zone_id, net, other.layer, ow, &orig_ref_terminals).await? {
                    if !patch_survives_trial_drills(&cand_fill, zone_id, other.layer, ow, &trial_via, &accepted_vias).await? {
                        destructive_drill = true;
                        break;
                    }
                    newly_repaired.push(step);
                }
            }
            if destructive_drill {
                let reason = "destructive_drill".to_owned();
                last_trial_reason = Some(reason.clone());
                record_skip(src_layer, at, reason);
                continue;
            }

            // Verified! Accept this via and mark every target patch now proven connected to
            // the original reference terminals (avoiding redundant vias for shared components
            // or multi-layer patches, including earlier patches in the same component that
            // lacked direct overlap themselves).
            let repaired_now = newly_repaired.len();
            for idx in newly_repaired {
                patches[idx].repaired_by = Some(at);
                patches[idx].failure_reason = None;
            }
            occupied.insert((at.x_nm, at.y_nm));
            accepted_vias.push(trial_via);
            accepted_patch_counts.push(repaired_now);
            accepted_project = cand_project;
            placed_for_patch = true;
            break;
        }

        if !placed_for_patch && patches[patch_idx].repaired_by.is_none() {
            let reason = if hit_trial_budget || search_truncated || any_inconclusive_sampling {
                "bounded_search_exhausted".to_owned()
            } else if let Some(r) = last_trial_reason {
                r
            } else if let Some(b) = saw_prefilter_block {
                b
            } else {
                "bounded_search_exhausted".to_owned()
            };
            patches[patch_idx].failure_reason = Some(reason);
        }
    }

    // Keep the live session's shared fill cache and memo when committing (only trials are isolated).
    accepted_project.board_fill = project.board_fill.clone();

    let vias_json: Vec<Value> = accepted_vias
        .iter()
        .zip(&accepted_patch_counts)
        .map(|(via, &repaired_patches)| {
            if dry_run {
                json!({"at": via.at, "repaired_patches": repaired_patches})
            } else {
                json!({"id": via.id, "at": via.at, "repaired_patches": repaired_patches})
            }
        })
        .collect();

    let repaired_json: Vec<Value> = patches
        .iter()
        .filter_map(|p| {
            let via_at = p.repaired_by?;
            Some(json!({
                "layer": p.layer,
                "at": p.witness,
                "status_before": status_str(p.status),
                "via_at": via_at,
            }))
        })
        .collect();

    let already_connected_json: Vec<Value> = already_connected_entries.iter().map(|(layer, at)| json!({"layer": layer, "at": at})).collect();

    let skipped_json: Vec<Value> = skipped_entries.iter().map(|(layer, at, reason)| json!({"layer": layer, "at": at, "reason": reason})).collect();

    let still_disconnected_json: Vec<Value> = patches
        .iter()
        .filter(|p| p.repaired_by.is_none())
        .map(|p| {
            json!({
                "layer": p.layer,
                "at": p.witness,
                "status": status_str(p.status),
                "reason": p.failure_reason.as_deref().unwrap_or("no_legal_site"),
            })
        })
        .collect();

    let reported_group: Value = if let Some(group) = caller_group {
        json!(group)
    } else if dry_run || accepted_vias.is_empty() {
        Value::Null
    } else {
        json!(stitch_group)
    };

    let report = json!({
        "board": target.board,
        "zone": zone_id,
        "layers": target_layers,
        "net": net,
        "dry_run": dry_run,
        "group": reported_group,
        "via_diameter_nm": diameter_nm,
        "via_drill_nm": drill_nm,
        "placed": accepted_vias.len(),
        "vias": vias_json,
        "repaired": repaired_json,
        "already_connected": already_connected_json,
        "skipped": skipped_json,
        "still_disconnected": still_disconnected_json,
    });

    // Return the non-empty candidate on dry runs too so shared finalization enforces the same
    // relation and document-size checks before `CopperEditJob` drops the preview candidate.
    Ok(((!accepted_vias.is_empty()).then_some(accepted_project), json!({"stitch_islands": report})))
}

#[cfg(test)]
mod tests;
