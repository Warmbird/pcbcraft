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
        clearance::{BoardGeometry, ObjectKind},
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
/// Maximum prefiltered candidate positions inspected per disconnected patch.
const MAX_PREFILTER_PER_PATCH: usize = 512;
/// Maximum full refill + DRC verification trials per disconnected patch.
const MAX_DRC_TRIALS_PER_PATCH: usize = 16;
/// Maximum total full refill + DRC verification trials across the entire request.
const MAX_TOTAL_DRC_TRIALS: usize = 64;
/// Maximum recorded skip entries in the returned report so diagnostics stay bounded.
const MAX_REPORTED_SKIPS: usize = 64;

type Terminal = (String, String);

#[derive(Default, Clone, Debug)]
struct ComponentInfo {
    intrinsic: Option<usize>,
    net: Option<Uuid>,
    nets: BTreeSet<Uuid>,
    unknown: bool,
    pads: BTreeSet<Terminal>,
    via: bool,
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
/// browser-worker fills yield identical component graphs.
fn analyze_components(
    view: BoardView<'_>,
    fill: &Fill,
    lands: &[Land],
) -> (BTreeMap<IslandComponent, ComponentInfo>, BTreeMap<Uuid, IslandComponent>) {
    let project = view.project();
    let items = CopperItems { lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
    let intrinsic = via_nets::node_membership_with_arcs(project, items, &project.board_intent_memberships());
    let persistent = fill::persistent_memberships(view).unwrap_or_default();
    let nets: Vec<_> = intrinsic.iter().map(|member| member.and_then(|id| persistent.get(&id).copied().flatten())).collect();
    let via_start = lands.len() + items.tracks.len();
    let via_end = via_start + items.vias.len();
    let unknown: Vec<bool> = intrinsic
        .iter()
        .enumerate()
        .map(|(node, member)| {
            let assigned_via = node
                .checked_sub(via_start)
                .and_then(|i| items.vias.get(i))
                .is_some_and(|via| via.net_assignment.is_some());
            nets[node].is_none() && (member.is_some() || node < lands.len() || assigned_via)
        })
        .collect();

    let mut groups = BTreeMap::<IslandComponent, ComponentInfo>::new();
    for (id, members) in fill.members.iter().enumerate() {
        let group = groups.entry(IslandComponent::Copper(id)).or_default();
        for &node in members {
            if let Some(&is_unknown) = unknown.get(node) {
                group.unknown |= is_unknown;
            }
            if let Some(Some(member)) = intrinsic.get(node) {
                group.observe_intrinsic(*member);
            }
            if let Some(Some(net)) = nets.get(node) {
                group.observe_net(*net);
                if let Some(land) = lands.get(node) {
                    group.pads.insert(land.key.clone());
                }
            }
            if (via_start..via_end).contains(&node) {
                group.via = true;
            }
        }
    }

    for (zone_idx, zone) in fill.zones.iter().enumerate() {
        for island_idx in 0..zone.islands.len() {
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
    for (&component, group) in &groups {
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
    (groups, refs)
}

/// True when `report` contains a physical `Short` involving `zone_net` or when any copper
/// component touching `zone_net` has conflicting/unknown membership.
fn net_is_shorted(
    view: BoardView<'_>,
    zone_net: Uuid,
    report: &Report,
    groups: &BTreeMap<IslandComponent, ComponentInfo>,
) -> bool {
    let persistent = fill::persistent_memberships(view).unwrap_or_default();
    let net_indices: BTreeSet<usize> = persistent
        .iter()
        .filter_map(|(&idx, &mapped)| (mapped == Some(zone_net)).then_some(idx))
        .collect();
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
enum Destination<'a> {
    PourIsland {
        layer: Uuid,
        prepared: PreparedIsland<'a>,
        witness: Option<Point>,
    },
    CopperItem {
        layer: Uuid,
        contour: &'a Contour,
        bounds: [f64; 4],
        anchor: Point,
    },
}

impl Destination<'_> {
    fn layer(&self) -> Uuid {
        match self {
            Self::PourIsland { layer, .. } | Self::CopperItem { layer, .. } => *layer,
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
}

/// Verify that a retained island of `(zone_id, layer)` containing `witness` is `Connected` in
/// `cand_fill` and physically joins every terminal in `orig_ref_terminals` without unknown/shorted
/// membership. Never compares transient `IslandComponent` IDs across fills.
fn witness_reaches_original_reference(
    cand_fill: &Fill,
    cand_groups: &BTreeMap<IslandComponent, ComponentInfo>,
    zone_id: Uuid,
    zone_net: Uuid,
    layer: Uuid,
    witness: Point,
    orig_ref_terminals: &BTreeSet<Terminal>,
) -> Result<bool, CommandError> {
    let Some((z_idx, zone)) = cand_fill.zones.iter().enumerate().find(|(_, z)| z.id == zone_id && z.layer == layer) else {
        return Ok(false);
    };
    for (i_idx, island) in zone.islands.iter().enumerate() {
        let inside = island
            .region
            .contains([witness.x_nm, witness.y_nm])
            .map_err(|e| CommandError::Unavailable(e.to_string()))?
            == Some(true);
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
        return Ok(!group.unknown && group.net == Some(zone_net) && !orig_ref_terminals.is_empty() && orig_ref_terminals.is_subset(&group.pads));
    }
    Ok(false)
}

/// Compute overlap bounding box between a source patch and a reachable destination.
fn overlap_box(src_bounds: [f64; 4], dst: &Destination<'_>, diameter_nm: i64) -> Option<[i64; 4]> {
    let dst_bounds = dst.bounds();
    let radius = diameter_nm / 2 + diameter_nm % 2;
    let (inset_src, expand_dst) = match dst {
        Destination::PourIsland { .. } => (radius, -radius),
        Destination::CopperItem { .. } => (radius, radius / 2),
    };
    let x0 = ((src_bounds[0].ceil() as i64).saturating_add(inset_src))
        .max((dst_bounds[0].floor() as i64).saturating_sub(expand_dst));
    let y0 = ((src_bounds[1].ceil() as i64).saturating_add(inset_src))
        .max((dst_bounds[1].floor() as i64).saturating_sub(expand_dst));
    let x1 = ((src_bounds[2].floor() as i64).saturating_sub(inset_src))
        .min((dst_bounds[2].ceil() as i64).saturating_add(expand_dst));
    let y1 = ((src_bounds[3].floor() as i64).saturating_sub(inset_src))
        .min((dst_bounds[3].ceil() as i64).saturating_add(expand_dst));
    (x0 <= x1 && y0 <= y1).then_some([x0, y0, x1, y1])
}

/// Generate deterministic candidate positions inside the overlap of one source patch and one
/// reachable destination, prioritizing well-centered sites and expanding coarse-to-fine.
/// Returns `(candidates, truncated)` where `truncated` is true if the overlap could hold more
/// distinct positions than the deterministic search cap generated.
fn generate_candidates(
    src_bounds: [f64; 4],
    src_witness: Option<Point>,
    dst: &Destination<'_>,
    diameter_nm: i64,
) -> (Vec<Point>, bool) {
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
            if (x0..=x1).contains(&anchor.x_nm) && (y0..=y1).contains(&anchor.y_nm) && !push(*anchor) {
                return (out, true);
            }
            if let Some([a, b]) = contour.track_centerline() {
                // Sample midpoint first, then binary subdivisions along the segment.
                for &(num, den) in &[(1, 2), (1, 4), (3, 4), (1, 8), (3, 8), (5, 8), (7, 8), (0, 1), (1, 1)] {
                    let px = a.x_nm + ((b.x_nm - a.x_nm) as i128 * num / den) as i64;
                    let py = a.y_nm + ((b.y_nm - a.y_nm) as i128 * num / den) as i64;
                    if (x0..=x1).contains(&px) && (y0..=y1).contains(&py) && !push(Point { x_nm: px, y_nm: py }) {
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
                    if (x0..=x1).contains(&p.x_nm) && (y0..=y1).contains(&p.y_nm) && !push(p) {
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
        let cols = width / step + 1;
        let rows = height / step + 1;
        if cols.saturating_mul(rows) > 4096 {
            truncated = true;
            // Sample a bounded 16x16 deterministic grid spanning the full overlap box.
            let sx = (width / 15).max(1);
            let sy = (height / 15).max(1);
            let mut ring = Vec::new();
            for r in 0..=15 {
                let py = (y0 + r * sy).min(y1);
                for c in 0..=15 {
                    let px = (x0 + c * sx).min(x1);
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
        let mut ring = Vec::with_capacity((cols * rows) as usize);
        for r in 0..rows {
            let py = (y0 + r * step).min(y1);
            for c in 0..cols {
                let px = (x0 + c * step).min(x1);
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

/// True when a candidate via at `at` makes genuine annular copper contact with `dst` on its layer.
fn destination_contacts_via(dst: &Destination<'_>, at: Point, diameter_nm: i64, drill_nm: i64) -> Result<bool, CommandError> {
    match dst {
        Destination::PourIsland { prepared, .. } => island_covers_disk(prepared, at, diameter_nm),
        Destination::CopperItem { contour, .. } => {
            // Require the mid-annular-ring disk to touch the destination copper so the full via
            // annular ring has positive copper overlap rather than zero-area grazing tangency.
            let mid_radius = (diameter_nm as f64 + drill_nm as f64) / 4.0;
            let probe = Contour::capsule(at, at, mid_radius);
            Ok(probe.touches(contour))
        }
    }
}

/// Check fast full-span geometric clearance against foreign copper items in `geometry`.
/// Returns `(hard_short_or_mech, clearance_tight)` where `hard_short_or_mech` means physical
/// overlap (`gap <= 0`) with a foreign conductor or mechanical opening.
fn foreign_obstacle_status(
    geometry: &BoardGeometry,
    at: Point,
    diameter_nm: i64,
    clearance_nm: i64,
    zone_intrinsic_nets: &BTreeSet<usize>,
) -> (bool, bool) {
    let radius = diameter_nm as f64 / 2.0;
    let via_contour = Contour::capsule(at, at, radius);
    let pad = clearance_nm as f64 + radius + 2.0;
    let x = at.x_nm as f64;
    let y = at.y_nm as f64;
    let mut tight = false;
    for (idx, item) in geometry.items.iter().enumerate() {
        let [bx0, by0, bx1, by1] = item.contour.bounds();
        if x + pad < bx0 || x - pad > bx1 || y + pad < by0 || y - pad > by1 {
            continue;
        }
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
        self.commit_copper_edit_with_report(prepared)?
            .1
            .ok_or_else(|| CommandError::Unavailable("Island stitch planning returned no report".into()))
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

    let zone = project
        .board
        .zones
        .iter()
        .find(|z| z.id == zone_id)
        .ok_or_else(|| CommandError::NotFound(format!("unknown zone {zone_id}")))?;
    if let Some(layer) = requested_layer
        && !zone.layers.contains(&layer)
    {
        return Err(CommandError::InvalidParams(format!("layer {layer} is not part of zone {zone_id}")));
    }
    if let Some(group) = caller_group
        && project.board.vias.iter().any(|via| via.stitch_group == Some(group))
    {
        return Err(CommandError::InvalidParams(format!(
            "stitch group {group} is already used by existing vias; choose a fresh group UUID"
        )));
    }

    let net = zone.net;
    let address = NetAddress { project: project.id, scope: project.net_scope(), net };
    let net_state = project.via_net_state(address);
    if net_state != "active" {
        return Err(CommandError::InvalidParams(format!(
            "the zone's net is {net_state}; resolve it before stitching disconnected islands"
        )));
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

    // Build shared board geometry & component analysis matching canvas island classification.
    let (geometry, _, _) =
        BoardGeometry::try_with_physical_islands(view).map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
    let (baseline_groups, baseline_refs) = analyze_components(view, &baseline_fill, &geometry.lands);
    let shorted = net_is_shorted(view, net, &baseline_report, &baseline_groups);
    let baseline_ref_comp = (!shorted).then(|| baseline_refs.get(&net).copied()).flatten();
    let orig_ref_terminals: BTreeSet<Terminal> = baseline_ref_comp
        .and_then(|comp| baseline_groups.get(&comp))
        .filter(|group| !group.unknown && group.net == Some(net))
        .map(|group| group.pads.clone())
        .unwrap_or_default();

    // Collect intrinsic net indices for keepout pad-net exceptions and fast foreign-obstacle ranking.
    let mut zone_intrinsic_nets: BTreeSet<usize> = fill::persistent_memberships(view)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(idx, mapped)| (mapped == Some(net)).then_some(idx))
        .collect();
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
        let mut order: Vec<(usize, Option<Point>, [f64; 4])> = zone_fill
            .islands
            .iter()
            .enumerate()
            .map(|(i_idx, island)| {
                let witness = fill::island_point(island);
                let bounds = island.region.bounds_nm().unwrap_or([0.0; 4]);
                (i_idx, witness, bounds)
            })
            .collect();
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
            let prepared = island
                .region
                .bounds_nm()
                .map(|b| PreparedIsland { region: &island.region, bounds: b, boundaries: island.region.boundaries().ok() });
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
            patches.push(TargetPatch {
                layer,
                status: conn.status,
                witness,
                prepared,
                repaired_by: None,
                failure_reason: initial_reason,
            });
        }
    }

    // Build reachable destinations on OTHER copper layers belonging strictly to the baseline
    // reference component (never orphans, split components, or unknown copper).
    let mut destinations: Vec<Destination<'_>> = Vec::new();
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
                destinations.push(Destination::PourIsland {
                    layer: z_fill.layer,
                    prepared: PreparedIsland { region: &island.region, bounds, boundaries: island.region.boundaries().ok() },
                    witness: fill::island_point(island),
                });
            }
        }
        // 2. Other physically reachable same-net copper items (pads, tracks, arcs, vias) in the reference component.
        if let Some(ref_nodes) = baseline_fill.members.get(ref_id) {
            for &node in ref_nodes {
                let Some(item) = geometry.items.get(node).filter(|item| !item.mechanical) else {
                    continue;
                };
                if item.kind == ObjectKind::Other {
                    continue;
                }
                let bounds = item.contour.bounds();
                for &layer in &item.layers {
                    destinations.push(Destination::CopperItem { layer, contour: &item.contour, bounds, anchor: item.at });
                }
            }
        }
    }

    // Prebuild fast keepout & hole checks for candidate prefiltering.
    let keepouts = CopperKeepouts::forbidding(view, &[Restriction::Vias])
        .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
    let drilled_holes = drc::drilled_holes(view);
    let mut occupied: BTreeSet<(i64, i64)> = project.board.vias.iter().map(|via| (via.at.x_nm, via.at.y_nm)).collect();
    let hole_to_hole_limit = effective.hole_spacing.hole_to_hole_nm.unwrap_or(0);

    // Choose a single fresh non-colliding stitch group UUID for all placed vias in this run.
    let stitch_group = match caller_group {
        Some(group) => group,
        None => {
            let existing_groups: BTreeSet<Uuid> = project.board.vias.iter().filter_map(|v| v.stitch_group).collect();
            let mut fresh = crate::fresh_id()?;
            while existing_groups.contains(&fresh) {
                fresh = crate::fresh_id()?;
            }
            fresh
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

    for patch_idx in 0..patches.len() {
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
        let mut raw_candidates: Vec<RankedCandidate> = Vec::new();
        let mut any_dest_on_other_layer = false;
        let mut any_overlap_generated = false;
        let mut search_truncated = false;
        let mut seen_sites: BTreeSet<(i64, i64)> = BTreeSet::new();
        let mut saw_prefilter_block: Option<String> = None;

        for dst in &destinations {
            if dst.layer() == src_layer {
                continue;
            }
            any_dest_on_other_layer = true;
            let (pts, truncated) = generate_candidates(src_bounds, src_witness, dst, diameter_nm);
            if truncated {
                search_truncated = true;
            }
            if pts.is_empty() {
                continue;
            }
            any_overlap_generated = true;
            let Some([ox0, oy0, ox1, oy1]) = overlap_box(src_bounds, dst, diameter_nm) else {
                continue;
            };
            let cx = ox0.midpoint(ox1);
            let cy = oy0.midpoint(oy1);
            for at in pts {
                yield_unit().await;
                check_cancel(&canceled)?;
                if seen_sites.len() >= MAX_PREFILTER_PER_PATCH {
                    search_truncated = true;
                    break;
                }
                if !seen_sites.insert((at.x_nm, at.y_nm)) {
                    continue;
                }
                let Some(src_prepared) = patches[patch_idx].prepared.as_ref() else {
                    continue;
                };
                if !island_covers_disk(src_prepared, at, diameter_nm)? {
                    continue;
                }
                if !destination_contacts_via(dst, at, diameter_nm, drill_nm)? {
                    continue;
                }
                if occupied.contains(&(at.x_nm, at.y_nm)) {
                    saw_prefilter_block.get_or_insert_with(|| "occupied".to_owned());
                    record_skip(src_layer, at, "occupied".to_owned());
                    continue;
                }
                // Check drill overlap against existing holes and already-accepted vias.
                let drill_contour = Contour::capsule(at, at, drill_nm as f64 / 2.0);
                let hits_hole = drilled_holes
                    .iter()
                    .any(|(_, hole)| drc::violates_drill_spacing(drill_contour.gap(hole), hole_to_hole_limit))
                    || accepted_vias.iter().any(|existing| {
                        let existing_drill = Contour::capsule(existing.at, existing.at, existing.drill_nm as f64 / 2.0);
                        drc::violates_drill_spacing(drill_contour.gap(&existing_drill), hole_to_hole_limit)
                    });
                if hits_hole {
                    saw_prefilter_block.get_or_insert_with(|| "hole_to_hole".to_owned());
                    record_skip(src_layer, at, "hole_to_hole".to_owned());
                    continue;
                }
                // Check footprint via keepouts on the full through-via span.
                let via_contour = Contour::capsule(at, at, diameter_nm as f64 / 2.0);
                let mut hits_keepout = false;
                if let Some(hit) = keepouts.matches(&via_contour, &copper_stack, Restriction::Vias, &zone_intrinsic_vec, None).next() {
                    match hit {
                        Ok(_) => hits_keepout = true,
                        Err(msg) => return Err(CommandError::Unavailable(format!("cannot verify stitching vias: {msg}"))),
                    }
                }
                if hits_keepout {
                    saw_prefilter_block.get_or_insert_with(|| "rule_area".to_owned());
                    record_skip(src_layer, at, "rule_area".to_owned());
                    continue;
                }
                // Fast foreign-obstacle check: hard overlaps are skipped immediately; tight sites are deprioritized.
                let (hard_short, tight) = foreign_obstacle_status(&geometry, at, diameter_nm, values.clearance_nm, &zone_intrinsic_nets);
                if hard_short {
                    saw_prefilter_block.get_or_insert_with(|| "short".to_owned());
                    record_skip(src_layer, at, "short".to_owned());
                    continue;
                }
                // Count how many OTHER still-unrepaired patches of this pour on other layers this
                // through-via would also cover, so one via repairs multiple patches when possible.
                let mut extra_patches = 0usize;
                for (other_idx, other) in patches.iter().enumerate() {
                    if other_idx == patch_idx || other.layer == src_layer || other.repaired_by.is_some() || other.failure_reason.is_some() {
                        continue;
                    }
                    if let Some(other_prep) = other.prepared.as_ref()
                        && island_covers_disk(other_prep, at, diameter_nm)?
                    {
                        extra_patches += 1;
                    }
                }
                let dx = (at.x_nm - cx) as i128;
                let dy = (at.y_nm - cy) as i128;
                raw_candidates.push(RankedCandidate {
                    tight: u8::from(tight),
                    kind: dst.kind_priority(),
                    extra_patches: Reverse(extra_patches),
                    dist_sq: dx * dx + dy * dy,
                    at,
                });
            }
        }

        if raw_candidates.is_empty() {
            let reason = if !any_dest_on_other_layer {
                "no_other_layer_copper".to_owned()
            } else if !any_overlap_generated {
                "no_reachable_overlap".to_owned()
            } else if search_truncated {
                "bounded_search_exhausted".to_owned()
            } else if let Some(block) = saw_prefilter_block {
                block
            } else {
                "no_reachable_overlap".to_owned()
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
            let cand_lands = track::lands(cand_view);
            let (cand_groups, _) = analyze_components(cand_view, &cand_fill, &cand_lands);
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
            if !witness_reaches_original_reference(&cand_fill, &cand_groups, zone_id, net, src_layer, w, &orig_ref_terminals)? {
                let reason = "not_connected_after_refill".to_owned();
                last_trial_reason = Some(reason.clone());
                record_skip(src_layer, at, reason);
                continue;
            }

            // Ensure no previously connected or already-repaired patch regressed.
            let mut preserved_ok = true;
            for &(pl, pw) in &preserved_connected_witnesses {
                if !witness_reaches_original_reference(&cand_fill, &cand_groups, zone_id, net, pl, pw, &orig_ref_terminals)? {
                    preserved_ok = false;
                    break;
                }
            }
            if preserved_ok {
                for other in &patches {
                    if other.repaired_by.is_some()
                        && let Some(ow) = other.witness
                        && !witness_reaches_original_reference(&cand_fill, &cand_groups, zone_id, net, other.layer, ow, &orig_ref_terminals)?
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

            // Verified! Accept this via and mark every target patch now proven connected to
            // the original reference terminals (avoiding redundant vias for shared components
            // or multi-layer patches, including earlier patches in the same component that
            // lacked direct overlap themselves).
            let mut repaired_now = 0usize;
            for other in &mut patches {
                if other.repaired_by.is_some() {
                    continue;
                }
                if let Some(ow) = other.witness
                    && witness_reaches_original_reference(&cand_fill, &cand_groups, zone_id, net, other.layer, ow, &orig_ref_terminals)?
                {
                    other.repaired_by = Some(at);
                    other.failure_reason = None;
                    repaired_now += 1;
                }
            }
            occupied.insert((at.x_nm, at.y_nm));
            accepted_vias.push(trial_via);
            accepted_patch_counts.push(repaired_now);
            accepted_project = cand_project;
            placed_for_patch = true;
            break;
        }

        if !placed_for_patch && patches[patch_idx].repaired_by.is_none() {
            let reason = if hit_trial_budget || search_truncated {
                "bounded_search_exhausted".to_owned()
            } else if let Some(r) = last_trial_reason {
                r
            } else if let Some(b) = saw_prefilter_block {
                b
            } else {
                "no_legal_site".to_owned()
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

    let already_connected_json: Vec<Value> = already_connected_entries
        .iter()
        .map(|(layer, at)| json!({"layer": layer, "at": at}))
        .collect();

    let skipped_json: Vec<Value> = skipped_entries
        .iter()
        .map(|(layer, at, reason)| json!({"layer": layer, "at": at, "reason": reason}))
        .collect();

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