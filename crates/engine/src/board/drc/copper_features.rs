//! Optional minimum connection width and copper sliver checks shared by the synchronous
//! checker and the resumable DRC job.
//!
//! Both rules inspect the actual finished copper geometry on each copper layer: pads (including
//! shaped and compound pads), tracks, circular arcs, vias, net-tie artwork and retained filled
//! zone copper. Connected same-net copper on each layer is united analytically and tested by
//! morphological opening at half the rule limit:
//! - A component removed by opening that bridges two or more contacts on the opened body (or
//!   connects an otherwise-detached pad or via to that body) is a connection narrowing. Its
//!   exact minimum width is the shortest distance between its opposite free copper walls, and
//!   its marker sits at the midpoint of that narrowest throat. Grazing joins, short
//!   parallel-sided runs, and sharp notch pinches can survive opening intact; also check local
//!   constrictions between opposing boundary corners (including stepped edge endpoints),
//!   opposing straight walls, and receding corners projected perpendicularly onto opposing
//!   straight edge interiors. Wider copper on both sides can anchor a throat even if the
//!   rule opening removes the entire island. For a constant-width bend, reopen just above
//!   its width, or trace tangent centerlines when no integer opening separates the ends.
//! - An isolated strip narrower than the sliver limit (discounting the local widening at
//!   equal-width elbows), or a single-contact copper wedge/finger extending further than the
//!   sliver limit beyond the opened body, is a copper sliver. Normal rectangular (90°), chamfered (135°) and 45° corners
//!   never protrude far enough to trigger it.
//!
//! A unit visits one record, pair or edge, or invokes one indivisible planar operation.
//! Kernel operations (including bounds, offsets and booleans) are not time-sliced internally;
//! the quota bounds calls, not their running time. Both hosts poll the same continuation.

use super::{Cursor, Findings, Fingerprint, Kind, Origin, Point, Violation, waivers::Measure};
use crate::board::{
    clearance::{BoardGeometry, ObjectKind},
    fill::Fill,
    geometry::Contour,
    rules::CopperFeatures,
    setup::{Layer, LayerPurpose},
    user_artwork::CopperOwner,
    view::BoardView,
    work::{Source, yield_unit},
};
use pcbcraft_geometry::planar::{Boundary, Edge, Operation, Regions};
use std::{
    cmp::Ordering as CmpOrdering,
    collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque},
    f64::consts::{FRAC_PI_2, PI, TAU},
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Waker},
};
use uuid::Uuid;

/// How much smaller each retry of a degenerate kernel opening makes the radius.
const OPENING_RETRY_STEP_NM: i64 = 1_000;
/// How many smaller radii are attempted before accepting an opening refusal.
const OPENING_RETRIES: i64 = 3;
/// Distance tolerance (in nanometres) for classifying a boundary edge of `R \ O` as lying on `∂O`.
const CONTACT_TOL_NM: f64 = 25.0;
/// Boundary-gap threshold (in nanometres) for attributing a member piece to an offending feature.
const ATTRIBUTION_GAP_NM: f64 = 100.0;
/// Binary-search erosion steps for the initial medial sample (not a clearance proof).
const SLIVER_SEARCH_STEPS: u8 = 10;
/// Tolerance (in nanometres) for strict `< limit` comparisons to avoid round-off false positives.
const WIDTH_TOL_NM: f64 = 0.5;
/// Maximum distinct edge-normal directions tested by the exact slab-width pre-check.
const ISOLATED_SLAB_DIRS: usize = 32;
/// Maximum cell splits in [`isolated_below_limit`] before switching to the exact eroded-core
/// medial-axis clearance check.
const ISOLATED_SEARCH_CAP: usize = 2048;
/// Inward erosion safety margin (in nanometres, 100× kernel tolerance) for isolating the
/// remaining core before exact medial-axis maximum evaluation.
const CORE_EROSION_MARGIN_NM: f64 = 10.0;
/// Boundary-distance margin below `limit / 2` used when proving a segment stays sub-limit.
const SUBLIMIT_CLEARANCE_MARGIN_NM: f64 = WIDTH_TOL_NM * 0.25;

/// Source identity of one copper piece on a layer.
enum PieceSource {
    /// Non-mechanical copper object from [`BoardGeometry::items`].
    Item(usize),
    /// Authored footprint net-tie copper polygon.
    NetTie(usize),
    /// Retained island `(zone_index, island_index)` from [`Fill::zones`].
    ZoneIsland { zone_id: Uuid, zone_idx: usize, island_idx: usize },
}

/// One copper piece on the active layer, with its bounding box and physical-island key.
struct Piece {
    source: PieceSource,
    bounds: [f64; 4],
    /// Contact group including direct pad-to-pad joins, before the layer-local union.
    item_island: Option<usize>,
    /// Placed net-tie group for pads whose direct contact is omitted from `geometry.members`.
    tie_group: Option<usize>,
}

/// Converted planar geometry of one member in the active cluster.
struct MemberRegion {
    name: String,
    region: Regions,
    bounds: [f64; 4],
    pad_or_via_anchor: Option<[f64; 2]>,
}

/// A connected component of `R \ O` waiting to be classified and measured.
struct DiffCandidate {
    component: Regions,
}

struct OpenedIsland {
    opened: Regions,
    opened_islands: Vec<Regions>,
    diff: Vec<DiffCandidate>,
}

/// Net-tie copper artwork collected once per check when any footprint defines net ties.
struct NetTieArtwork {
    layer: Uuid,
    owner: String,
    points: Vec<[i64; 2]>,
    bounds: [f64; 4],
}

/// The future owns the job's inputs across suspensions. Return them rather than destroying
/// the whole board geometry in the final poll.
type ResultState = (BoardGeometry, Findings);
pub(super) struct CopperFeatureCheck {
    task: Pin<Box<dyn Future<Output = ResultState> + Send>>,
    layers: usize,
    completed: Arc<AtomicUsize>,
}

impl CopperFeatureCheck {
    pub(super) fn new(
        source: &Source,
        geometry: BoardGeometry,
        fill: Option<Arc<Fill>>,
        mut found: Findings,
        projection: crate::board::view::ProjectionIndex,
    ) -> Self {
        let snapshot = source.snapshot.clone();
        let target = source.target;
        let rules = source.effective.copper_features;
        let layers = snapshot.board_view(target).map_or(0, |v| v.layers().into_iter().filter(|l| l.purpose == LayerPurpose::Copper).count());
        let completed = Arc::new(AtomicUsize::new(0));
        let progress = completed.clone();
        let task = Box::pin(async move {
            if let Some(view) = snapshot.board_view(target) {
                inspect(view, rules, &geometry, fill.as_deref(), &mut found, &progress, projection).await;
            }
            (geometry, found)
        });
        Self { task, layers, completed }
    }
    pub(super) fn len(&self) -> usize {
        self.layers.max(1)
    }
    pub(super) fn done(&self) -> usize {
        self.completed.load(Ordering::Relaxed)
    }
    pub(super) fn step(&mut self, budget: usize) -> Option<ResultState> {
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if let std::task::Poll::Ready(result) = self.task.as_mut().poll(&mut cx) {
                return Some(result);
            }
        }
        None
    }
}

pub(super) fn check(view: BoardView<'_>, rules: CopperFeatures, geometry: &BoardGeometry, fill: Option<&Fill>, found: &mut Findings) {
    let completed = AtomicUsize::new(0);
    let mut task = std::pin::pin!(inspect(view, rules, geometry, fill, found, &completed, Default::default()));
    let mut cx = Context::from_waker(Waker::noop());
    while task.as_mut().poll(&mut cx).is_pending() {}
}

async fn inspect(
    view: BoardView<'_>,
    rules: CopperFeatures,
    geometry: &BoardGeometry,
    fill: Option<&Fill>,
    found: &mut Findings,
    completed: &AtomicUsize,
    projection: crate::board::view::ProjectionIndex,
) {
    let conn = rules.min_connection_width_nm.filter(|&n| n > 0);
    let sliver = rules.min_copper_sliver_nm.filter(|&n| n > 0);
    let Some(max_limit) = conn.max(sliver) else { return };
    let mut ties = collect_net_ties(view, projection).await;
    let mut pass = CopperPass::new(found);
    if pass.replay {
        // The cursor's item tie-breaker is needed even for findings discovered BEFORE it.
        // Recover just that list without consuming a waiver or counting any findings.
        scan(&mut pass, view, geometry, fill, &ties, (conn, sliver, max_limit), completed).await;
        pass.replay = false;
        pass.ordinal = 0;
    }
    scan(&mut pass, view, geometry, fill, &ties, (conn, sliver, max_limit), completed).await;
    if let Some(mut items) = pass.cursor_items {
        while items.pop().is_some() {
            yield_unit().await;
        }
    }
    while ties.pop().is_some() {
        yield_unit().await;
    }
}

/// The discovery ordinal is local to copper and includes waived candidates. This makes
/// recovery independent of other DRC stages and keeps the two passes in the same order.
struct CopperPass<'a> {
    found: &'a mut Findings,
    ordinal: usize,
    replay: bool,
    cursor_items: Option<Vec<String>>,
}

impl<'a> CopperPass<'a> {
    fn new(found: &'a mut Findings) -> Self {
        let replay = found.page.after.as_ref().is_some_and(|after| matches!(after.0.0, Kind::ConnectionWidth | Kind::CopperSliver));
        Self { found, ordinal: 0, replay, cursor_items: None }
    }
}

async fn scan(
    pass: &mut CopperPass<'_>,
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    fill: Option<&Fill>,
    ties: &[NetTieArtwork],
    (conn, sliver, max_limit): (Option<i64>, Option<i64>, i64),
    completed: &AtomicUsize,
) {
    // Object::island is the pre-pad-pass routed root used by clearance and fill.
    // Use the merged contact graph for artwork, keeping the original keys for
    // additional objects (e.g. net-tie graphics) outside that graph.
    let mut groups_by_item = Vec::with_capacity(geometry.items.len());
    for item in &geometry.items {
        yield_unit().await;
        groups_by_item.push(item.island);
    }
    for (group, nodes) in geometry.members.iter().enumerate() {
        yield_unit().await;
        for &node in nodes {
            yield_unit().await;
            if let Some(slot) = groups_by_item.get_mut(node) {
                *slot = group;
            }
        }
    }
    for layer in view.layers() {
        yield_unit().await;
        if pass.replay && pass.cursor_items.is_some() {
            break;
        }
        if layer.purpose != LayerPurpose::Copper {
            continue;
        }
        let mut pieces = Vec::new();
        for (idx, item) in geometry.items.iter().enumerate() {
            yield_unit().await;
            if !item.mechanical && item.layers.contains(&layer.id) {
                let tie_group = geometry.net_tie_group(&item.name).map(|(group, _)| group);
                pieces.push(Piece {
                    source: PieceSource::Item(idx),
                    bounds: item.contour.bounds(),
                    item_island: Some(groups_by_item[idx]),
                    tie_group,
                });
            }
        }
        if let Some(fill) = fill {
            for (zone_idx, z) in fill.zones.iter().enumerate() {
                yield_unit().await;
                if z.layer != layer.id {
                    continue;
                }
                for (island_idx, island) in z.islands.iter().enumerate() {
                    yield_unit().await;
                    if let Some(bounds) = island.region.bounds_nm() {
                        pieces.push(Piece {
                            source: PieceSource::ZoneIsland { zone_id: z.id, zone_idx, island_idx },
                            bounds,
                            item_island: None,
                            tie_group: None,
                        });
                    }
                }
            }
        }
        for (i, tie) in ties.iter().enumerate() {
            yield_unit().await;
            if tie.layer == layer.id {
                pieces.push(Piece { source: PieceSource::NetTie(i), bounds: tie.bounds, item_island: None, tie_group: None });
            }
        }
        let mut groups = clusters(pieces, fill).await;
        while let Some((_, group)) = groups.pop_first() {
            yield_unit().await;
            if pass.replay && pass.cursor_items.is_some() {
                continue;
            }
            if let [Piece { source: PieceSource::Item(idx), .. }] = group.as_slice()
                && let Some(width) = simple_convex_min_width(&geometry.items[*idx].contour)
                && width + WIDTH_TOL_NM >= max_limit as f64
            {
                continue;
            }
            let mut members = Vec::new();
            let mut queue = VecDeque::new();
            for piece in group {
                yield_unit().await;
                if let Some(member) = convert_piece(&piece, geometry, fill, ties).await {
                    yield_unit().await;
                    queue.push_back(member.region.clone());
                    members.push(member);
                }
            }
            while let Some(a) = queue.pop_front() {
                yield_unit().await;
                let mut fallback = None;
                if let Some(b) = queue.pop_front() {
                    match a.boolean(&b, Operation::Union) {
                        Ok(united) => {
                            queue.push_back(united);
                            continue;
                        }
                        Err(_) => fallback = Some(b),
                    }
                }
                for region in std::iter::once(a).chain(fallback) {
                    yield_unit().await;
                    for island in region.islands() {
                        yield_unit().await;
                        inspect_island(&island, &members, conn, sliver, &layer, pass).await;
                        yield_unit().await;
                    }
                }
            }
            while members.pop().is_some() {
                yield_unit().await;
            }
        }
        if !pass.replay {
            completed.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Sweep by lower X, retaining the range cursor across suspensions. The integer key is
/// rounded outwards; the exact two-axis envelope test still decides each pair.
async fn clusters(pieces: Vec<Piece>, fill: Option<&Fill>) -> BTreeMap<usize, Vec<Piece>> {
    let mut order = BTreeSet::new();
    let mut parent = Vec::with_capacity(pieces.len());
    for (i, p) in pieces.iter().enumerate() {
        yield_unit().await;
        order.insert((p.bounds[0].floor() as i64, i));
        parent.push(i);
    }
    while let Some((_, i)) = order.pop_first() {
        yield_unit().await;
        let p = &pieces[i];
        for &(_, j) in order.range(..=(((p.bounds[2] + 1.0).floor() as i64), usize::MAX)) {
            #[cfg(test)]
            PAIR_VISITS.update(|n| n + 1);
            yield_unit().await;
            let q = &pieces[j];
            if boxes_within(p.bounds, q.bounds, 1.0) && pieces_may_connect(p, q, fill).await {
                let a = uf_find(&mut parent, i).await;
                let b = uf_find(&mut parent, j).await;
                parent[a.max(b)] = a.min(b);
            }
        }
    }
    let mut groups = BTreeMap::new();
    for (i, p) in pieces.into_iter().enumerate() {
        yield_unit().await;
        let root = uf_find(&mut parent, i).await;
        groups.entry(root).or_insert_with(Vec::new).push(p);
    }
    groups
}

#[cfg(test)]
thread_local! {
    static PAIR_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[test]
fn dense_overlap_visits_at_most_one_pair_per_poll() {
    let pieces = (0..65).map(|i| Piece { source: PieceSource::Item(i), bounds: [0., 0., 10., 10.], item_island: Some(0), tie_group: None }).collect();
    let mut task = std::pin::pin!(clusters(pieces, None));
    let mut cx = Context::from_waker(Waker::noop());
    PAIR_VISITS.set(0);
    loop {
        let before = PAIR_VISITS.get();
        let result = task.as_mut().poll(&mut cx);
        assert!(PAIR_VISITS.get() - before <= 1);
        if let std::task::Poll::Ready(groups) = result {
            assert_eq!(groups[&0].len(), 65);
            assert_eq!(PAIR_VISITS.get(), 65 * 64 / 2);
            break;
        }
    }
}

/// Use the same whole nanometres as `measure`. Both checks require a shortfall of
/// more than half a nanometre, so rounding to that precision preserves the inequality.
fn width_finding(kind: Kind, layer: &Layer, width: f64, limit: i64, at: Point, items: Vec<String>) -> Violation {
    let feature = if kind == Kind::ConnectionWidth { "connection" } else { "sliver" };
    let measure = Measure { layer: Some(layer.id), ..Measure::new(width, limit) };
    let measured = measure.value;
    let digits = if measured % 1000 == 0 && limit % 1000 == 0 { 3 } else { 6 };
    let mm = |nm: i64| format!("{:.*} mm", digits, nm as f64 / 1_000_000.0);
    Violation {
        origin: Origin::Standard,
        kind,
        message: format!("Copper {feature} width {} on {} is below the {} rule", mm(measured), layer.name, mm(limit)),
        at,
        items,
        clearance: None,
        nets: Vec::new(),
        measure: Some(measure),
    }
}

async fn inspect_island(
    island: &Regions,
    members: &[MemberRegion],
    conn: Option<i64>,
    sliver: Option<i64>,
    layer: &Layer,
    found: &mut CopperPass<'_>,
) {
    let mut markers = Vec::new();
    let mut reported_regions = Vec::new();
    let mut conn_primary_empty = false;
    let mut conn_primary_large_diff = false;
    let mut conn_fallback_non_empty = false;
    yield_unit().await;
    let boundaries = island.boundaries().unwrap_or_default();
    let elbows = match conn {
        Some(limit) => equal_width_elbows(&boundaries, limit).await,
        None => Vec::new(),
    };
    let other_elbows = match sliver {
        Some(limit) if sliver != conn => Some(equal_width_elbows(&boundaries, limit).await),
        _ => None,
    };
    let sliver_elbows = other_elbows.as_deref().unwrap_or(&elbows);

    // A connection can run through elbows between real lands. For slivers only
    // ignore elbows when they are the sole survivors of the opening; otherwise
    // keep the original contacts for protruding fingers and wedges.
    let shared = sliver == conn && elbows.is_empty();
    let probes = [(conn, false, true), (sliver.filter(|_| !shared), false, false), (conn, true, true)];
    for (limit, recover_contacts, connection) in probes {
        let Some(limit) = limit else { continue };
        yield_unit().await;
        let primary_radius = opening_radius(limit);
        let radius = if recover_contacts { primary_radius - OPENING_RETRY_STEP_NM.min(primary_radius / 2) } else { primary_radius };
        let filter = if connection { ElbowFilter::All(&elbows) } else { ElbowFilter::OnlyIfIsolated(sliver_elbows) };
        let Some(mut result) = open_and_diff(island, radius, OPENING_RETRIES, filter).await else {
            continue;
        };
        let opened = &result.opened;
        if connection {
            if !recover_contacts {
                conn_primary_empty = opened.is_empty();
            } else {
                conn_fallback_non_empty = !opened.is_empty();
            }
            for d in &result.diff {
                yield_unit().await;
                let candidate = &d.component;
                let is_large_diff = !recover_contacts
                    && candidate.bounds_nm().is_some_and(|b| b[2] - b[0] + 1.0 >= limit as f64 && b[3] - b[1] + 1.0 >= limit as f64);
                if is_large_diff {
                    conn_primary_large_diff = true;
                }
                if let Some((width, at)) = measure_neck(island, opened, &result.opened_islands, candidate, members, limit).await {
                    let pt = [at.x_nm as f64, at.y_nm as f64];
                    if is_duplicate_neck(Some(candidate), pt, &markers, &reported_regions).await {
                        if !is_large_diff {
                            reported_regions.push(candidate.clone());
                        }
                        continue;
                    }
                    markers.push(pt);
                    // A large primary diff component (`radius > limit / 2`) can absorb erased
                    // legal-width lobes and multiple distinct necks; keep its marker, not the
                    // composite region, so later smaller openings and `straight_necks` still
                    // recover other necks on that branch.
                    if !is_large_diff {
                        reported_regions.push(candidate.clone());
                    }
                    let items = attribute_items(candidate, members).await;
                    publish(found, width_finding(Kind::ConnectionWidth, layer, width, limit, at, items)).await;
                }
            }
        }
        if !recover_contacts && (!connection || shared) {
            let isolated = opened.is_empty();
            let targets = isolated.then_some(island).into_iter().chain(result.diff.iter().map(|d| &d.component));
            for target in targets {
                yield_unit().await;
                if !isolated && !is_protruding_sliver(opened, &result.opened_islands, target, members, limit).await {
                    continue;
                }
                let exclude = if isolated { sliver_elbows } else { &[] };
                if let Some((width, at)) = measure_sliver(island, target, (!isolated).then_some(opened), limit, exclude).await {
                    let items = attribute_items(target, members).await;
                    publish(found, width_finding(Kind::CopperSliver, layer, width, limit, at, items)).await;
                }
            }
        }
        while result.diff.pop().is_some() {
            yield_unit().await;
        }
        while result.opened_islands.pop().is_some() {
            yield_unit().await;
        }
    }

    if let Some(limit) = conn {
        let primary_radius = opening_radius(limit);
        let fallback_radius = primary_radius - OPENING_RETRY_STEP_NM.min(primary_radius / 2);
        let safe_max_inner = (limit - 1) / 2 - 49;
        // Near-limit bridges between legal-width shoulders of any shape (circular pads/vias,
        // 45° tracks, beveled/stepped pours) separate cleanly under whole-nm openings well inside
        // kernel tolerance; closer shortfalls are handled directly on opposing straight walls.
        if conn_fallback_non_empty && (conn_primary_empty || conn_primary_large_diff) && safe_max_inner > fallback_radius {
            let mut prev = i64::MAX;
            for offset in [0_i64, 200] {
                let radius = safe_max_inner - offset;
                if radius <= fallback_radius || radius >= prev {
                    continue;
                }
                prev = radius;
                yield_unit().await;
                let Some(mut result) = open_and_diff(island, radius, 0, ElbowFilter::All(&elbows)).await else {
                    continue;
                };
                let opened = &result.opened;
                for d in &result.diff {
                    yield_unit().await;
                    let candidate = &d.component;
                    if let Some((width, at)) = measure_neck(island, opened, &result.opened_islands, candidate, members, limit).await {
                        let pt = [at.x_nm as f64, at.y_nm as f64];
                        if is_duplicate_neck(Some(candidate), pt, &markers, &reported_regions).await {
                            continue;
                        }
                        markers.push(pt);
                        reported_regions.push(candidate.clone());
                        let items = attribute_items(candidate, members).await;
                        publish(found, width_finding(Kind::ConnectionWidth, layer, width, limit, at, items)).await;
                    }
                }
                while result.diff.pop().is_some() {
                    yield_unit().await;
                }
                while result.opened_islands.pop().is_some() {
                    yield_unit().await;
                }
            }
        }

        // Sub-nanometre shortfalls (e.g. 149999 nm under 150000 nm), cores near kernel tolerance,
        // short parallel-sided runs, grazing joins, and sharp notch pinches (including stepped
        // edge endpoints) whose morphological regrowth spans across the throat cannot always be
        // separated by opening; inspect opposing boundary corners, opposing straight walls, and
        // receding corners opposite straight edge interiors directly while requiring continuous
        // copper into wider shoulders at both ends.
        let ctx = StraightNeckContext { island, members, limit, layer, reported_regions: &reported_regions, elbows: &elbows };
        straight_necks(&ctx, boundaries, found, &mut markers).await;
    } else {
        release_boundaries(boundaries).await;
    }

    while reported_regions.pop().is_some() {
        yield_unit().await;
    }
}

/// Original boundary corner with tangents directed along the loop.
struct Corner {
    at: [f64; 2],
    incoming: [f64; 2],
    outgoing: [f64; 2],
}

impl Corner {
    /// Both incident edges recede strictly from the opposite endpoint.
    fn recedes_from(&self, toward: [f64; 2]) -> bool {
        dot(self.incoming, toward) > 1e-9 * hypot(self.incoming) && dot(self.outgoing, toward) < -1e-9 * hypot(self.outgoing)
    }

    /// Whether the chord `self -> other` (unit vector `axis`) is a local pinch whose opposing
    /// walls stay outside the diameter-disk half-spaces and strictly widen on both sides of the
    /// chord. Requiring at least one strictly receding branch on each side excludes both mouths
    /// of a parallel-sided bridge while catching corner-to-corner, corner-to-stepped-endpoint,
    /// and staggered-step throats.
    fn forms_pinch_with(&self, other: &Self, axis: [f64; 2]) -> bool {
        let a_in_len = hypot(self.incoming);
        let a_out_len = hypot(self.outgoing);
        let b_in_len = hypot(other.incoming);
        let b_out_len = hypot(other.outgoing);
        if a_in_len <= 1e-9 || a_out_len <= 1e-9 || b_in_len <= 1e-9 || b_out_len <= 1e-9 {
            return false;
        }
        let rev = [-axis[0], -axis[1]];
        let a_in = dot(self.incoming, axis) / a_in_len;
        let a_out = dot(self.outgoing, axis) / a_out_len;
        let b_in = dot(other.incoming, rev) / b_in_len;
        let b_out = dot(other.outgoing, rev) / b_out_len;
        const EPS: f64 = 1e-9;
        let non_entering = a_in >= -EPS && a_out <= EPS && b_in >= -EPS && b_out <= EPS;
        let left_widens = a_in > EPS || b_out < -EPS;
        let right_widens = a_out < -EPS || b_in > EPS;
        non_entering && left_widens && right_widens
    }
}

/// Candidate direct throat waiting for narrowest-first coalescing and publication.
#[derive(Clone, Copy)]
struct DirectThroat {
    width: f64,
    mid: [f64; 2],
    /// Optional straight-run interval `(origin, unit_dir, lo, hi)` for marker containment.
    run: Option<([f64; 2], [f64; 2], f64, f64)>,
}

impl DirectThroat {
    fn key(self) -> (u64, u64, u64) {
        (f64_order_key(self.width), f64_order_key(self.mid[0]), f64_order_key(self.mid[1]))
    }

    fn contains_marker(self, marker: [f64; 2]) -> bool {
        if dist(marker, self.mid) <= CONTACT_TOL_NM {
            return true;
        }
        if let Some((a, u, lo, hi)) = self.run {
            let along = dot(sub(marker, a), u);
            let across = cross(u, sub(marker, a));
            if along >= lo - CONTACT_TOL_NM && along <= hi + CONTACT_TOL_NM && (across - self.width * 0.5).abs() <= self.width * 0.5 + CONTACT_TOL_NM
            {
                return true;
            }
        }
        false
    }
}

impl PartialEq for DirectThroat {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for DirectThroat {}

impl PartialOrd for DirectThroat {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for DirectThroat {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        // Reverse ordering so `BinaryHeap::pop` yields the narrowest throat first.
        other.key().cmp(&self.key())
    }
}

/// Opening can leave a grazing join or stepped-endpoint pinch intact. Erosion also rounds back
/// sharp corners, and a return path can connect the two shoulders elsewhere. Test local minima
/// between boundary corners on the original copper instead, including outer-to-hole pairs.
async fn grazing_necks(
    ctx: &StraightNeckContext<'_>,
    shoulders: &mut ShoulderSearch<'_>,
    all_corners: &[Corner],
    markers: &[[f64; 2]],
    candidates: &mut BinaryHeap<DirectThroat>,
) {
    let limit = ctx.limit as f64;
    let mut cells = BTreeMap::<(i64, i64), Vec<usize>>::new();
    for (idx, corner) in all_corners.iter().enumerate() {
        yield_unit().await;
        // A sub-limit chord cannot span more than one cell in either direction.
        let [x, y] = corner.at.map(|v| (v / limit).floor() as i64);
        for dx in -1..=1 {
            for dy in -1..=1 {
                yield_unit().await;
                let Some(others) = cells.get(&(x.saturating_add(dx), y.saturating_add(dy))) else { continue };
                for &other_idx in others {
                    yield_unit().await;
                    let Some(throat) = grazing_throat(ctx, shoulders, corner, &all_corners[other_idx], markers).await else {
                        continue;
                    };
                    candidates.push(throat);
                }
            }
        }
        cells.entry((x, y)).or_default().push(idx);
    }
    while let Some((_, mut bucket)) = cells.pop_first() {
        yield_unit().await;
        while bucket.pop().is_some() {
            yield_unit().await;
        }
    }
}

async fn grazing_throat(
    ctx: &StraightNeckContext<'_>,
    shoulders: &mut ShoulderSearch<'_>,
    a: &Corner,
    b: &Corner,
    markers: &[[f64; 2]],
) -> Option<DirectThroat> {
    let limit = ctx.limit as f64;
    let width = dist(a.at, b.at);
    if width <= WIDTH_TOL_NM || width + WIDTH_TOL_NM >= limit {
        return None;
    }
    let axis = sub(b.at, a.at).map(|v| v / width);
    if !a.forms_pinch_with(b, axis) {
        return None;
    }
    // The diameter disk must be inside copper, not across a gap or a cutout.
    let mid = [(a.at[0] + b.at[0]) * 0.5, (a.at[1] + b.at[1]) * 0.5];
    if is_duplicate_neck(None, mid, markers, ctx.reported_regions).await {
        return None;
    }
    yield_unit().await;
    if -ctx.island.signed_point_margin_nm(mid).ok()?? + WIDTH_TOL_NM < width * 0.5 {
        return None;
    }
    for dir in [[-axis[1], axis[0]], [axis[1], -axis[0]]] {
        shoulders.require_shoulder(ctx, mid, dir, axis, width).await?;
    }
    Some(DirectThroat { width, mid, run: None })
}

async fn is_duplicate_neck(candidate: Option<&Regions>, at: [f64; 2], markers: &[[f64; 2]], reported_regions: &[Regions]) -> bool {
    for &marker in markers {
        yield_unit().await;
        if dist(marker, at) <= CONTACT_TOL_NM
            || candidate.and_then(|c| c.signed_point_margin_nm(marker).ok().flatten()).is_some_and(|m| m <= CONTACT_TOL_NM)
        {
            return true;
        }
    }
    for region in reported_regions {
        yield_unit().await;
        if region.signed_point_margin_nm(at).ok().flatten().is_some_and(|m| m <= CONTACT_TOL_NM) {
            return true;
        }
    }
    false
}

struct StraightNeckContext<'a> {
    island: &'a Regions,
    members: &'a [MemberRegion],
    limit: i64,
    layer: &'a Layer,
    reported_regions: &'a [Regions],
    elbows: &'a [Elbow],
}

struct ShoulderProbe {
    end: [f64; 2],
    dir: [f64; 2],
    axis: [f64; 2],
    radius: f64,
    travel: f64,
}

fn collinear_continue(prev: ([f64; 2], [f64; 2]), next: ([f64; 2], [f64; 2])) -> bool {
    if dist(prev.1, next.0) > 1e-6 {
        return false;
    }
    let ab = sub(prev.1, prev.0);
    let bc = sub(next.1, next.0);
    let len_ab = hypot(ab);
    let len_bc = hypot(bc);
    len_ab > 1e-9 && len_bc > 1e-9 && dot(ab, bc) > 0.0 && cross(ab, bc).abs() <= 1e-9 * len_ab * len_bc
}

/// Pre-collect legal shoulder disk centers from arcs and opposing parallel walls (handles rotated
/// tracks, beveled pours and stepped shoulders without re-scanning per throat).
async fn collect_shoulder_centers(island: &Regions, boundaries: &[Boundary], lines: &[([f64; 2], [f64; 2])], limit: f64) -> Vec<[f64; 2]> {
    let radius = limit / 2.0;
    let mut shoulder_centers = Vec::new();
    for boundary in boundaries {
        yield_unit().await;
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            yield_unit().await;
            for edge in GeomEdge::from_boundary_loop(edges) {
                yield_unit().await;
                if let GeomEdge::Arc { center, radius: r, .. } = edge
                    && r + 1e-6 >= radius
                {
                    yield_unit().await;
                    if island.signed_point_margin_nm(center).ok().flatten().is_some_and(|m| -m + 1e-6 >= radius) {
                        shoulder_centers.push(center);
                    }
                }
            }
        }
    }
    for i in 0..lines.len() {
        yield_unit().await;
        let (a, b) = lines[i];
        let ab = sub(b, a);
        let len = hypot(ab);
        if len <= 1e-9 {
            continue;
        }
        let u = [ab[0] / len, ab[1] / len];
        for &(c, d) in &lines[i + 1..] {
            yield_unit().await;
            let cd = sub(d, c);
            let cd_len = hypot(cd);
            let sin_theta = if cd_len > 1e-9 { cross(ab, cd).abs() / (len * cd_len) } else { f64::INFINITY };
            if cd_len <= 1e-9 || dot(ab, cd) >= 0.0 || sin_theta > 1e-6 {
                continue;
            }
            let lo = dot(sub(d, a), u).max(0.0);
            let hi = dot(sub(c, a), u).min(len);
            let gap = cross(u, sub(c, a));
            if hi <= lo || (hi - lo) * sin_theta > 0.05 || gap + 1e-6 < limit {
                continue;
            }
            let at = |along: f64| [a[0] + u[0] * along - u[1] * (gap * 0.5), a[1] + u[1] * along + u[0] * (gap * 0.5)];
            let candidates = if hi - lo >= 2.0 * radius {
                [Some(at((lo + hi) * 0.5)), Some(at(lo + radius)), Some(at(hi - radius))]
            } else {
                [Some(at((lo + hi) * 0.5)), None, None]
            };
            for cand in candidates.into_iter().flatten() {
                yield_unit().await;
                if island.signed_point_margin_nm(cand).ok().flatten().is_some_and(|m| -m + 1e-6 >= radius) {
                    shoulder_centers.push(cand);
                }
            }
        }
    }
    shoulder_centers
}

/// Test opposing corners, straight and curved walls, and receding corners opposite wall
/// interiors directly for sub-limit constrictions (including grazing joins, short bridges,
/// sharp notch pinches bridged by morphological regrowth, stepped edge endpoints, and near-limit
/// bridges below kernel tolerance). Each side must connect continuously through island copper to a
/// disk wider than the throat on the outgoing side, rejecting dead-end stubs, air-gap jumps,
/// and free tips. Candidate throats are published narrowest-first and coalesced when a
/// continuous sub-limit copper segment connects them with no intervening legal shoulder.
async fn straight_necks(ctx: &StraightNeckContext<'_>, boundaries: Vec<Boundary>, found: &mut CopperPass<'_>, markers: &mut Vec<[f64; 2]>) {
    let mut lines = Vec::new();
    let mut arcs = Vec::new();
    let mut all_corners = Vec::new();
    let mut reflex_corners = Vec::new();
    for boundary in &boundaries {
        yield_unit().await;
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            yield_unit().await;
            let mut loop_lines: Vec<([f64; 2], [f64; 2])> = Vec::new();
            let mut iter = GeomEdge::from_boundary_loop(edges);
            if let Some(first) = iter.next() {
                let mut prev = first;
                for next in iter.chain(std::iter::once(first)) {
                    yield_unit().await;
                    let incoming = prev.tangent(true);
                    let outgoing = next.tangent(false);
                    let idx = all_corners.len();
                    all_corners.push(Corner { at: next.start(), incoming, outgoing });
                    let turn = cross(incoming, outgoing);
                    if turn < 0.0 || (turn == 0.0 && dot(incoming, outgoing) < 0.0) {
                        reflex_corners.push(idx);
                    }
                    match prev {
                        GeomEdge::Line(a, b) if dist(a, b) > 1e-9 => {
                            if let Some(last_line) = loop_lines.last_mut()
                                && collinear_continue(*last_line, (a, b))
                            {
                                last_line.1 = b;
                            } else {
                                loop_lines.push((a, b));
                            }
                        }
                        GeomEdge::Arc { center, radius, start_angle, sweep, .. } if radius > 1e-9 && sweep.abs() > 1e-9 => {
                            arcs.push(ArcEdge { center, radius, start_angle, sweep });
                        }
                        _ => {}
                    }
                    prev = next;
                }
            }
            if matches!(loop_lines.as_slice(), [first, .., last] if collinear_continue(*last, *first))
                && let Some(tail) = loop_lines.pop()
                && let Some(first) = loop_lines.first_mut()
            {
                first.0 = tail.0;
            }
            for seg in loop_lines {
                yield_unit().await;
                lines.push(seg);
            }
        }
    }
    let mut shoulders = ShoulderSearch { island: ctx.island, boundaries: &boundaries, lines: &lines, centers: None, eroded_core: None };
    let mut candidates: BinaryHeap<DirectThroat> = BinaryHeap::new();
    let mut bends = BendSearch::default();
    grazing_necks(ctx, &mut shoulders, &all_corners, markers, &mut candidates).await;
    for i in 0..lines.len() {
        yield_unit().await;
        let (a, b) = lines[i];
        for &(c, d) in &lines[i + 1..] {
            yield_unit().await;
            if let Some(throat) = straight_throat(ctx, &mut shoulders, (a, b), (c, d), markers, &mut bends).await {
                candidates.push(throat);
            }
        }
    }
    for &idx in &reflex_corners {
        yield_unit().await;
        let corner = &all_corners[idx];
        for &(a, b) in &lines {
            yield_unit().await;
            if let Some(throat) = corner_edge_throat(ctx, &mut shoulders, corner, (a, b), markers).await {
                candidates.push(throat);
            }
        }
        for &arc in &arcs {
            yield_unit().await;
            if let Some(throat) = corner_arc_throat(ctx, &mut shoulders, corner, arc, markers).await {
                candidates.push(throat);
            }
        }
    }
    for i in 0..arcs.len() {
        yield_unit().await;
        let arc = arcs[i];
        for &other in &arcs[i + 1..] {
            yield_unit().await;
            if let Some(throat) = arc_arc_throat(ctx, &mut shoulders, arc, other, markers, &mut bends).await {
                candidates.push(throat);
            }
        }
        for &(a, b) in &lines {
            yield_unit().await;
            if let Some(throat) = arc_line_throat(ctx, &mut shoulders, arc, (a, b), markers).await {
                candidates.push(throat);
            }
        }
    }
    for elbow in ctx.elbows {
        yield_unit().await;
        bends.runs.push(Some(BendRun { width: 2.0 * elbow.radius, edge: elbow.turn, physical: false }));
    }
    let mut recovered = recover_bent_necks(ctx, bends.openings, found, markers).await;
    let mut coalesced = Vec::with_capacity(markers.len());
    for &marker in markers.iter() {
        yield_unit().await;
        coalesced.push(marker);
    }
    while let Some(throat) = candidates.pop() {
        yield_unit().await;
        if is_duplicate_neck(None, throat.mid, &[], &recovered).await {
            continue;
        }
        let mut duplicate = false;
        for &marker in markers.iter() {
            yield_unit().await;
            if throat.contains_marker(marker) {
                duplicate = true;
                break;
            }
        }
        if !duplicate {
            for &marker in &coalesced {
                yield_unit().await;
                if same_sublimit_constriction(ctx, &boundaries, &mut shoulders.eroded_core, throat.mid, marker).await {
                    duplicate = true;
                    break;
                }
            }
        }
        if duplicate {
            coalesced.push(throat.mid);
            continue;
        }
        let items = items_at(throat.mid, ctx.members).await;
        markers.push(throat.mid);
        coalesced.push(throat.mid);
        publish(found, width_finding(Kind::ConnectionWidth, ctx.layer, throat.width, ctx.limit, point_round(throat.mid), items)).await;
    }
    trace_bent_necks(ctx, &mut shoulders, bends.runs, &recovered, found, &mut coalesced).await;
    while recovered.pop().is_some() {
        yield_unit().await;
    }
    while coalesced.pop().is_some() {
        yield_unit().await;
    }
    if let Some(mut centers) = shoulders.centers {
        while centers.pop().is_some() {
            yield_unit().await;
        }
    }
    while reflex_corners.pop().is_some() {
        yield_unit().await;
    }
    while all_corners.pop().is_some() {
        yield_unit().await;
    }
    while arcs.pop().is_some() {
        yield_unit().await;
    }
    while lines.pop().is_some() {
        yield_unit().await;
    }
    release_boundaries(boundaries).await;
}

#[derive(Clone, Copy)]
struct ArcEdge {
    center: [f64; 2],
    radius: f64,
    start_angle: f64,
    sweep: f64,
}

async fn validate_curved_throat(
    ctx: &StraightNeckContext<'_>,
    shoulders: &mut ShoulderSearch<'_>,
    p1: [f64; 2],
    p2: [f64; 2],
    markers: &[[f64; 2]],
) -> Option<DirectThroat> {
    let limit = ctx.limit as f64;
    let width = dist(p1, p2);
    if width <= WIDTH_TOL_NM || width + WIDTH_TOL_NM >= limit {
        return None;
    }
    let mid = [(p1[0] + p2[0]) * 0.5, (p1[1] + p2[1]) * 0.5];
    if is_duplicate_neck(None, mid, markers, ctx.reported_regions).await {
        return None;
    }
    yield_unit().await;
    if -ctx.island.signed_point_margin_nm(mid).ok()?? + WIDTH_TOL_NM < width * 0.5 {
        return None;
    }
    let axis = sub(p2, p1).map(|v| v / width);
    let u = [-axis[1], axis[0]];
    for dir in [[-u[0], -u[1]], u] {
        shoulders.require_shoulder(ctx, mid, dir, axis, width).await?;
    }
    Some(DirectThroat { width, mid, run: None })
}

#[derive(Clone, Copy)]
struct BendRun {
    width: f64,
    edge: GeomEdge,
    /// True for a physical parallel-wall or concentric-wall centerline; false for a
    /// synthetic elbow connector used only for tracing connectivity around a corner.
    physical: bool,
}

#[derive(Default)]
struct BendSearch {
    openings: BTreeMap<i64, Vec<[f64; 2]>>,
    // Parallel wall runs first, then concentric and elbow turns. Start tracing only at turns.
    runs: Vec<Option<BendRun>>,
}

/// Outward unit tangent at one end of a centerline.
fn run_end(run: GeomEdge, at_end: bool) -> ([f64; 2], [f64; 2]) {
    let tangent = run.tangent(at_end);
    let length = hypot(tangent);
    let sign = if at_end { 1.0 } else { -1.0 };
    (if at_end { run.end() } else { run.start() }, tangent.map(|v| sign * v / length))
}

/// An integer opening above a 100000 nm bend also erases 100001 nm shoulders.
/// Follow equal-width, tangent wall pairs on the original island instead. Validate
/// the whole swept disk against the other boundaries (including holes), not just
/// the joints. A previously measured run needs no second marker around the turn.
/// Synthetic elbow connectors carry connectivity only; markers and attribution
/// always come from a validated physical straight or concentric wall-pair run.
async fn trace_bent_necks(
    ctx: &StraightNeckContext<'_>,
    shoulders: &mut ShoulderSearch<'_>,
    mut runs: Vec<Option<BendRun>>,
    recovered: &[Regions],
    found: &mut CopperPass<'_>,
    coalesced: &mut Vec<[f64; 2]>,
) {
    const EPS: f64 = 1e-4; // nm, for shared endpoints and widths after analytic union
    'seed: while let Some(seed) = runs.pop() {
        yield_unit().await;
        let Some(turn @ BendRun { width, edge: GeomEdge::Arc { .. }, .. }) = seed else { continue };
        let mut ends = [run_end(turn.edge, false), run_end(turn.edge, true)];
        let mut path = vec![turn];
        for (end, dir) in &mut ends {
            'extend: loop {
                for slot in &mut runs {
                    yield_unit().await;
                    let Some(run) = *slot else { continue };
                    if (run.width - width).abs() > EPS {
                        continue;
                    }
                    for side in [false, true] {
                        let (p, outward) = run_end(run.edge, side);
                        if dist(*end, p) <= EPS && dot(*dir, outward) < -1.0 + 1e-9 {
                            (*end, *dir) = run_end(run.edge, !side);
                            path.push(run);
                            *slot = None;
                            continue 'extend;
                        }
                    }
                }
                break;
            }
        }
        if dist(ends[0].0, ends[1].0) <= EPS {
            continue; // closed ring, not two ends
        }
        let mut chosen: Option<(f64, [f64; 2])> = None;
        for run in path {
            yield_unit().await;
            let mid = run.edge.sample(0.5);
            if ctx.island.signed_point_margin_nm(mid).ok().flatten().is_none_or(|m| -m + EPS < width * 0.5)
                || is_duplicate_neck(None, mid, &[], recovered).await
                || is_duplicate_neck(None, mid, &[], ctx.reported_regions).await
            {
                continue 'seed;
            }
            for &marker in coalesced.iter() {
                yield_unit().await;
                if edge_pair_closest(run.edge, GeomEdge::Line(marker, marker)).0 <= CONTACT_TOL_NM {
                    continue 'seed;
                }
            }
            for boundary in shoulders.boundaries {
                for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
                    yield_unit().await;
                    for wall in GeomEdge::from_boundary_loop(edges) {
                        yield_unit().await;
                        if edge_pair_closest(run.edge, wall).0 + EPS < width * 0.5 {
                            continue 'seed;
                        }
                    }
                }
            }
            if run.physical {
                let len = run.edge.length();
                let better = match chosen {
                    None => true,
                    Some((best_len, best_mid)) => {
                        len > best_len + EPS
                            || ((len - best_len).abs() <= EPS
                                && (f64_order_key(mid[0]), f64_order_key(mid[1])) < (f64_order_key(best_mid[0]), f64_order_key(best_mid[1])))
                    }
                };
                if better {
                    chosen = Some((len, mid));
                }
            }
        }
        let Some((_, mid)) = chosen else { continue };
        for (end, dir) in ends {
            // A marker on an adjoining step may not be on the traced centerline. Compare
            // from the ends, since a chord from the turn can cut straight across air.
            for &marker in coalesced.iter() {
                yield_unit().await;
                if same_sublimit_constriction(ctx, shoulders.boundaries, &mut shoulders.eroded_core, end, marker).await {
                    continue 'seed;
                }
            }
            if shoulders.require_shoulder(ctx, end, dir, [-dir[1], dir[0]], width).await.is_none() {
                continue 'seed;
            }
        }
        coalesced.push(mid);
        let items = items_at(mid, ctx.members).await;
        publish(found, width_finding(Kind::ConnectionWidth, ctx.layer, width, ctx.limit, point_round(mid), items)).await;
    }
}

/// A tangent bend need not have a sightline to either land. Open once per distinct
/// bend radius threshold, just above the measured half-width. The lost component
/// must contain the bend and have two contacts with surviving wider copper. Keep
/// that whole component for deduplication, including its straight approach runs.
async fn recover_bent_necks(
    ctx: &StraightNeckContext<'_>,
    mut bends: BTreeMap<i64, Vec<[f64; 2]>>,
    found: &mut CopperPass<'_>,
    markers: &mut Vec<[f64; 2]>,
) -> Vec<Regions> {
    let mut recovered = Vec::new();
    while let Some((radius, mids)) = bends.pop_first() {
        yield_unit().await;
        let Some(mut result) = open_and_diff(ctx.island, radius, 0, ElbowFilter::All(ctx.elbows)).await else { continue };
        for d in result.diff {
            yield_unit().await;
            let candidate = d.component;
            let mut contains_bend = false;
            for &mid in &mids {
                yield_unit().await;
                if candidate.signed_point_margin_nm(mid).ok().flatten().is_some_and(|m| m <= 0.0) {
                    contains_bend = true;
                    break;
                }
            }
            if !contains_bend {
                continue;
            }
            // No detached-terminal exception here: a one-contact bend can be a free stub.
            let Some((width, at)) = measure_neck(ctx.island, &result.opened, &result.opened_islands, &candidate, &[], ctx.limit).await else {
                continue;
            };
            let pt = [at.x_nm as f64, at.y_nm as f64];
            if !is_duplicate_neck(Some(&candidate), pt, markers, ctx.reported_regions).await {
                markers.push(pt);
                let items = attribute_items(&candidate, ctx.members).await;
                publish(found, width_finding(Kind::ConnectionWidth, ctx.layer, width, ctx.limit, at, items)).await;
            }
            recovered.push(candidate);
        }
        while result.opened_islands.pop().is_some() {
            yield_unit().await;
        }
    }
    recovered
}

async fn arc_arc_throat(
    ctx: &StraightNeckContext<'_>,
    shoulders: &mut ShoulderSearch<'_>,
    a: ArcEdge,
    b: ArcEdge,
    markers: &[[f64; 2]],
    bends: &mut BendSearch,
) -> Option<DirectThroat> {
    // Two convex arcs facing across copper can only form a local maximum, never a neck.
    if a.sweep > 0.0 && b.sweep > 0.0 {
        return None;
    }
    let delta = sub(b.center, a.center);
    let center_dist = hypot(delta);
    let mut best: Option<(f64, [f64; 2], [f64; 2])> = None;
    if center_dist <= 1e-6 {
        if let Some((lo, hi)) = concentric_arc_overlap(a.start_angle, a.sweep, b.start_angle, b.sweep) {
            let mid_angle = (lo + hi) * 0.5;
            let dir = [mid_angle.cos(), mid_angle.sin()];
            let p1 = [a.center[0] + dir[0] * a.radius, a.center[1] + dir[1] * a.radius];
            let p2 = [b.center[0] + dir[0] * b.radius, b.center[1] + dir[1] * b.radius];
            let width = dist(p1, p2);
            if width > WIDTH_TOL_NM {
                let axis = sub(p2, p1).map(|v| v / width);
                let n1 = [-dir[0] * a.sweep.signum(), -dir[1] * a.sweep.signum()];
                let n2 = [-dir[0] * b.sweep.signum(), -dir[1] * b.sweep.signum()];
                if dot(n1, axis) > 1.0 - 1e-6 && dot(n2, axis) < -1.0 + 1e-6 {
                    let mid = [(p1[0] + p2[0]) * 0.5, (p1[1] + p2[1]) * 0.5];
                    if width + WIDTH_TOL_NM < ctx.limit as f64 {
                        yield_unit().await;
                        if -ctx.island.signed_point_margin_nm(mid).ok()?? + WIDTH_TOL_NM >= width * 0.5 {
                            let probe = opening_radius(width.round() as i64);
                            if probe < opening_radius(ctx.limit) {
                                bends.openings.entry(probe).or_default().push(mid);
                            }
                            if hi - lo > 1e-9 {
                                let radius = (a.radius + b.radius) * 0.5;
                                let center = a.center;
                                let point = |t: f64| [center[0] + radius * t.cos(), center[1] + radius * t.sin()];
                                let run = GeomEdge::Arc { center, radius, start_angle: lo, sweep: hi - lo, start: point(lo), end: point(hi) };
                                bends.runs.push(Some(BendRun { width, edge: run, physical: true }));
                            }
                        }
                    }
                    best = Some((width, p1, p2));
                }
            }
        }
    } else {
        let u = [delta[0] / center_dist, delta[1] / center_dist];
        for s1 in [-1.0_f64, 1.0] {
            let dir1 = [u[0] * s1, u[1] * s1];
            if !arc_accepts(dir1, a.start_angle, a.sweep) {
                continue;
            }
            let p1 = [a.center[0] + dir1[0] * a.radius, a.center[1] + dir1[1] * a.radius];
            let n1 = [-dir1[0] * a.sweep.signum(), -dir1[1] * a.sweep.signum()];
            for s2 in [-1.0_f64, 1.0] {
                let dir2 = [u[0] * s2, u[1] * s2];
                if !arc_accepts(dir2, b.start_angle, b.sweep) {
                    continue;
                }
                let p2 = [b.center[0] + dir2[0] * b.radius, b.center[1] + dir2[1] * b.radius];
                let width = dist(p1, p2);
                if width <= WIDTH_TOL_NM || width + WIDTH_TOL_NM >= ctx.limit as f64 {
                    continue;
                }
                let axis = sub(p2, p1).map(|v| v / width);
                let n2 = [-dir2[0] * b.sweep.signum(), -dir2[1] * b.sweep.signum()];
                if dot(n1, axis) <= 1.0 - 1e-6 || dot(n2, axis) >= -1.0 + 1e-6 {
                    continue;
                }
                // For one convex and one concave arc, only the closest side (r_convex >= r_concave + width)
                // is a local minimum of distance.
                let local_min = match (a.sweep < 0.0, b.sweep < 0.0) {
                    (true, true) => true,
                    (true, false) => b.radius + 1e-6 >= a.radius + width,
                    (false, true) => a.radius + 1e-6 >= b.radius + width,
                    (false, false) => false,
                };
                if local_min && best.is_none_or(|(bw, _, _)| width < bw) {
                    best = Some((width, p1, p2));
                }
            }
        }
    }
    let (_, p1, p2) = best?;
    validate_curved_throat(ctx, shoulders, p1, p2, markers).await
}

async fn arc_line_throat(
    ctx: &StraightNeckContext<'_>,
    shoulders: &mut ShoulderSearch<'_>,
    arc: ArcEdge,
    (a, b): ([f64; 2], [f64; 2]),
    markers: &[[f64; 2]],
) -> Option<DirectThroat> {
    // Only a concave arc facing a straight wall forms a local minimum across copper.
    if arc.sweep >= 0.0 {
        return None;
    }
    let ab = sub(b, a);
    let len = hypot(ab);
    if len <= 1e-9 {
        return None;
    }
    let u = [ab[0] / len, ab[1] / len];
    let along = dot(sub(arc.center, a), u);
    if along <= 1e-6 || along >= len - 1e-6 {
        return None;
    }
    let q = [a[0] + u[0] * along, a[1] + u[1] * along];
    let radial = sub(q, arc.center);
    let r_len = hypot(radial);
    if r_len <= arc.radius + WIDTH_TOL_NM {
        return None;
    }
    let dir = [radial[0] / r_len, radial[1] / r_len];
    if !arc_accepts(dir, arc.start_angle, arc.sweep) {
        return None;
    }
    let p_arc = [arc.center[0] + dir[0] * arc.radius, arc.center[1] + dir[1] * arc.radius];
    let width = r_len - arc.radius;
    if width <= WIDTH_TOL_NM || width + WIDTH_TOL_NM >= ctx.limit as f64 {
        return None;
    }
    // Line has copper on its left (`[-u[1], u[0]]`), so `q -> p_arc` must point along `[-u[1], u[0]]`.
    let n_line = [-u[1], u[0]];
    let axis = sub(p_arc, q).map(|v| v / width);
    if dot(n_line, axis) <= 1.0 - 1e-6 {
        return None;
    }
    validate_curved_throat(ctx, shoulders, q, p_arc, markers).await
}

async fn corner_arc_throat(
    ctx: &StraightNeckContext<'_>,
    shoulders: &mut ShoulderSearch<'_>,
    corner: &Corner,
    arc: ArcEdge,
    markers: &[[f64; 2]],
) -> Option<DirectThroat> {
    let radial = sub(corner.at, arc.center);
    let r_len = hypot(radial);
    if r_len <= 1e-9 {
        return None;
    }
    // Copper lies inside a convex wall and outside a concave one. A positive signed
    // width puts the corner on the copper side of the radial projection.
    let width = (arc.radius - r_len) * arc.sweep.signum();
    if width <= WIDTH_TOL_NM || width + WIDTH_TOL_NM >= ctx.limit as f64 {
        return None;
    }
    let dir = [radial[0] / r_len, radial[1] / r_len];
    if !arc_accepts(dir, arc.start_angle, arc.sweep) {
        return None;
    }
    if arc.sweep > 0.0 {
        // Project outward. A straight tangent would approach the convex wall, not recede.
        if !corner.recedes_from(dir) {
            return None;
        }
    } else {
        // Project inward. A tangent branch widens away from a concave wall, too.
        let toward = [-dir[0], -dir[1]];
        let in_len = hypot(corner.incoming);
        let out_len = hypot(corner.outgoing);
        const EPS: f64 = 1e-9;
        if in_len <= EPS || out_len <= EPS || dot(corner.incoming, toward) < -EPS * in_len || dot(corner.outgoing, toward) > EPS * out_len {
            return None;
        }
    }
    let p_arc = [arc.center[0] + dir[0] * arc.radius, arc.center[1] + dir[1] * arc.radius];
    validate_curved_throat(ctx, shoulders, corner.at, p_arc, markers).await
}

async fn corner_edge_throat(
    ctx: &StraightNeckContext<'_>,
    shoulders: &mut ShoulderSearch<'_>,
    corner: &Corner,
    (a, b): ([f64; 2], [f64; 2]),
    markers: &[[f64; 2]],
) -> Option<DirectThroat> {
    let limit = ctx.limit as f64;
    let ab = sub(b, a);
    let len = hypot(ab);
    if len <= 1e-9 {
        return None;
    }
    let u = [ab[0] / len, ab[1] / len];
    let rel = sub(corner.at, a);
    let along = dot(rel, u);
    if along <= 1e-6 || along >= len - 1e-6 {
        return None;
    }
    let width = cross(u, rel);
    if width <= WIDTH_TOL_NM || width + WIDTH_TOL_NM >= limit {
        return None;
    }
    // `u` runs with copper on its left, so the chord from `corner` to its perpendicular foot on
    // `(a, b)` points along `[u[1], -u[0]]`.
    if !corner.recedes_from([u[1], -u[0]]) {
        return None;
    }
    let mid = [a[0] + u[0] * along - u[1] * (width * 0.5), a[1] + u[1] * along + u[0] * (width * 0.5)];
    if is_duplicate_neck(None, mid, markers, ctx.reported_regions).await {
        return None;
    }
    yield_unit().await;
    if -ctx.island.signed_point_margin_nm(mid).ok()?? + WIDTH_TOL_NM < width * 0.5 {
        return None;
    }
    let axis = [-u[1], u[0]];
    for dir in [[-u[0], -u[1]], u] {
        shoulders.require_shoulder(ctx, mid, dir, axis, width).await?;
    }
    Some(DirectThroat { width, mid, run: None })
}

async fn straight_throat(
    ctx: &StraightNeckContext<'_>,
    shoulders: &mut ShoulderSearch<'_>,
    (a, b): ([f64; 2], [f64; 2]),
    (c, d): ([f64; 2], [f64; 2]),
    markers: &[[f64; 2]],
    bends: &mut BendSearch,
) -> Option<DirectThroat> {
    let limit = ctx.limit as f64;
    let ab = sub(b, a);
    let cd = sub(d, c);
    let len = hypot(ab);
    let cd_len = hypot(cd);
    let sin_theta = if len > 1e-9 && cd_len > 1e-9 { cross(ab, cd).abs() / (len * cd_len) } else { f64::INFINITY };
    if len <= 1e-9 || cd_len <= 1e-9 || dot(ab, cd) >= 0.0 || sin_theta > 1e-6 {
        return None;
    }
    let u = [ab[0] / len, ab[1] / len];
    let lo = dot(sub(d, a), u).max(0.0);
    let hi = dot(sub(c, a), u).min(len);
    let gap = cross(u, sub(c, a));
    if hi <= lo || (hi - lo) * sin_theta > 0.05 || gap <= WIDTH_TOL_NM || gap + WIDTH_TOL_NM >= limit {
        return None;
    }
    let width = gap;
    let point = |along: f64, across: f64| [a[0] + u[0] * along - u[1] * across, a[1] + u[1] * along + u[0] * across];
    let mid = point((lo + hi) / 2.0, gap / 2.0);
    let throat = DirectThroat { width, mid, run: Some((a, u, lo, hi)) };
    yield_unit().await;
    if -ctx.island.signed_point_margin_nm(mid).ok()?? + 1e-6 < width / 2.0 {
        return None;
    }
    if hi - lo > 1e-4 {
        bends.runs.push(Some(BendRun { width, edge: GeomEdge::Line(point(lo, gap / 2.0), point(hi, gap / 2.0)), physical: true }));
    }
    for &marker in markers {
        yield_unit().await;
        if throat.contains_marker(marker) {
            return None;
        }
    }
    for region in ctx.reported_regions {
        yield_unit().await;
        if region.signed_point_margin_nm(mid).ok().flatten().is_some_and(|m| m <= CONTACT_TOL_NM) {
            return None;
        }
    }
    let axis = [-u[1], u[0]];
    let ends = [(point(lo, gap / 2.0), [-u[0], -u[1]]), (point(hi, gap / 2.0), u)];
    for (end, dir) in ends {
        shoulders.require_shoulder(ctx, end, dir, axis, width).await?;
    }
    Some(throat)
}

#[derive(Clone, Copy)]
struct SublimitInterval {
    lo: f64,
    hi: f64,
}

impl SublimitInterval {
    fn key(self) -> (u64, u64) {
        (f64_order_key(self.lo), f64_order_key(self.hi))
    }
}

impl PartialEq for SublimitInterval {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for SublimitInterval {}

impl PartialOrd for SublimitInterval {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for SublimitInterval {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        // Reverse ordering so `BinaryHeap::pop` yields the smallest `lo` first.
        other.key().cmp(&self.key())
    }
}

/// Keep a small margin on the inward offset so even a disk that fits exactly has a
/// positive-area search region. Fall back to the wider margin or the original island
/// if the kernel refuses the offset. Test witnesses against the original copper.
async fn legal_disk_center_core(island: &Regions, legal_radius: f64) -> Option<(Regions, i64)> {
    let mut best: Option<(Regions, i64)> = None;
    let mut prev_r = 0_i64;
    for margin in [50.0_f64, CORE_EROSION_MARGIN_NM] {
        let r = (legal_radius - margin).floor() as i64;
        if r < 1 || r <= prev_r {
            continue;
        }
        prev_r = r;
        yield_unit().await;
        match island.offset_line_arc(-r) {
            Ok(eroded) if eroded.is_empty() => return None,
            Ok(eroded) => best = Some((eroded, r)),
            Err(_) => {}
        }
    }
    Some(best.unwrap_or_else(|| (island.clone(), 0)))
}

/// The throat probes and the marker coalescer use the same island and rule radius.
async fn cached_center_core<'a>(island: &Regions, radius: f64, cache: &'a mut Option<Option<(Regions, i64)>>) -> Option<&'a (Regions, i64)> {
    match cache {
        Some(slot) => slot.as_ref(),
        None => cache.insert(legal_disk_center_core(island, radius).await).as_ref(),
    }
}

/// Positions along a unit axis where a disk is tangent to an edge's supporting line or
/// circle, or to its start vertex (the next edge covers the end). The caller checks the
/// range and actual clearance, so roots beyond a finite edge or arc are harmless.
fn disk_tangencies(edge: GeomEdge, origin: [f64; 2], axis: [f64; 2], radius: f64) -> impl Iterator<Item = f64> {
    let circle = |center, r: f64| {
        let delta = sub(center, origin);
        let h = cross(axis, delta).abs();
        if h > r + 1e-6 {
            return None;
        }
        let half = ((r - h) * (r + h)).max(0.0).sqrt();
        Some([dot(axis, delta) - half, dot(axis, delta) + half])
    };
    let vertex = circle(edge.start(), radius);
    let offsets = match edge {
        GeomEdge::Line(a, b) => {
            let v = sub(b, a);
            let slope = cross(v, axis);
            let tangent = (slope != 0.0).then(|| {
                let offset = cross(v, sub(a, origin));
                let distance = radius * hypot(v);
                [(offset - distance) / slope, (offset + distance) / slope]
            });
            [vertex, tangent, None]
        }
        GeomEdge::Arc { center, radius: r, .. } => [vertex, circle(center, r + radius), circle(center, (r - radius).abs())],
    };
    offsets.into_iter().flatten().flatten()
}

/// Test whether any legal disk of radius `required` fits with its center on the open segment
/// `origin + s * domain.u` (`s in (0, domain.len)`). If the midpoint does not fit, any feasible
/// interval (even a single point) must start or end at a tangency to a boundary vertex, line,
/// or arc.
async fn legal_disk_on_open_segment(island: &Regions, boundaries: &[Boundary], origin: [f64; 2], domain: StripDomain, required: f64) -> Option<bool> {
    let (u, len, legal_radius) = (domain.u, domain.len, domain.half_width);
    let fits = |s: f64| -> Option<bool> {
        if !(s > 1e-6 && s < len - 1e-6) {
            return Some(false);
        }
        let pt = [origin[0] + u[0] * s, origin[1] + u[1] * s];
        Some(-island.signed_point_margin_nm(pt).ok().flatten()? >= required)
    };
    yield_unit().await;
    if fits(len * 0.5)? {
        return Some(true);
    }
    for boundary in boundaries {
        yield_unit().await;
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            yield_unit().await;
            for edge in GeomEdge::from_boundary_loop(edges) {
                yield_unit().await;
                for s in disk_tangencies(edge, origin, u, legal_radius) {
                    yield_unit().await;
                    if fits(s)? {
                        return Some(true);
                    }
                }
            }
        }
    }
    Some(false)
}

/// Whether `island` contains any legal disk of radius `domain.half_width` whose center `c`
/// projects strictly inside `p..q` (`0 < s < domain.len`) and covers that projection
/// (`|t| <= domain.half_width`), separating the two neck markers.
///
/// Intersects the inward-eroded legal-center core with the transverse strip
/// `{p + s*u + t*n : s in [0, len], |t| <= half_width}`. Check interior and medial-axis
/// candidates on the clipped core, then tangencies along the strip borders `t = ±half_width`.
/// Refuse to merge if strip construction, intersection or a witness clearance query fails.
async fn has_intervening_legal_disk(
    island: &Regions,
    boundaries: &[Boundary],
    eroded_core: &mut Option<Option<(Regions, i64)>>,
    domain: StripDomain,
) -> bool {
    let legal_radius = domain.half_width;
    let Some((core, r_core)) = cached_center_core(island, legal_radius, eroded_core).await else {
        return false;
    };
    let (p, u, len) = (domain.p, domain.u, domain.len);
    let n = [-u[1], u[0]];
    let corners = [
        [p[0] - n[0] * legal_radius, p[1] - n[1] * legal_radius],
        [p[0] + u[0] * len - n[0] * legal_radius, p[1] + u[1] * len - n[1] * legal_radius],
        [p[0] + u[0] * len + n[0] * legal_radius, p[1] + u[1] * len + n[1] * legal_radius],
        [p[0] + n[0] * legal_radius, p[1] + n[1] * legal_radius],
    ];
    let strip_edges = corners.map(|start_nm| Edge::Line { start_nm });
    yield_unit().await;
    let Ok(strip) = Regions::line_arc_loop(&strip_edges) else {
        return true;
    };
    yield_unit().await;
    let Ok(inter) = core.boolean(&strip, Operation::Intersection) else {
        return true;
    };
    if inter.is_empty() {
        return false;
    }
    let required = legal_radius - 1e-6;
    let delta = (required - *r_core as f64).max(0.0);
    let max_core_r = match inter.bounds_nm() {
        Some(b) => (b[2] - b[0]).hypot(b[3] - b[1]) * 0.5,
        None => return true,
    };
    match medial_axis_witness_in_domain(island, &inter, required, delta, max_core_r, WitnessDomain::Strip(domain)).await {
        Some(true) => return true,
        Some(false) => {}
        None => return true,
    }
    for origin in [corners[0], corners[3]] {
        match legal_disk_on_open_segment(island, boundaries, origin, domain, required).await {
            Some(true) => return true,
            Some(false) => {}
            None => return true,
        }
    }
    false
}

/// Whether `p` and `q` lie in the same contiguous sub-limit constriction: the straight segment
/// `p..q` stays continuously inside `ctx.island` copper, every point on `p..q` lies within
/// `limit / 2 - SUBLIMIT_CLEARANCE_MARGIN_NM` of some boundary edge (proving clearance `< limit / 2`
/// along the segment), and no legal rule-radius disk (`clearance >= limit / 2`) in `ctx.island`
/// has a center whose orthogonal projection lies strictly inside `p..q` and covers that
/// projection (`|t| <= limit / 2`).
async fn same_sublimit_constriction(
    ctx: &StraightNeckContext<'_>,
    boundaries: &[Boundary],
    eroded_core: &mut Option<Option<(Regions, i64)>>,
    p: [f64; 2],
    q: [f64; 2],
) -> bool {
    let legal_radius = ctx.limit as f64 * 0.5;
    let sublimit_radius = legal_radius - SUBLIMIT_CLEARANCE_MARGIN_NM;
    if sublimit_radius <= 0.0 {
        return false;
    }
    let d = sub(q, p);
    let len = hypot(d);
    if len <= CONTACT_TOL_NM {
        return true;
    }
    if !segment_inside_island(ctx.island, boundaries, p, q).await {
        return false;
    }
    let u = [d[0] / len, d[1] / len];
    let mut intervals: BinaryHeap<SublimitInterval> = BinaryHeap::new();
    for boundary in boundaries {
        yield_unit().await;
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            yield_unit().await;
            for edge in GeomEdge::from_boundary_loop(edges) {
                yield_unit().await;
                push_edge_sublimit_intervals(p, u, len, edge, sublimit_radius, &mut intervals);
            }
        }
    }
    let mut covered = 0.0_f64;
    let mut ok = false;
    while let Some(iv) = intervals.pop() {
        yield_unit().await;
        if iv.lo > covered + 1e-6 {
            break;
        }
        covered = covered.max(iv.hi);
        if covered + 1e-6 >= len {
            ok = true;
            break;
        }
    }
    while intervals.pop().is_some() {
        yield_unit().await;
    }
    // A gap in the coverage already separates the markers. Reserve the strip boolean
    // and medial search for pairs the centerline test alone would merge.
    let domain = StripDomain { p, u, len, half_width: legal_radius };
    ok && !has_intervening_legal_disk(ctx.island, boundaries, eroded_core, domain).await
}

fn ray_disk_interval(p: [f64; 2], u: [f64; 2], len: f64, center: [f64; 2], r: f64) -> Option<(f64, f64)> {
    if r < 0.0 {
        return None;
    }
    let pc = sub(center, p);
    let proj = dot(pc, u);
    let perp = cross(u, pc).abs();
    if perp > r {
        return None;
    }
    let half = ((r - perp) * (r + perp)).max(0.0).sqrt();
    let lo = (proj - half).max(0.0);
    let hi = (proj + half).min(len);
    (lo <= hi).then_some((lo, hi))
}

fn clip_linear_interval(s_lo: f64, s_hi: f64, a: f64, b: f64, lo_val: f64, hi_val: f64) -> Option<(f64, f64)> {
    if b.abs() <= 1e-18 {
        return (a >= lo_val && a <= hi_val && s_lo <= s_hi).then_some((s_lo, s_hi));
    }
    let (t0, t1) = if b > 0.0 { ((lo_val - a) / b, (hi_val - a) / b) } else { ((hi_val - a) / b, (lo_val - a) / b) };
    let lo = s_lo.max(t0);
    let hi = s_hi.min(t1);
    (lo <= hi).then_some((lo, hi))
}

/// Push all sub-intervals of `s in [0, len]` where `dist(p + s * u, edge) <= r`.
/// Bounded by at most 1 interval per line segment and 10 per circular arc.
fn push_edge_sublimit_intervals(p: [f64; 2], u: [f64; 2], len: f64, edge: GeomEdge, r: f64, out: &mut BinaryHeap<SublimitInterval>) {
    match edge {
        GeomEdge::Line(a, b) => {
            let mut merged: Option<(f64, f64)> = ray_disk_interval(p, u, len, a, r);
            let ab = sub(b, a);
            let ab_len = hypot(ab);
            if ab_len > 1e-9 {
                let e = [ab[0] / ab_len, ab[1] / ab_len];
                let pa = sub(p, a);
                let rect = clip_linear_interval(0.0, len, dot(pa, e), dot(u, e), 0.0, ab_len)
                    .and_then(|(lo, hi)| clip_linear_interval(lo, hi, cross(e, pa), cross(e, u), -r, r));
                for iv in [ray_disk_interval(p, u, len, b, r), rect].into_iter().flatten() {
                    merged = Some(match merged {
                        Some((lo, hi)) => (lo.min(iv.0), hi.max(iv.1)),
                        None => iv,
                    });
                }
            }
            if let Some((lo, hi)) = merged {
                out.push(SublimitInterval { lo, hi });
            }
        }
        GeomEdge::Arc { center, radius: ra, start_angle, sweep, start, end } => {
            for ep in [start, end] {
                if let Some((lo, hi)) = ray_disk_interval(p, u, len, ep, r) {
                    out.push(SublimitInterval { lo, hi });
                }
            }
            let Some((o_lo, o_hi)) = ray_disk_interval(p, u, len, center, ra + r) else {
                return;
            };
            let annulus = if ra > r
                && let Some((i_lo, i_hi)) = ray_disk_interval(p, u, len, center, ra - r)
            {
                [(o_lo < i_lo).then_some((o_lo, i_lo)), (i_hi < o_hi).then_some((i_hi, o_hi))]
            } else {
                [Some((o_lo, o_hi)), None]
            };
            let pc = sub(center, p);
            let s_center = dot(pc, u);
            for (a_lo, a_hi) in annulus.into_iter().flatten() {
                let mut splits = [0.0_f64; 5];
                let mut count = 2_usize;
                splits[0] = a_lo;
                splits[1] = a_hi;
                if s_center > a_lo + 1e-9 && s_center < a_hi - 1e-9 {
                    splits[count] = s_center;
                    count += 1;
                }
                for ang in [start_angle, start_angle + sweep] {
                    let dir = [ang.cos(), ang.sin()];
                    let denom = cross(u, dir);
                    if denom.abs() > 1e-12 {
                        let s = cross(pc, dir) / denom;
                        let t = cross(pc, u) / denom;
                        if t >= -1e-6 && s > a_lo + 1e-9 && s < a_hi - 1e-9 {
                            splits[count] = s;
                            count += 1;
                        }
                    }
                }
                splits[..count].sort_unstable_by(f64::total_cmp);
                for pair in splits[..count].windows(2) {
                    let sm = 0.5 * (pair[0] + pair[1]);
                    let radial = sub([p[0] + u[0] * sm, p[1] + u[1] * sm], center);
                    if hypot(radial) <= 1e-9 || arc_accepts(radial, start_angle, sweep) {
                        out.push(SublimitInterval { lo: pair[0], hi: pair[1] });
                    }
                }
            }
        }
    }
}

/// Lazy, island-local inputs shared by direct throat checks.
struct ShoulderSearch<'a> {
    island: &'a Regions,
    boundaries: &'a [Boundary],
    lines: &'a [([f64; 2], [f64; 2])],
    centers: Option<Vec<[f64; 2]>>,
    eroded_core: Option<Option<(Regions, i64)>>,
}

impl ShoulderSearch<'_> {
    /// A stricter rule can erase the shoulders as well as the bridge. Look for widening in
    /// the finished island, independent of whether a pad, track or pour formed the shoulder.
    async fn require_shoulder(&mut self, ctx: &StraightNeckContext<'_>, end: [f64; 2], dir: [f64; 2], axis: [f64; 2], width: f64) -> Option<()> {
        // A round cap opposite a single inside corner joins two runs of the
        // same width. Trace through it instead of ending the bridge here.
        for elbow in ctx.elbows {
            yield_unit().await;
            if (width - 2.0 * elbow.radius).abs() <= 1e-4 {
                for side in [false, true] {
                    let (joint, outward) = run_end(elbow.turn, side);
                    if dist(end, joint) <= 1e-4 && dot(dir, outward) < -1.0 + 1e-9 {
                        return None;
                    }
                }
            }
        }
        let radius = ctx.limit as f64 * 0.5;
        let probe = ShoulderProbe { end, dir, axis, radius, travel: radius - width * 0.5 };
        if self.connected_shoulder_fits(&probe).await.is_some() {
            return Some(());
        }
        // Require a strict increase even after the disk tests' 1e-6 nm clearance slack.
        // The smaller probe must not reuse (or replace) the rule-radius erosion used for
        // coalescing. A forward, visible center is still required on each side.
        let travel = WIDTH_TOL_NM * 0.5 + 2e-6;
        let wider = ShoulderProbe { radius: width * 0.5 + travel, travel, ..probe };
        if sample_connected_shoulder(self.island, self.boundaries, &[], &wider).await.is_some() {
            return Some(());
        }
        let (core, erosion) = legal_disk_center_core(self.island, wider.radius).await?;
        wider.search_core(self.island, self.boundaries, &core, erosion).await
    }

    /// Search for a connected rule-radius disk, sharing the cached erosion across probes.
    async fn connected_shoulder_fits(&mut self, probe: &ShoulderProbe) -> Option<()> {
        let centers = match &self.centers {
            Some(centers) => centers,
            None => self.centers.insert(collect_shoulder_centers(self.island, self.boundaries, self.lines, 2.0 * probe.radius).await),
        };
        if sample_connected_shoulder(self.island, self.boundaries, centers, probe).await.is_some() {
            return Some(());
        }

        let (core, erosion) = cached_center_core(self.island, probe.radius, &mut self.eroded_core).await?;
        probe.search_core(self.island, self.boundaries, core, *erosion).await
    }
}

impl ShoulderProbe {
    /// A sightline through a narrower step does not make the land beyond it a
    /// shoulder of this run. Where a wall comes within half the throat width of
    /// the sightline, check the whole transverse section: an off-axis sightline
    /// can graze one wall without the copper itself narrowing.
    async fn connected(&self, island: &Regions, boundaries: &[Boundary], p: [f64; 2], q: [f64; 2]) -> bool {
        if !segment_inside_island(island, boundaries, p, q).await {
            return false;
        }
        let width = 2.0 * (self.radius - self.travel);
        let reverse = self.axis.map(|v| -v);
        for boundary in boundaries {
            yield_unit().await;
            for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
                yield_unit().await;
                for edge in GeomEdge::from_boundary_loop(edges) {
                    yield_unit().await;
                    let (gap, at, _) = edge_pair_closest(GeomEdge::Line(p, q), edge);
                    if 2.0 * gap + WIDTH_TOL_NM >= width {
                        continue;
                    }
                    if let Some(left) = ray_first_hit(boundaries, at, self.axis).await
                        && let Some(right) = ray_first_hit(boundaries, at, reverse).await
                        && left + right + WIDTH_TOL_NM < width
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// A tapered terminal lobe can fit a disk between the probe planes, with neither
    /// parallel sides nor an arc center. Search each outgoing core component separately:
    /// sites in different components need not form pairs or triples.
    async fn search_core(&self, island: &Regions, boundaries: &[Boundary], core: &Regions, erosion: i64) -> Option<()> {
        let required = self.radius - 1e-6;
        let delta = (required - erosion as f64).max(0.0);
        let domain = WitnessDomain::Shoulder { probe: self, boundaries };
        yield_unit().await;
        for part in core.islands() {
            yield_unit().await;
            let Some([x0, y0, x1, y1]) = part.bounds_nm() else { continue };
            let far = [if self.dir[0] > 0.0 { x1 } else { x0 }, if self.dir[1] > 0.0 { y1 } else { y0 }];
            if !domain.contains(far) {
                continue;
            }
            let max_core_r = (x1 - x0).min(y1 - y0) * 0.5;
            if medial_axis_witness_in_domain(island, &part, required, delta, max_core_r, domain).await == Some(true) {
                return Some(());
            }
        }
        None
    }
}

/// Fast witnesses from transverse planes, the outgoing ray and known shoulder centers.
async fn sample_connected_shoulder(
    island: &Regions,
    boundaries: &[Boundary],
    shoulder_centers: &[[f64; 2]],
    probe: &ShoulderProbe,
) -> Option<[f64; 2]> {
    let plane_origin = [probe.end[0] + probe.dir[0] * probe.radius, probe.end[1] + probe.dir[1] * probe.radius];
    if let Some(p) = shoulder_fits_on_plane(island, boundaries, probe, plane_origin, probe.travel).await {
        return Some(p);
    }
    let s_hit = ray_first_hit(boundaries, probe.end, probe.dir).await;
    for &center in shoulder_centers {
        yield_unit().await;
        let s = dot(sub(center, probe.end), probe.dir);
        if s <= 1e-6 {
            continue;
        }
        if probe.connected(island, boundaries, probe.end, center).await {
            return Some(center);
        }
        if s_hit.is_none_or(|h| s < h - 1e-6) {
            let wp = [probe.end[0] + probe.dir[0] * s, probe.end[1] + probe.dir[1] * s];
            if probe.connected(island, boundaries, probe.end, wp).await && probe.connected(island, boundaries, wp, center).await {
                return Some(center);
            }
        }
        if let Some(h) = s_hit
            && h > 1e-6
        {
            let wp = [probe.end[0] + probe.dir[0] * (h * 0.5), probe.end[1] + probe.dir[1] * (h * 0.5)];
            if probe.connected(island, boundaries, probe.end, wp).await && probe.connected(island, boundaries, wp, center).await {
                return Some(center);
            }
        }
    }
    if let Some(s_hit) = s_hit
        && s_hit > probe.radius + 1e-6
    {
        for s in [s_hit * 0.5, s_hit - probe.radius] {
            let p = [probe.end[0] + probe.dir[0] * s, probe.end[1] + probe.dir[1] * s];
            yield_unit().await;
            if island.signed_point_margin_nm(p).ok().flatten().is_some_and(|m| -m + 1e-6 >= probe.radius)
                && probe.connected(island, boundaries, probe.end, p).await
            {
                return Some(p);
            }
        }
        let far_origin = [probe.end[0] + probe.dir[0] * (s_hit - probe.radius), probe.end[1] + probe.dir[1] * (s_hit - probe.radius)];
        if let Some(p) = shoulder_fits_on_plane(island, boundaries, probe, far_origin, probe.travel).await {
            return Some(p);
        }
    }
    None
}

/// Slide the disk transversely on one plane while its projection still covers the throat. If
/// neither extreme fits, a feasible interval (even a single point) must end at a tangency to a
/// line, arc or vertex. Every accepted disk must also connect continuously through copper to `probe.end`.
async fn shoulder_fits_on_plane(island: &Regions, boundaries: &[Boundary], probe: &ShoulderProbe, origin: [f64; 2], travel: f64) -> Option<[f64; 2]> {
    let (end, axis, radius) = (probe.end, probe.axis, probe.radius);
    let candidate = |t: f64| -> Option<[f64; 2]> {
        if t.abs() > travel + 1e-6 {
            return None;
        }
        let p = [origin[0] + axis[0] * t, origin[1] + axis[1] * t];
        island.signed_point_margin_nm(p).ok().flatten().is_some_and(|m| -m + 1e-6 >= radius).then_some(p)
    };
    for t in [0.0, -travel, travel] {
        yield_unit().await;
        if let Some(p) = candidate(t)
            && probe.connected(island, boundaries, end, p).await
        {
            return Some(p);
        }
    }
    for boundary in boundaries {
        yield_unit().await;
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            yield_unit().await;
            for edge in GeomEdge::from_boundary_loop(edges) {
                yield_unit().await;
                for t in disk_tangencies(edge, origin, axis, radius) {
                    yield_unit().await;
                    if let Some(p) = candidate(t)
                        && probe.connected(island, boundaries, end, p).await
                    {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

/// Whether the closed segment `p..q` stays continuously within `island` copper (never crossing
/// exterior air or cutouts). Splits the segment at every boundary intersection and verifies each
/// sub-segment midpoint lies inside or on the island boundary.
async fn segment_inside_island(island: &Regions, boundaries: &[Boundary], p: [f64; 2], q: [f64; 2]) -> bool {
    let d = sub(q, p);
    let seg_len = hypot(d);
    if seg_len <= 1e-6 {
        yield_unit().await;
        return island.signed_point_margin_nm(p).ok().flatten().is_some_and(|m| m <= 1e-3);
    }
    let mut ts = BTreeSet::new();
    let insert = |set: &mut BTreeSet<(u64, u64)>, t: f64| {
        set.insert((f64_order_key(t), t.to_bits()));
    };
    insert(&mut ts, 0.0);
    insert(&mut ts, 1.0);
    let u = [d[0] / seg_len, d[1] / seg_len];
    for boundary in boundaries {
        yield_unit().await;
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            yield_unit().await;
            for edge in GeomEdge::from_boundary_loop(edges) {
                yield_unit().await;
                match edge {
                    GeomEdge::Line(a, b) => {
                        let ab = sub(b, a);
                        let ab_len = hypot(ab);
                        let denom = cross(d, ab);
                        if ab_len > 1e-9 && denom.abs() > 1e-12 * seg_len * ab_len {
                            let ap = sub(a, p);
                            let t = cross(ap, ab) / denom;
                            let s = cross(ap, d) / denom;
                            if t > 1e-9 && t < 1.0 - 1e-9 && (-1e-9..=1.0 + 1e-9).contains(&s) {
                                insert(&mut ts, t);
                            }
                        } else {
                            for ep in [a, b] {
                                let rel = sub(ep, p);
                                if cross(u, rel).abs() <= 1e-3 {
                                    let t = dot(rel, u) / seg_len;
                                    if t > 1e-9 && t < 1.0 - 1e-9 {
                                        insert(&mut ts, t);
                                    }
                                }
                            }
                        }
                    }
                    GeomEdge::Arc { center, radius, start_angle, sweep, .. } => {
                        let pc = sub(p, center);
                        let proj = dot(pc, u);
                        let perp_sq = dot(pc, pc) - proj * proj;
                        let disc = radius * radius - perp_sq;
                        if disc >= -1e-6 {
                            let root = disc.max(0.0).sqrt();
                            for dist_along in [-proj - root, -proj + root] {
                                let t = dist_along / seg_len;
                                if t > 1e-9 && t < 1.0 - 1e-9 {
                                    let hit = [p[0] + d[0] * t, p[1] + d[1] * t];
                                    if arc_accepts(sub(hit, center), start_angle, sweep) {
                                        insert(&mut ts, t);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let Some((_, first_bits)) = ts.pop_first() else { return false };
    let mut prev = f64::from_bits(first_bits);
    while let Some((_, bits)) = ts.pop_first() {
        yield_unit().await;
        let next = f64::from_bits(bits);
        if next - prev > 1e-9 {
            let tm = 0.5 * (prev + next);
            let pt = [p[0] + d[0] * tm, p[1] + d[1] * tm];
            yield_unit().await;
            if !island.signed_point_margin_nm(pt).ok().flatten().is_some_and(|m| m <= 1e-3) {
                while ts.pop_first().is_some() {
                    yield_unit().await;
                }
                return false;
            }
        }
        prev = next;
    }
    true
}

/// Shortest positive distance `s > 0` along unit ray `origin + s * dir` to any boundary edge.
async fn ray_first_hit(boundaries: &[Boundary], origin: [f64; 2], dir: [f64; 2]) -> Option<f64> {
    let mut best = f64::INFINITY;
    for boundary in boundaries {
        yield_unit().await;
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            yield_unit().await;
            for edge in GeomEdge::from_boundary_loop(edges) {
                yield_unit().await;
                match edge {
                    GeomEdge::Line(a, b) => {
                        let ab = sub(b, a);
                        let ab_len = hypot(ab);
                        let denom = cross(dir, ab);
                        if ab_len > 1e-9 && denom.abs() > 1e-12 * ab_len {
                            let ao = sub(a, origin);
                            let s = cross(ao, ab) / denom;
                            let u_seg = cross(ao, dir) / denom;
                            if s > 1e-6 && (-1e-9..=1.0 + 1e-9).contains(&u_seg) {
                                best = best.min(s);
                            }
                        }
                    }
                    GeomEdge::Arc { center, radius, start_angle, sweep, .. } => {
                        let oc = sub(origin, center);
                        let proj = dot(oc, dir);
                        let perp_sq = dot(oc, oc) - proj * proj;
                        let disc = radius * radius - perp_sq;
                        if disc >= -1e-6 {
                            let root = disc.max(0.0).sqrt();
                            for s in [-proj - root, -proj + root] {
                                if s > 1e-6 {
                                    let hit = [origin[0] + dir[0] * s, origin[1] + dir[1] * s];
                                    if arc_accepts(sub(hit, center), start_angle, sweep) {
                                        best = best.min(s);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    best.is_finite().then_some(best)
}

fn f64_order_key(x: f64) -> u64 {
    let bits = x.to_bits();
    if x.is_sign_negative() { !bits } else { bits ^ (1 << 63) }
}

/// Compare canonical keys without a synchronous walk over a shared prefix of item names.
/// Returns `(at_or_before, tied_ignoring_ordinal)`.
async fn compare_key(v: &Violation, index: usize, other: (Kind, i64, i64, &[String], usize)) -> (bool, bool) {
    let here = (v.kind, v.at.x_nm, v.at.y_nm);
    let there = (other.0, other.1, other.2);
    if here != there {
        return (here < there, false);
    }
    for (left, right) in v.items.iter().zip(other.3) {
        yield_unit().await;
        if left != right {
            return (left < right, false);
        }
    }
    if v.items.len() != other.3.len() {
        return (v.items.len() < other.3.len(), false);
    }
    (index <= other.4, true)
}

/// Stream the same JSON bytes as Fingerprint::add, including any trailing fields such as
/// `measure`, after applying board waivers. Reuse the digest for cursor identity.
async fn publish(pass: &mut CopperPass<'_>, mut v: Violation) {
    use sha2::{Digest, Sha256};
    let index = pass.ordinal;
    pass.ordinal += 1;
    let found = &mut *pass.found;
    if pass.replay {
        if let Some(Cursor((kind, x, y, _, order))) = &found.page.after
            && (v.kind, v.at.x_nm, v.at.y_nm, index) == (*kind, *x, *y, *order)
        {
            pass.cursor_items = Some(v.items);
        } else {
            while v.items.pop().is_some() {
                yield_unit().await;
            }
        }
        return;
    }
    let Some(mut v) = found.waivers.take(v) else { return };
    *found.overall_counts.entry(v.kind).or_default() += 1;
    if let Some(filter) = &found.filter {
        let mut keep = (filter.severities.is_empty() || filter.severities.contains(&v.kind.severity()))
            && (filter.kinds.is_empty() || filter.kinds.contains(&v.kind));
        if keep && !filter.nets.is_empty() {
            keep = false;
            for id in &v.items {
                yield_unit().await;
                if found.net_items.contains(id) {
                    keep = true;
                    break;
                }
            }
        }
        if !keep {
            while v.items.pop().is_some() {
                yield_unit().await;
            }
            return;
        }
    }
    const ITEMS_EMPTY: &[u8] = b",\"items\":[]";
    let names = std::mem::take(&mut v.items);
    let mut empty = Vec::new();
    if v.serialize_fields(&mut serde_json::Serializer::new(&mut empty), false).is_err() {
        empty.clear();
    }
    let mut hash = Sha256::new();
    let split = empty.windows(ITEMS_EMPTY.len()).position(|window| window == ITEMS_EMPTY);
    debug_assert!(split.is_some());
    let (prefix, suffix) = match split {
        Some(pos) => empty.split_at(pos + ITEMS_EMPTY.len() - 1),
        None => (empty.as_slice(), &[][..]),
    };
    hash.update(prefix);
    v.items = names;
    for (i, name) in v.items.iter().enumerate() {
        yield_unit().await;
        #[cfg(test)]
        HASHED_NAMES.update(|n| n + 1);
        if i != 0 {
            hash.update(b",");
        }
        hash.update(serde_json::to_vec(name).unwrap_or_default());
    }
    hash.update(suffix);
    let digest = hash.finalize();
    found.fingerprint.add_digest(&digest);
    let mut identity = Fingerprint::default();
    identity.add_digest(&digest);
    found.total += 1;
    *found.counts.entry(v.kind).or_default() += 1;
    if found.resolving() {
        while v.items.pop().is_some() {
            yield_unit().await;
        }
        return;
    }
    // Only an unwaived, filter-matching finding with the same position, ordinal AND content can
    // validate a compact cursor. Never compare its digest as an item name.
    if let Some(Cursor((kind, x, y, tag, order))) = &found.page.after
        && pass.cursor_items.is_some()
        && (v.kind, v.at.x_nm, v.at.y_nm, index) == (*kind, *x, *y, *order)
    {
        found.stale_compact = tag.as_slice() != [identity.to_string()];
    }
    let (at_or_before, tied_with_cursor) = if let Some(Cursor((kind, x, y, _, order))) = &found.page.after {
        let (before, tied) = compare_key(&v, index, (*kind, *x, *y, pass.cursor_items.as_deref().unwrap_or_default(), *order)).await;
        (before, tied && pass.cursor_items.is_some())
    } else {
        (false, false)
    };
    if at_or_before {
        found.before += 1;
        found.before_tied += usize::from(tied_with_cursor);
    } else {
        let (mut lo, mut hi) = (0, found.copper.len());
        while lo < hi {
            yield_unit().await;
            let mid = (lo + hi) / 2;
            let (order, other, _) = &found.copper[mid];
            if compare_key(&v, index, (other.kind, other.at.x_nm, other.at.y_nm, &other.items, *order)).await.0 {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        found.copper.insert(lo, (index, v, identity));
        if lo == 0 {
            found.copper_head_tied = tied_with_cursor;
        }
        if found.copper.len() + found.listed.len() <= found.page.retained() {
            return;
        }
        // No other check produces either copper kind, so kind alone orders the two tails.
        if let (Some((key, _)), Some((_, tail, _))) = (found.listed.last_key_value(), found.copper.last())
            && key.0 > tail.kind
        {
            if let Some((mut key, mut removed)) = found.listed.pop_last() {
                while key.3.pop().is_some() {
                    yield_unit().await;
                }
                while let Some(mut net) = removed.nets.pop() {
                    yield_unit().await;
                    while net.terminals.pop().is_some() {
                        yield_unit().await;
                    }
                }
                v = removed;
            } else {
                return;
            }
        } else if let Some((_, removed, _)) = found.copper.pop() {
            v = removed;
        } else {
            return;
        }
    }
    while v.items.pop().is_some() {
        yield_unit().await;
    }
}

#[cfg(test)]
thread_local! {
    static HASHED_NAMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn publishing_many_items_streams_names_and_preserves_pages() {
    use crate::board::track::tests::{routed_fixture, view};
    let s = routed_fixture();
    let view = view(&s);
    let mut expected = Findings::default();
    let mut input = Vec::new();
    for kind in [Kind::CopperSliver, Kind::ConnectionWidth] {
        // Reverse item order followed by an exact key tie, all at the same spot.
        for last in [2, 1, 1] {
            let mut items: Vec<_> = (0..320).map(|i| Uuid::from_u128(i).to_string()).collect();
            items.push(format!("pad-\"{last}\""));
            let v = Violation {
                origin: Origin::Standard,
                kind,
                at: Point { x_nm: 0, y_nm: 1 },
                items,
                message: format!("narrow {}", input.len()),
                clearance: None,
                nets: Vec::new(),
                measure: Some(Measure { layer: Some(Uuid::from_u128(1)), ..Measure::new(100_000.0, 150_000) }),
            };
            expected.push(v.clone());
            input.push(v);
        }
    }
    let mut after = None;
    for (offset, v) in expected.listed.values().enumerate() {
        let mut actual = Findings::new(super::Page { limit: 1, after: after.take(), ..Default::default() });
        let mut pass = CopperPass::new(&mut actual);
        for replay in [true, false] {
            if replay && !pass.replay {
                continue;
            }
            pass.replay = replay;
            pass.ordinal = 0;
            for candidate in &input {
                let mut task = std::pin::pin!(publish(&mut pass, candidate.clone()));
                let mut cx = Context::from_waker(Waker::noop());
                HASHED_NAMES.set(0);
                loop {
                    let before = HASHED_NAMES.get();
                    let result = task.as_mut().poll(&mut cx);
                    assert!(HASHED_NAMES.get() - before <= 1);
                    if result.is_ready() {
                        break;
                    }
                }
                assert_eq!(HASHED_NAMES.get(), if replay { 0 } else { 321 });
            }
        }
        let report = actual.finish(view, view.effective_rules(), None);
        assert_eq!(report.offset, offset);
        assert_eq!(report.tie_index(0), Some(usize::from(offset % 3 == 1)));
        assert_eq!(report.violations, std::slice::from_ref(v));
        assert_eq!(report.fingerprint, expected.fingerprint);
        assert_eq!(report.counts, expected.counts);
        assert_eq!(report.stale, None);
        assert_eq!(report.next.is_some(), offset + 1 < input.len());
        after = report.next.map(|next| {
            let text = serde_json::to_value(next).unwrap();
            let text = text.as_str().unwrap();
            assert!(text.len() <= 164);
            Cursor::parse(text).unwrap()
        });
    }
}

#[test]
fn net_tie_walk_reuses_the_accepted_projection() {
    use crate::board::{pad_groups::Group, track::tests::routed_fixture, update::TERMINAL_NET_INDEX_BUILDS};
    let session = routed_fixture();
    let mut project = session.project().unwrap().clone();
    let target = project.board_target().unwrap();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
    let view = project.board_view(target).unwrap();
    let mut projection = Default::default();
    TERMINAL_NET_INDEX_BUILDS.set(0);
    assert!(view.footprints_batch(&mut projection, 0, 1).next().is_some());
    assert_eq!(TERMINAL_NET_INDEX_BUILDS.get(), 1);
    let mut task = std::pin::pin!(collect_net_ties(view, projection.clone()));
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        let result = task.as_mut().poll(&mut cx);
        assert_eq!(TERMINAL_NET_INDEX_BUILDS.get(), 1);
        if result.is_ready() {
            break;
        }
    }
}

/// Collect authored footprint net-tie copper paths once per check when any definition has ties.
async fn collect_net_ties(view: BoardView<'_>, mut projection: crate::board::view::ProjectionIndex) -> Vec<NetTieArtwork> {
    let board = &view.project().board;
    let mut has_ties = false;
    for definition in board.definitions.values() {
        yield_unit().await;
        if !definition.net_ties.is_empty() {
            has_ties = true;
            break;
        }
    }
    if !has_ties {
        return Vec::new();
    }
    let mut ties = Vec::new();
    // Reuse the job's accepted terminal index instead of rebuilding it before the first yield.
    for footprint in view.footprints_batch(&mut projection, 0, board.footprints.len()) {
        yield_unit().await;
        for graphic in footprint.user_graphics {
            yield_unit().await;
            if !matches!(graphic.copper_owner, Some(CopperOwner::NetTie { .. })) || graphic.points.len() < 3 {
                continue;
            }
            let mut points = Vec::new();
            for p in &graphic.points {
                yield_unit().await;
                points.push([p.x_nm, p.y_nm]);
            }
            let Some(bounds) = points_bounds(&points).await else { continue };
            ties.push(NetTieArtwork { layer: graphic.layer, owner: footprint.id.clone(), points, bounds });
        }
    }
    ties
}

async fn points_bounds(points: &[[i64; 2]]) -> Option<[f64; 4]> {
    let &[first_x, first_y] = points.first()?;
    let mut bounds = [first_x as f64, first_y as f64, first_x as f64, first_y as f64];
    for &[x, y] in &points[1..] {
        yield_unit().await;
        bounds[0] = bounds[0].min(x as f64);
        bounds[1] = bounds[1].min(y as f64);
        bounds[2] = bounds[2].max(x as f64);
        bounds[3] = bounds[3].max(y as f64);
    }
    Some(bounds)
}

/// Whether two spatially overlapping pieces on one copper layer can physically touch.
async fn pieces_may_connect(a: &Piece, b: &Piece, fill: Option<&Fill>) -> bool {
    match (&a.source, &b.source) {
        (PieceSource::Item(_), PieceSource::Item(_)) => a.item_island == b.item_island || (a.tie_group.is_some() && a.tie_group == b.tie_group),
        (PieceSource::Item(item_idx), PieceSource::ZoneIsland { zone_idx, island_idx, .. })
        | (PieceSource::ZoneIsland { zone_idx, island_idx, .. }, PieceSource::Item(item_idx)) => {
            let Some(island) = fill.and_then(|f| f.zones.get(*zone_idx)).and_then(|z| z.islands.get(*island_idx)) else { return false };
            for contact in &island.contacts {
                yield_unit().await;
                if contact == item_idx {
                    return true;
                }
            }
            false
        }
        // Overlapping zones on the same layer or net-tie artwork are grouped; `Regions::islands()`
        // separates any non-touching parts cleanly.
        _ => true,
    }
}

async fn uf_find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        yield_unit().await;
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// Minimum width for simple single-item primitives (circles, vias, obrounds, straight
/// tracks, short arcs, rectangles). Other shapes need the exact planar inspector.
fn simple_convex_min_width(contour: &Contour) -> Option<f64> {
    if contour.resolved_regions().is_some() {
        return None;
    }
    if let Some(arc) = contour.arc_geometry() {
        // Beyond half a turn the round caps can meet across the unswept gap, forming
        // a neck narrower than the stroke even when the inner radius is positive.
        return (arc.radius() > arc.half_width() && arc.sweep() <= std::f64::consts::PI).then_some(2.0 * arc.half_width());
    }
    let (core, radius) = contour.rounded_core()?;
    match core.len() {
        1 | 2 => Some(2.0 * radius),
        4 => {
            let edge = |a: Point, b: Point| ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
            let e0 = edge(core[0], core[1]);
            let e1 = edge(core[1], core[2]);
            let e2 = edge(core[2], core[3]);
            let e3 = edge(core[3], core[0]);
            let l0 = e0.0.hypot(e0.1);
            let l1 = e1.0.hypot(e1.1);
            let l2 = e2.0.hypot(e2.1);
            let l3 = e3.0.hypot(e3.1);
            let scale = l0.max(l1).max(1.0);
            let rect = (l0 - l2).abs() <= 1e-3 * scale && (l1 - l3).abs() <= 1e-3 * scale && (e0.0 * e1.0 + e0.1 * e1.1).abs() <= 1e-3 * l0 * l1;
            rect.then_some(l0.min(l1) + 2.0 * radius)
        }
        _ => None,
    }
}

/// Convert one cluster piece to planar `Regions`.
async fn convert_piece(piece: &Piece, geometry: &BoardGeometry, fill: Option<&Fill>, ties: &[NetTieArtwork]) -> Option<MemberRegion> {
    match &piece.source {
        PieceSource::Item(idx) => {
            let item = geometry.items.get(*idx)?;
            let region = contour_to_region(&item.contour)?;
            yield_unit().await;
            let bounds = region.bounds_nm().unwrap_or(piece.bounds);
            let pad_or_via_anchor = matches!(item.kind, ObjectKind::Pad | ObjectKind::Via).then_some([item.at.x_nm as f64, item.at.y_nm as f64]);
            Some(MemberRegion { name: item.name.clone(), region, bounds, pad_or_via_anchor })
        }
        PieceSource::NetTie(idx) => {
            let NetTieArtwork { owner, points, .. } = &ties[*idx];
            let region = Regions::polygon(points).ok()?;
            if region.is_empty() {
                return None;
            }
            yield_unit().await;
            let bounds = region.bounds_nm().unwrap_or(piece.bounds);
            Some(MemberRegion { name: owner.clone(), region, bounds, pad_or_via_anchor: None })
        }
        PieceSource::ZoneIsland { zone_id, zone_idx, island_idx } => {
            let island = fill?.zones.get(*zone_idx)?.islands.get(*island_idx)?;
            if island.region.is_empty() {
                return None;
            }
            let bounds = piece.bounds;
            Some(MemberRegion { name: zone_id.to_string(), region: island.region.clone(), bounds, pad_or_via_anchor: None })
        }
    }
}

/// Convert a physical contour to exact planar `Regions` without extra approximation.
fn contour_to_region(contour: &Contour) -> Option<Regions> {
    if let Some(material) = contour.resolved_regions() {
        return (!material.is_empty()).then(|| material.clone());
    }
    if let Some(arc) = contour.arc_geometry() {
        let region = arc.stroke_regions(0.0).ok()?;
        return (!region.is_empty()).then_some(region);
    }
    let region = contour.planar_region(|p| [p.x_nm, p.y_nm], 0).ok()?;
    (!region.is_empty()).then_some(region)
}

/// Curved centerline constraint for an arc arm of an equal-width elbow:
/// `sign * (|pt - center| - radius) <= 0` (`+1` for concave inner wall, `-1` for convex).
#[derive(Clone, Copy)]
struct ElbowCircle {
    center: [f64; 2],
    radius: f64,
    sign: f64,
}

/// At an equal-width bend (line/line, line/arc, or arc/arc) the two opposing wall
/// pairs meet at a single inside reflex vertex and share a circular outside cap of
/// radius `r` at the joint center. The `r`-radius arc about the inside vertex
/// connects the two centerlines tangentially.
struct Elbow {
    radius: f64,
    turn: GeomEdge,
    pocket: [f64; 4],
    /// Outward half-planes `(unit_normal, max_dot)` bounding the elbow pocket
    /// (two outer-side envelopes at the cap and two radial/normal cuts at the inside vertex).
    planes: [([f64; 2], f64); 4],
    /// Exact curved centerline bounds for any arc arm (`None` for a straight arm).
    circles: [Option<ElbowCircle>; 2],
}

impl Elbow {
    fn contains_point(&self, pt: [f64; 2]) -> bool {
        if !self.planes.iter().all(|&(n, limit)| dot(pt, n) <= limit + 1e-4) {
            return false;
        }
        for circle in self.circles.into_iter().flatten() {
            if circle.sign * (dist(pt, circle.center) - circle.radius) > 1e-4 {
                return false;
            }
        }
        true
    }
}

#[derive(Clone, Copy)]
struct ElbowCap {
    before: GeomEdge,
    cap: ArcEdge,
    after: GeomEdge,
}

#[derive(Clone, Copy)]
struct MatchedElbowArm {
    n_cap: [f64; 2],
    n_v: [f64; 2],
    u_away: [f64; 2],
    side_plane: ([f64; 2], f64),
    circle: Option<ElbowCircle>,
}

fn geom_arc_joins(a: GeomEdge, b: GeomEdge) -> bool {
    let (
        GeomEdge::Arc { center: c1, radius: r1, start_angle: s1, sweep: w1, .. },
        GeomEdge::Arc { center: c2, radius: r2, start_angle: s2, sweep: w2, .. },
    ) = (a, b)
    else {
        return false;
    };
    w1.signum() == w2.signum()
        && (w1 + w2).abs() <= TAU + 1e-9
        && dist(c1, c2) <= 1e-4
        && (r1 - r2).abs() <= 1e-4
        && (s1 + w1 - s2).sin().abs() < 1e-9
        && (s1 + w1 - s2).cos() > 0.0
}

fn merge_boundary_edge(prev: GeomEdge, next: GeomEdge) -> Option<GeomEdge> {
    match (prev, next) {
        (GeomEdge::Line(a, b), GeomEdge::Line(c, d)) if collinear_continue((a, b), (c, d)) => Some(GeomEdge::Line(a, d)),
        (GeomEdge::Arc { center, radius, start_angle, sweep: w1, start, .. }, GeomEdge::Arc { sweep: w2, end, .. }) if geom_arc_joins(prev, next) => {
            Some(GeomEdge::Arc { center, radius, start_angle, sweep: w1 + w2, start, end })
        }
        _ => None,
    }
}

async fn merged_loop_edges(edges: &[Edge]) -> Vec<GeomEdge> {
    let mut merged: Vec<GeomEdge> = Vec::new();
    for edge in GeomEdge::from_boundary_loop(edges) {
        yield_unit().await;
        let valid = match edge {
            GeomEdge::Line(a, b) => dist(a, b) > 1e-9,
            GeomEdge::Arc { radius, sweep, .. } => radius > 1e-9 && sweep.abs() > 1e-9,
        };
        if !valid {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && let Some(combined) = merge_boundary_edge(*last, edge)
        {
            *last = combined;
        } else {
            merged.push(edge);
        }
    }
    if merged.len() > 1
        && let Some(combined) = merge_boundary_edge(merged[merged.len() - 1], merged[0])
    {
        merged.pop();
        merged[0] = combined;
    }
    merged
}

/// Verify that an inside wall (`inner`, leaving `v` when `is_next` or arriving at `v` otherwise)
/// and the corresponding outer wall (`outer`, immediately adjacent to `cap`) form a uniform arm
/// of half-width `r` extending at least past the projection of `v`.
fn match_elbow_arm(inner: GeomEdge, outer: GeomEdge, v: [f64; 2], cap: [f64; 2], r: f64, is_next: bool) -> Option<MatchedElbowArm> {
    match inner {
        GeomEdge::Line(a, b) => {
            let ab = sub(b, a);
            let len = hypot(ab);
            if len <= 1e-9 {
                return None;
            }
            let t = [ab[0] / len, ab[1] / len];
            let n_v = [-t[1], t[0]];
            if (dot(sub(cap, v), n_v) - r).abs() > 1e-4 {
                return None;
            }
            let u_away = if is_next { t } else { [-t[0], -t[1]] };
            if dot(sub(v, cap), u_away) <= 1e-6 {
                return None;
            }
            let GeomEdge::Line(oa, ob) = outer else { return None };
            let oab = sub(ob, oa);
            let olen = hypot(oab);
            if olen <= 1e-9 {
                return None;
            }
            let ot = [oab[0] / olen, oab[1] / olen];
            if dot(ot, t) >= -1.0 + 1e-9 {
                return None;
            }
            let v_outer = [v[0] + 2.0 * r * n_v[0], v[1] + 2.0 * r * n_v[1]];
            if dist(v_outer, point_to_segment(v_outer, oa, ob)) > 1e-4 {
                return None;
            }
            Some(MatchedElbowArm { n_cap: n_v, n_v, u_away, side_plane: (n_v, dot(cap, n_v)), circle: None })
        }
        GeomEdge::Arc { center: o, radius: r_in, sweep, .. } => {
            if r_in <= 1e-9 || sweep.abs() <= 1e-9 {
                return None;
            }
            let s = if sweep > 0.0 { -1.0 } else { 1.0 };
            let r_mid = r_in + s * r;
            let r_out = r_mid + s * r;
            if r_mid <= r + 1e-4 || r_out <= 1e-4 {
                return None;
            }
            let dc = sub(cap, o);
            let dc_len = hypot(dc);
            if dc_len <= 1e-9 || (dc_len - r_mid).abs() > 1e-4 {
                return None;
            }
            let dv = sub(v, o);
            let dv_len = hypot(dv);
            if dv_len <= 1e-9 {
                return None;
            }
            let n_cap = [s * dc[0] / dc_len, s * dc[1] / dc_len];
            let n_v = [s * dv[0] / dv_len, s * dv[1] / dv_len];
            let arm_dir = if is_next { sweep.signum() } else { -sweep.signum() };
            let da_cv = ((dv[1].atan2(dv[0]) - dc[1].atan2(dc[0])) * arm_dir).rem_euclid(TAU);
            if !(da_cv > 1e-9 && da_cv < FRAC_PI_2 - 1e-6) {
                return None;
            }
            let u_away = if is_next { [n_v[1], -n_v[0]] } else { [-n_v[1], n_v[0]] };
            let GeomEdge::Arc { center: oc, radius: orad, start_angle: os_ang, sweep: osw, .. } = outer else { return None };
            if dist(oc, o) > 1e-4 || (orad - r_out).abs() > 1e-4 || osw.signum() != s || osw.abs() + 1e-6 < da_cv || !arc_accepts(dv, os_ang, osw) {
                return None;
            }
            let side_plane = if s > 0.0 {
                (n_cap, dot(cap, n_cap))
            } else {
                let p_v = [v[0] + r * n_v[0], v[1] + r * n_v[1]];
                let sec = sub(p_v, cap);
                let sec_len = hypot(sec);
                if sec_len <= 1e-9 {
                    return None;
                }
                let n_sec = if is_next { [-sec[1] / sec_len, sec[0] / sec_len] } else { [sec[1] / sec_len, -sec[0] / sec_len] };
                if dot(n_sec, n_cap) <= 0.0 {
                    return None;
                }
                (n_sec, dot(cap, n_sec))
            };
            Some(MatchedElbowArm { n_cap, n_v, u_away, side_plane, circle: Some(ElbowCircle { center: o, radius: r_mid, sign: s }) })
        }
    }
}

/// Tight axis-aligned bounding box of a bounded intersection of 4 half-planes.
fn half_planes_bbox(planes: &[([f64; 2], f64); 4]) -> Option<[f64; 4]> {
    let mut angs = planes.map(|(n, _)| n[1].atan2(n[0]));
    angs.sort_unstable_by(f64::total_cmp);
    for i in 0..4 {
        let gap = (angs[(i + 1) % 4] - angs[i]).rem_euclid(TAU);
        if gap >= PI - 1e-6 {
            return None;
        }
    }
    let mut bbox: Option<[f64; 4]> = None;
    for i in 0..4 {
        let (n1, d1) = planes[i];
        for &(n2, d2) in &planes[i + 1..] {
            let det = cross(n1, n2);
            if det.abs() <= 1e-9 {
                continue;
            }
            let p = [(d1 * n2[1] - n1[1] * d2) / det, (n1[0] * d2 - d1 * n2[0]) / det];
            if planes.iter().all(|&(n, d)| dot(p, n) <= d + 1e-4) {
                bbox = Some(match bbox {
                    Some([x0, y0, x1, y1]) => [x0.min(p[0]), y0.min(p[1]), x1.max(p[0]), y1.max(p[1])],
                    None => [p[0], p[1], p[0], p[1]],
                });
            }
        }
    }
    bbox
}

async fn equal_width_elbows(boundaries: &[Boundary], limit: i64) -> Vec<Elbow> {
    let mut loops: Vec<Vec<GeomEdge>> = Vec::new();
    let mut caps: Vec<ElbowCap> = Vec::new();
    for boundary in boundaries {
        yield_unit().await;
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            yield_unit().await;
            let merged = merged_loop_edges(edges).await;
            let n = merged.len();
            if n >= 3 {
                for i in 0..n {
                    yield_unit().await;
                    if let GeomEdge::Arc { center, radius, start_angle, sweep, .. } = merged[i]
                        && sweep > 0.0
                        && 2.0 * radius + WIDTH_TOL_NM < limit as f64
                    {
                        caps.push(ElbowCap {
                            before: merged[(i + n - 1) % n],
                            cap: ArcEdge { center, radius, start_angle, sweep },
                            after: merged[(i + 1) % n],
                        });
                    }
                }
            }
            loops.push(merged);
        }
    }
    let mut elbows = Vec::new();
    if !caps.is_empty() {
        for merged in &loops {
            yield_unit().await;
            let n = merged.len();
            if n < 2 {
                continue;
            }
            for i in 0..n {
                yield_unit().await;
                let prev = merged[i];
                let next = merged[(i + 1) % n];
                let in_tan = prev.tangent(true);
                let out_tan = next.tangent(false);
                if cross(in_tan, out_tan) >= -1e-9 * hypot(in_tan) * hypot(out_tan) {
                    continue;
                }
                let center = next.start();
                for &ElbowCap { before, cap: ArcEdge { center: cap, radius, start_angle, sweep: angle }, after } in &caps {
                    yield_unit().await;
                    let Some(next_arm) = match_elbow_arm(next, before, center, cap, radius, true) else {
                        continue;
                    };
                    let Some(prev_arm) = match_elbow_arm(prev, after, center, cap, radius, false) else {
                        continue;
                    };
                    let (from_cap, to_cap) = (next_arm.n_cap, prev_arm.n_cap);
                    let sin_c = cross(from_cap, to_cap);
                    if sin_c <= 1e-9 {
                        continue;
                    }
                    let exp_sweep = sin_c.atan2(dot(from_cap, to_cap));
                    if (angle - exp_sweep).abs() > 1e-6 || dist(from_cap, [start_angle.cos(), start_angle.sin()]) > 1e-6 {
                        continue;
                    }
                    let (from_v, to_v) = (next_arm.n_v, prev_arm.n_v);
                    let sin_v = cross(from_v, to_v);
                    if sin_v <= 1e-9 {
                        continue;
                    }
                    let turn_sweep = sin_v.atan2(dot(from_v, to_v));
                    let project = |u: [f64; 2]| [center[0] + radius * u[0], center[1] + radius * u[1]];
                    let (start, end) = (project(from_v), project(to_v));
                    let turn = GeomEdge::Arc { center, radius, start_angle: from_v[1].atan2(from_v[0]), sweep: turn_sweep, start, end };
                    let planes = [
                        next_arm.side_plane,
                        prev_arm.side_plane,
                        (next_arm.u_away, dot(center, next_arm.u_away)),
                        (prev_arm.u_away, dot(center, prev_arm.u_away)),
                    ];
                    let Some(pocket) = half_planes_bbox(&planes) else {
                        continue;
                    };
                    elbows.push(Elbow { radius, turn, pocket, planes, circles: [next_arm.circle, prev_arm.circle] });
                    break;
                }
            }
        }
    }
    while let Some(mut merged) = loops.pop() {
        while merged.pop().is_some() {
            yield_unit().await;
        }
        yield_unit().await;
    }
    while caps.pop().is_some() {
        yield_unit().await;
    }
    elbows
}

/// Whether `part` lies completely inside the elbow pocket bounded by `elbow.planes` and `elbow.circles`.
async fn region_in_elbow_pocket(part: &Regions, elbow: &Elbow) -> bool {
    yield_unit().await;
    let Ok(boundaries) = part.boundaries() else { return false };
    let mut inside = !boundaries.is_empty();
    'check: for boundary in &boundaries {
        yield_unit().await;
        for edge in GeomEdge::from_boundary_loop(&boundary.outer) {
            yield_unit().await;
            let start = edge.start();
            for &(n, limit) in &elbow.planes {
                if dot(start, n) > limit + 1e-4 {
                    inside = false;
                    break 'check;
                }
                if let GeomEdge::Arc { center, radius, start_angle, sweep, .. } = edge
                    && arc_accepts(n, start_angle, sweep)
                    && dot(center, n) + radius > limit + 1e-4
                {
                    inside = false;
                    break 'check;
                }
            }
            for circle in elbow.circles.into_iter().flatten() {
                if circle.sign > 0.0 {
                    if dist(start, circle.center) > circle.radius + 1e-4 {
                        inside = false;
                        break 'check;
                    }
                    if let GeomEdge::Arc { center, radius, start_angle, sweep, .. } = edge {
                        let delta = sub(center, circle.center);
                        let d = hypot(delta);
                        if d > 1e-9 && arc_accepts(delta, start_angle, sweep) && d + radius > circle.radius + 1e-4 {
                            inside = false;
                            break 'check;
                        }
                    }
                } else {
                    let min_dist = match edge {
                        GeomEdge::Line(a, b) => dist(circle.center, point_to_segment(circle.center, a, b)),
                        GeomEdge::Arc { center, radius, start_angle, sweep, start, end } => {
                            dist(circle.center, point_to_arc(circle.center, center, radius, start_angle, sweep, start, end))
                        }
                    };
                    if min_dist + 1e-4 < circle.radius {
                        inside = false;
                        break 'check;
                    }
                }
            }
        }
    }
    release_boundaries(boundaries).await;
    inside
}

#[derive(Clone, Copy)]
enum ElbowFilter<'a> {
    All(&'a [Elbow]),
    OnlyIfIsolated(&'a [Elbow]),
}

/// Above the track half-width a bend can leave a small isolated erosion
/// core inside the elbow pocket. Discard only such cores before dilation;
/// a component extending into a land stays intact.
async fn without_elbow_cores(core: Regions, erosion: i64, filter: ElbowFilter<'_>) -> Option<Regions> {
    let (ElbowFilter::All(elbows) | ElbowFilter::OnlyIfIsolated(elbows)) = filter;
    if elbows.is_empty() || core.is_empty() {
        return Some(core);
    }
    let mut retained = Vec::new();
    'part: for part in core.islands() {
        yield_unit().await;
        if let Some([x0, y0, x1, y1]) = part.unrounded_bounds_nm() {
            for elbow in elbows {
                yield_unit().await;
                if erosion as f64 > elbow.radius
                    && point_in_bounds([x0, y0], elbow.pocket, 1e-4)
                    && point_in_bounds([x1, y1], elbow.pocket, 1e-4)
                    && region_in_elbow_pocket(&part, elbow).await
                {
                    continue 'part;
                }
            }
        }
        retained.push(part);
        if matches!(filter, ElbowFilter::OnlyIfIsolated(_)) {
            break;
        }
    }
    if retained.is_empty() {
        return Some(Regions::default());
    }
    if matches!(filter, ElbowFilter::OnlyIfIsolated(_)) || retained.len() == core.region_count() {
        return Some(core);
    }
    yield_unit().await;
    Regions::union_all(&retained).ok()
}

/// Generate candidates conservatively: even a one-nanometre shortfall must lose its core.
/// Equality can disappear too; only the measured width decides whether to report it.
fn opening_radius(limit_nm: i64) -> i64 {
    limit_nm / 2 + 1
}

/// Morphologically open `island` at `radius` and compute its difference `island \ opened`.
async fn open_and_diff(island: &Regions, radius: i64, retries: i64, filter: ElbowFilter<'_>) -> Option<OpenedIsland> {
    if radius <= 0 {
        return None;
    }
    let mut opened = None;
    for attempt in 0..=retries {
        let r = radius - attempt * OPENING_RETRY_STEP_NM;
        if r <= 0 {
            break;
        }
        yield_unit().await;
        let Ok(core) = island.offset_line_arc(-r) else { continue };
        let Some(core) = without_elbow_cores(core, r, filter).await else { continue };
        if core.is_empty() {
            opened = Some(Regions::default());
            break;
        }
        yield_unit().await;
        let Ok(grown) = core.offset_line_arc(r) else { continue };
        yield_unit().await;
        let Ok(clipped) = grown.boolean(island, Operation::Intersection) else { continue };
        opened = Some(clipped);
        break;
    }
    let opened = opened?;
    if opened.is_empty() {
        return Some(OpenedIsland { opened, opened_islands: Vec::new(), diff: Vec::new() });
    }
    yield_unit().await;
    let diff_region = island.boolean(&opened, Operation::Difference).ok()?;
    let mut opened_islands = Vec::new();
    yield_unit().await;
    for part in opened.islands() {
        opened_islands.push(part);
        yield_unit().await;
    }
    let mut diff = Vec::new();
    yield_unit().await;
    for component in diff_region.islands() {
        diff.push(DiffCandidate { component });
        yield_unit().await;
    }
    Some(OpenedIsland { opened, opened_islands, diff })
}

/// Directed boundary segment in nanometres (line or circular arc).
#[derive(Clone, Copy)]
enum GeomEdge {
    Line([f64; 2], [f64; 2]),
    Arc { center: [f64; 2], radius: f64, start_angle: f64, sweep: f64, start: [f64; 2], end: [f64; 2] },
}

impl GeomEdge {
    fn from_boundary_loop(edges: &[Edge]) -> impl Iterator<Item = Self> + '_ {
        let n = edges.len();

        let start_of = |e: Edge| match e {
            Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
        };
        edges.iter().enumerate().map(move |(i, &edge)| {
            let end = start_of(edges[(i + 1) % n]);
            match edge {
                Edge::Line { start_nm } => Self::Line(start_nm, end),
                Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                    let start_angle = (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]);
                    Self::Arc { center: center_nm, radius: radius_nm, start_angle, sweep: sweep_rad, start: start_nm, end }
                }
            }
        })
    }

    fn start(self) -> [f64; 2] {
        match self {
            Self::Line(a, _) => a,
            Self::Arc { start, .. } => start,
        }
    }

    fn end(self) -> [f64; 2] {
        match self {
            Self::Line(_, b) => b,
            Self::Arc { end, .. } => end,
        }
    }

    fn tangent(self, at_end: bool) -> [f64; 2] {
        match self {
            Self::Line(a, b) => sub(b, a),
            Self::Arc { center, sweep, start, end, .. } => {
                let [x, y] = sub(if at_end { end } else { start }, center);
                [-y * sweep.signum(), x * sweep.signum()]
            }
        }
    }

    fn length(self) -> f64 {
        match self {
            Self::Line(a, b) => dist(a, b),
            Self::Arc { radius, sweep, .. } => radius * sweep.abs(),
        }
    }

    fn sample(self, t: f64) -> [f64; 2] {
        match self {
            Self::Line(a, b) => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t],
            Self::Arc { center, radius, start_angle, sweep, .. } => {
                let angle = start_angle + sweep * t;
                [center[0] + radius * angle.cos(), center[1] + radius * angle.sin()]
            }
        }
    }
}

/// Tag classifying each edge of `∂C` as either lying on `∂O` (contact with opened island `k`)
/// or lying on the free copper boundary `∂R \ ∂O`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EdgeTag {
    Contact(usize),
    Free,
}

async fn classify_edge(edge: GeomEdge, opened: &Regions, opened_islands: &[Regions]) -> EdgeTag {
    let samples = [edge.sample(0.25), edge.sample(0.5), edge.sample(0.75)];
    for pt in samples {
        yield_unit().await;
        if !opened.signed_point_margin_nm(pt).ok().flatten().is_some_and(|m| m <= CONTACT_TOL_NM) {
            return EdgeTag::Free;
        }
    }
    if opened_islands.len() <= 1 {
        return EdgeTag::Contact(0);
    }
    let mid = samples[1];
    let mut best_idx = 0;
    let mut best_margin = f64::INFINITY;
    for (idx, island) in opened_islands.iter().enumerate() {
        yield_unit().await;
        if let Ok(Some(margin)) = island.signed_point_margin_nm(mid)
            && margin < best_margin
        {
            best_margin = margin;
            best_idx = idx;
        }
    }
    EdgeTag::Contact(best_idx)
}

/// Partition the outer loop of `C` into alternating contact runs (`K`) and free copper walls (`F`).
/// When two distinct contact runs (on different islands of `O`) meet at a single shared vertex,
/// that vertex is preserved as a zero-length free wall so zero-length pinches are measured too.
struct BoundaryPartition {
    contact_runs: usize,
    contact_endpoints: Vec<[f64; 2]>,
    contact_midpoints: Vec<[f64; 2]>,
    free_walls: Vec<Vec<GeomEdge>>,
}

async fn run_midpoint(edges: &[GeomEdge]) -> Option<[f64; 2]> {
    let mut total = 0.0;
    for edge in edges {
        yield_unit().await;
        total += edge.length();
    }
    if total <= 0.0 {
        return edges.first().copied().map(GeomEdge::start);
    }
    let half = total * 0.5;
    let mut acc = 0.0;
    for edge in edges {
        yield_unit().await;
        let len = edge.length();
        if acc + len >= half && len > 0.0 {
            let t = ((half - acc) / len).clamp(0.0, 1.0);
            return Some(edge.sample(t));
        }
        acc += len;
    }
    edges.last().copied().map(GeomEdge::end)
}

async fn partition_boundary(boundary: &Boundary, opened: &Regions, opened_islands: &[Regions]) -> BoundaryPartition {
    let mut tagged = Vec::new();
    let mut change = None;
    for e in GeomEdge::from_boundary_loop(&boundary.outer) {
        yield_unit().await;
        if e.length() <= 1e-3 {
            continue;
        }
        let tag = classify_edge(e, opened, opened_islands).await;
        if change.is_none() && tagged.last().is_some_and(|&(prev, _)| prev != tag) {
            change = Some(tagged.len());
        }
        tagged.push((tag, e));
    }
    let start = change.unwrap_or(0);
    let mut runs: Vec<(EdgeTag, Vec<GeomEdge>)> = Vec::new();
    for &(tag, edge) in tagged[start..].iter().chain(&tagged[..start]) {
        yield_unit().await;
        if let Some((last_tag, last_edges)) = runs.last_mut()
            && *last_tag == tag
        {
            last_edges.push(edge);
        } else {
            runs.push((tag, vec![edge]));
        }
    }
    let mut contact_runs = 0;
    let mut contact_endpoints = Vec::new();
    let mut contact_midpoints = Vec::new();
    let mut free_walls = Vec::new();
    for i in 0..runs.len() {
        yield_unit().await;
        let (tag, ref run_edges) = runs[i];
        match tag {
            EdgeTag::Contact(_) => {
                contact_runs += 1;
                if let (Some(first), Some(last)) = (run_edges.first(), run_edges.last()) {
                    contact_endpoints.push(first.start());
                    contact_endpoints.push(last.end());
                    if let Some(mid) = run_midpoint(run_edges).await {
                        contact_midpoints.push(mid);
                    }
                }
                // Check if the next run is a DIFFERENT contact island with no free edge between.
                let next_idx = (i + 1) % runs.len();
                if next_idx != i
                    && matches!(runs[next_idx].0, EdgeTag::Contact(_))
                    && runs[next_idx].0 != tag
                    && let Some(last) = run_edges.last()
                {
                    let v = last.end();
                    free_walls.push(vec![GeomEdge::Line(v, v)]);
                }
            }
            EdgeTag::Free => {
                free_walls.push(std::mem::take(&mut runs[i].1));
            }
        }
    }
    // Any hole inside `C` contributes its free edges as an additional wall.
    for hole in &boundary.holes {
        yield_unit().await;
        let mut hole_edges = Vec::new();
        for e in GeomEdge::from_boundary_loop(hole) {
            yield_unit().await;
            if e.length() > 1e-3 && matches!(classify_edge(e, opened, opened_islands).await, EdgeTag::Free) {
                hole_edges.push(e);
            }
        }
        if !hole_edges.is_empty() {
            free_walls.push(hole_edges);
        }
    }
    while runs.pop().is_some() {
        yield_unit().await;
    }
    BoundaryPartition { contact_runs, contact_endpoints, contact_midpoints, free_walls }
}

async fn release_boundaries(mut boundaries: Vec<Boundary>) {
    while let Some(mut boundary) = boundaries.pop() {
        yield_unit().await;
        while boundary.holes.pop().is_some() {
            yield_unit().await;
        }
    }
}

async fn partition_candidate(candidate: &Regions, opened: &Regions, opened_islands: &[Regions]) -> Option<BoundaryPartition> {
    yield_unit().await;
    let boundaries = candidate.boundaries().ok()?;
    let part = partition_boundary(boundaries.first()?, opened, opened_islands).await;
    release_boundaries(boundaries).await;
    Some(part)
}

/// Measure a candidate component `C ⊂ R \ O` as a connection-width neck.
/// Returns `Some((measured_width_nm, narrowest_point))` when `C` is a neck strictly narrower
/// than `limit_nm`.
async fn measure_neck(
    parent: &Regions,
    opened: &Regions,
    opened_islands: &[Regions],
    candidate: &Regions,
    members: &[MemberRegion],
    limit_nm: i64,
) -> Option<(f64, Point)> {
    let mut part = partition_candidate(candidate, opened, opened_islands).await?;
    let result = neck_width(&part, parent, opened, candidate, members, limit_nm).await;
    while part.free_walls.pop().is_some() {
        yield_unit().await;
    }
    result
}

async fn neck_width(
    part: &BoundaryPartition,
    parent: &Regions,
    opened: &Regions,
    candidate: &Regions,
    members: &[MemberRegion],
    limit_nm: i64,
) -> Option<(f64, Point)> {
    // Case 1: Classic neck / bridge (touches `O` along >= 2 separate contact runs -> >= 2 free walls).
    if part.contact_runs >= 2 && part.free_walls.len() >= 2 {
        let mut best: Option<(f64, [f64; 2])> = None;
        for i in 0..part.free_walls.len() {
            yield_unit().await;
            for j in (i + 1)..part.free_walls.len() {
                yield_unit().await;
                if let Some((d, mid)) = wall_pair_closest(&part.free_walls[i], &part.free_walls[j], parent, candidate, false).await
                    && best.is_none_or(|(best_d, _)| d < best_d)
                {
                    best = Some((d, mid));
                }
            }
        }
        let (width_nm, mid) = best?;
        if width_nm + WIDTH_TOL_NM < limit_nm as f64 {
            return Some((width_nm, point_round(mid)));
        }
        return None;
    }

    // Case 2: A narrow pad or via (whose own body is narrower than `limit_nm`, so it vanished
    // from `O`) connected to a wider copper body `O` through `candidate`.
    if part.contact_runs == 1 && part.contact_endpoints.len() == 2 && contains_detached_pad_or_via(candidate, opened, members).await {
        let entry_a = part.contact_endpoints[0];
        let entry_b = part.contact_endpoints[1];
        let entry_width = dist(entry_a, entry_b);
        let entry_mid = [(entry_a[0] + entry_b[0]) * 0.5, (entry_a[1] + entry_b[1]) * 0.5];
        let contact_mid = part.contact_midpoints.first().copied().unwrap_or(entry_mid);
        // Also check the narrowest cross-section along the free wall if the neck pinches further
        // before reaching the pad/via. Prefer an in-candidate throat midpoint when it ties the
        // entry width, and keep the marker on the contact boundary otherwise.
        let mut best_w = entry_width;
        let mut best_pt = contact_mid;
        if let Some(wall) = part.free_walls.first()
            && let Some((pinch_w, pinch_pt)) = narrowest_peninsula_throat(wall, entry_mid, opened, members, parent, candidate).await
            && pinch_w <= best_w + 0.05
        {
            best_w = best_w.min(pinch_w);
            best_pt = pinch_pt;
        }
        if best_w + WIDTH_TOL_NM < limit_nm as f64 {
            return Some((best_w, point_round(best_pt)));
        }
    }
    None
}

/// Whether `candidate` contains the anchor of a pad or via that does not itself survive in `O`.
async fn contains_detached_pad_or_via(candidate: &Regions, opened: &Regions, members: &[MemberRegion]) -> bool {
    yield_unit().await;
    let Some(c_bounds) = candidate.bounds_nm() else { return false };
    for member in members {
        yield_unit().await;
        let Some(anchor) = member.pad_or_via_anchor else { continue };
        if !point_in_bounds(anchor, c_bounds, 100.0) {
            continue;
        }
        let in_candidate = candidate.signed_point_margin_nm(anchor).ok().flatten().is_some_and(|m| m <= CONTACT_TOL_NM);
        if !in_candidate {
            continue;
        }
        yield_unit().await;
        let in_opened = opened.signed_point_margin_nm(anchor).ok().flatten().is_some_and(|m| m <= CONTACT_TOL_NM);
        if !in_opened {
            return true;
        }
    }
    false
}

/// Whether `pt` lies on any detached pad or via inside `candidate`.
async fn point_on_detached_pad_or_via(pt: [f64; 2], candidate: &Regions, opened: &Regions, members: &[MemberRegion]) -> bool {
    yield_unit().await;
    let Some(c_bounds) = candidate.bounds_nm() else { return false };
    for member in members {
        yield_unit().await;
        let Some(anchor) = member.pad_or_via_anchor else { continue };
        if !point_in_bounds(pt, member.bounds, CONTACT_TOL_NM) || !point_in_bounds(anchor, c_bounds, 100.0) {
            continue;
        }
        let on_member = member.region.signed_point_margin_nm(pt).ok().flatten().is_some_and(|m| m <= CONTACT_TOL_NM);
        if !on_member {
            continue;
        }
        yield_unit().await;
        let in_candidate = candidate.signed_point_margin_nm(anchor).ok().flatten().is_some_and(|m| m <= CONTACT_TOL_NM);
        if !in_candidate {
            continue;
        }
        yield_unit().await;
        let in_opened = opened.signed_point_margin_nm(anchor).ok().flatten().is_some_and(|m| m <= CONTACT_TOL_NM);
        if !in_opened {
            return true;
        }
    }
    false
}

/// For a single-contact peninsula containing a detached pad/via, find any throat narrower than
/// the contact chord by splitting the free wall at its far cap, excluding contiguous cap edges
/// on detached pads/vias, and requiring the throat disk to fit inside `parent` (rejecting
/// chords across rounded, chamfered, or split-arc outer rims).
async fn narrowest_peninsula_throat(
    wall: &[GeomEdge],
    entry_mid: [f64; 2],
    opened: &Regions,
    members: &[MemberRegion],
    parent: &Regions,
    candidate: &Regions,
) -> Option<(f64, [f64; 2])> {
    if wall.len() < 3 {
        return None;
    }
    let mut far_idx = 0;
    let mut far_dist = 0.;
    for (i, e) in wall.iter().enumerate() {
        yield_unit().await;
        let d = dist(e.sample(0.5), entry_mid);
        if d >= far_dist {
            far_idx = i;
            far_dist = d;
        }
    }
    let mut lo = far_idx;
    let mut hi = far_idx + 1;
    while lo > 0 && point_on_detached_pad_or_via(wall[lo - 1].sample(0.5), candidate, opened, members).await {
        lo -= 1;
    }
    while hi < wall.len() && point_on_detached_pad_or_via(wall[hi].sample(0.5), candidate, opened, members).await {
        hi += 1;
    }
    if lo == 0 || hi >= wall.len() {
        return None;
    }
    wall_pair_closest(&wall[..lo], &wall[hi..], parent, candidate, true).await
}

/// Whether a single-contact component `C ⊂ R \ O` is a protruding copper sliver/wedge rather
/// than a normal corner cap (90°, 135°, 45° corners protrude at most `1.613 * r < 2 * r = limit`).
async fn is_protruding_sliver(opened: &Regions, opened_islands: &[Regions], candidate: &Regions, members: &[MemberRegion], limit_nm: i64) -> bool {
    let Some(mut part) = partition_candidate(candidate, opened, opened_islands).await else {
        return false;
    };
    if part.contact_runs != 1 || contains_detached_pad_or_via(candidate, opened, members).await {
        while part.free_walls.pop().is_some() {
            yield_unit().await;
        }
        return false;
    }
    let mut max_protrusion = 0.0_f64;
    for wall in part.free_walls {
        yield_unit().await;
        for edge in wall {
            yield_unit().await;
            for pt in [edge.start(), edge.sample(0.5), edge.end()] {
                yield_unit().await;
                if let Ok(Some(margin)) = opened.signed_point_margin_nm(pt) {
                    max_protrusion = max_protrusion.max(margin);
                }
            }
        }
    }
    max_protrusion > limit_nm as f64
}

#[derive(Clone, Copy)]
struct SearchCell {
    upper: f64,
    rect: [f64; 4],
}

impl PartialEq for SearchCell {
    fn eq(&self, other: &Self) -> bool {
        self.upper.to_bits() == other.upper.to_bits()
    }
}

impl Eq for SearchCell {}

impl PartialOrd for SearchCell {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for SearchCell {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.upper.total_cmp(&other.upper)
    }
}

#[cfg(test)]
thread_local! {
    static SLAB_CANDIDATE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn slab_candidate_steps() -> usize {
    SLAB_CANDIDATE_STEPS.get()
}

#[cfg(test)]
pub(super) fn reset_slab_candidate_steps() {
    SLAB_CANDIDATE_STEPS.set(0);
}

#[derive(Clone, Copy)]
struct SlabCandidate {
    len: f64,
    index: usize,
    normal: [f64; 2],
}

impl PartialEq for SlabCandidate {
    fn eq(&self, other: &Self) -> bool {
        self.len.to_bits() == other.len.to_bits() && self.index == other.index
    }
}

impl Eq for SlabCandidate {}

impl PartialOrd for SlabCandidate {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for SlabCandidate {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.len.total_cmp(&other.len).then_with(|| other.index.cmp(&self.index))
    }
}

/// Exact directional slab-width pre-check: if a disk of diameter `limit_nm - WIDTH_TOL_NM`
/// fits anywhere inside `island`, then the projection of `island` onto every unit direction
/// must span at least that diameter. Testing up to `ISOLATED_SLAB_DIRS` distinct straight-edge
/// normals (selected deterministically via a resumable max-heap yielding per candidate) resolves
/// straight, rotated, and stadium-capped strips in a single bounded pass.
async fn slab_below_limit(island: &Regions, limit_nm: i64) -> Option<bool> {
    yield_unit().await;
    let boundaries = island.boundaries().ok()?;
    let mut edges = Vec::new();
    let mut candidates: BinaryHeap<SlabCandidate> = BinaryHeap::new();
    let mut candidate_index = 0_usize;
    for boundary in &boundaries {
        yield_unit().await;
        for edge in GeomEdge::from_boundary_loop(&boundary.outer) {
            yield_unit().await;
            edges.push(edge);
            if let GeomEdge::Line(a, b) = edge {
                let d = sub(b, a);
                let len = hypot(d);
                if len > 1e-3 {
                    #[cfg(test)]
                    SLAB_CANDIDATE_STEPS.update(|n| n + 1);
                    candidates.push(SlabCandidate { len, index: candidate_index, normal: [-d[1] / len, d[0] / len] });
                    candidate_index += 1;
                }
            }
        }
    }
    release_boundaries(boundaries).await;
    if edges.is_empty() || candidates.is_empty() {
        return Some(false);
    }
    let mut dirs: Vec<[f64; 2]> = Vec::new();
    while dirs.len() < ISOLATED_SLAB_DIRS {
        yield_unit().await;
        let Some(cand) = candidates.pop() else { break };
        #[cfg(test)]
        SLAB_CANDIDATE_STEPS.update(|n| n + 1);
        if dirs.iter().all(|&prev| cross(prev, cand.normal).abs() > 1e-4) {
            dirs.push(cand.normal);
        }
    }
    let threshold = limit_nm as f64 - WIDTH_TOL_NM;
    for n in dirs {
        yield_unit().await;
        let mut min_p = f64::INFINITY;
        let mut max_p = f64::NEG_INFINITY;
        let neg_n = [-n[0], -n[1]];
        for &edge in &edges {
            yield_unit().await;
            match edge {
                GeomEdge::Line(a, b) => {
                    let pa = dot(a, n);
                    let pb = dot(b, n);
                    min_p = min_p.min(pa).min(pb);
                    max_p = max_p.max(pa).max(pb);
                }
                GeomEdge::Arc { center, radius, start_angle, sweep, start, end } => {
                    let ps = dot(start, n);
                    let pe = dot(end, n);
                    min_p = min_p.min(ps).min(pe);
                    max_p = max_p.max(ps).max(pe);
                    let pc = dot(center, n);
                    if arc_accepts(n, start_angle, sweep) {
                        max_p = max_p.max(pc + radius);
                    }
                    if arc_accepts(neg_n, start_angle, sweep) {
                        min_p = min_p.min(pc - radius);
                    }
                }
            }
        }
        if max_p - min_p < threshold {
            return Some(true);
        }
    }
    Some(false)
}

/// Transverse strip `{p + s*u + t*n : s in (0, len), |t| <= half_width}` restricting legal-disk
/// center witnesses strictly between two neck markers.
#[derive(Clone, Copy)]
struct StripDomain {
    p: [f64; 2],
    u: [f64; 2],
    len: f64,
    half_width: f64,
}

impl StripDomain {
    fn contains(self, pt: [f64; 2]) -> bool {
        let rel = sub(pt, self.p);
        let s = dot(rel, self.u);
        let t = cross(self.u, rel).abs();
        s > 1e-6 && s < self.len - 1e-6 && t <= self.half_width + 1e-6
    }
}

/// A legal disk suffices outside elbow pockets for isolated slivers, in the strip for coalescing,
/// or on the outgoing side with an unobstructed copper path for a direct neck.
#[derive(Clone, Copy)]
enum WitnessDomain<'a> {
    OutsideElbows(&'a [Elbow]),
    Strip(StripDomain),
    Shoulder { probe: &'a ShoulderProbe, boundaries: &'a [Boundary] },
}

impl WitnessDomain<'_> {
    fn contains(self, pt: [f64; 2]) -> bool {
        match self {
            Self::OutsideElbows(_) => true,
            Self::Strip(strip) => strip.contains(pt),
            Self::Shoulder { probe, .. } => dot(sub(pt, probe.end), probe.dir) > 1e-6,
        }
    }

    async fn visible(self, island: &Regions, pt: [f64; 2]) -> bool {
        match self {
            Self::Shoulder { probe, boundaries } => probe.connected(island, boundaries, probe.end, pt).await,
            Self::OutsideElbows(elbows) => {
                for elbow in elbows {
                    yield_unit().await;
                    if elbow.contains_point(pt) {
                        return false;
                    }
                }
                true
            }
            Self::Strip(_) => true,
        }
    }
}

/// Local pattern search around a near-limit medial-axis candidate to absorb sub-nanometre
/// eroded-core offset tolerance and land on the exact medial maximum of `island`
/// (6 dyadic step scales × 8 directions = at most 48 evaluations, yielding before each).
async fn refine_inscribed_center(island: &Regions, mut best_pt: [f64; 2], mut best_r: f64, required: f64, domain: WitnessDomain<'_>) -> Option<bool> {
    const DIRS: [[f64; 2]; 8] = [
        [1.0, 0.0],
        [-1.0, 0.0],
        [0.0, 1.0],
        [0.0, -1.0],
        [std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2],
        [-std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2],
        [std::f64::consts::FRAC_1_SQRT_2, -std::f64::consts::FRAC_1_SQRT_2],
        [-std::f64::consts::FRAC_1_SQRT_2, -std::f64::consts::FRAC_1_SQRT_2],
    ];
    for step in [2.0_f64, 1.0, 0.5, 0.25, 0.125, 0.0625] {
        let base = best_pt;
        for dir in DIRS {
            let cand = [base[0] + dir[0] * step, base[1] + dir[1] * step];
            if !domain.contains(cand) {
                continue;
            }
            yield_unit().await;
            let r = -island.signed_point_margin_nm(cand).ok().flatten()?;
            if r >= required && domain.visible(island, cand).await {
                return Some(true);
            }
            if r > best_r {
                best_r = r;
                best_pt = cand;
            }
        }
    }
    Some(false)
}

#[derive(Clone, Copy)]
enum MedialSiteKind {
    /// Infinite supporting line `n · p = d` (`|n| = 1`) with segment endpoints `(a, b)`.
    Line { a: [f64; 2], b: [f64; 2], n: [f64; 2], d: f64 },
    /// Supporting circle `(center, radius)` of a circular arc, or a boundary vertex (`radius == 0`).
    Circle { center: [f64; 2], radius: f64, arc_span: Option<(f64, f64)> },
}

#[derive(Clone, Copy)]
struct MedialSite {
    kind: MedialSiteKind,
    bounds: [f64; 4],
}

#[derive(Clone, Copy)]
struct SweepEntry {
    min_x: f64,
    index: usize,
}

impl PartialEq for SweepEntry {
    fn eq(&self, other: &Self) -> bool {
        self.min_x.to_bits() == other.min_x.to_bits() && self.index == other.index
    }
}

impl Eq for SweepEntry {}

impl PartialOrd for SweepEntry {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for SweepEntry {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        // Min-heap by `min_x`, deterministic tie-break by `index`.
        other.min_x.total_cmp(&self.min_x).then_with(|| other.index.cmp(&self.index))
    }
}

struct MedialProbeCtx<'a> {
    island: &'a Regions,
    required: f64,
    min_r: f64,
    max_r: f64,
    bounds: [f64; 4],
    domain: WitnessDomain<'a>,
}

fn edge_bounds_nm(edge: GeomEdge) -> [f64; 4] {
    match edge {
        GeomEdge::Line(a, b) => [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])],
        GeomEdge::Arc { center, radius, start_angle, sweep, start, end } => {
            let mut min_x = start[0].min(end[0]);
            let mut min_y = start[1].min(end[1]);
            let mut max_x = start[0].max(end[0]);
            let mut max_y = start[1].max(end[1]);
            if arc_accepts([1.0, 0.0], start_angle, sweep) {
                max_x = max_x.max(center[0] + radius);
            }
            if arc_accepts([-1.0, 0.0], start_angle, sweep) {
                min_x = min_x.min(center[0] - radius);
            }
            if arc_accepts([0.0, 1.0], start_angle, sweep) {
                max_y = max_y.max(center[1] + radius);
            }
            if arc_accepts([0.0, -1.0], start_angle, sweep) {
                min_y = min_y.min(center[1] - radius);
            }
            [min_x, min_y, max_x, max_y]
        }
    }
}

fn solve_quadratic(a: f64, b: f64, c: f64, out: &mut [f64; 2]) -> usize {
    if a.abs() <= 1e-12 {
        if b.abs() <= 1e-12 {
            return 0;
        }
        out[0] = -c / b;
        return 1;
    }
    let disc = b * b - 4.0 * a * c;
    let tol = 1e-9 * (b * b).max(1.0);
    if disc < -tol {
        return 0;
    }
    let root = disc.max(0.0).sqrt();
    let inv = 0.5 / a;
    out[0] = (-b - root) * inv;
    out[1] = (-b + root) * inv;
    2
}

/// Exact 2-site medial-axis maxima (parallel line-line overlap midpoint, circle-line,
/// and circle-circle including concentric arcs and circle-vertex pairs).
fn medial_pair_candidates(s1: MedialSiteKind, s2: MedialSiteKind, out: &mut Vec<([f64; 2], f64)>) {
    out.clear();
    match (s1, s2) {
        (MedialSiteKind::Line { a: a1, b: b1, n: n1, d: d1 }, MedialSiteKind::Line { a: a2, b: b2, n: n2, d: d2 }) => {
            if cross(n1, n2).abs() > 1e-6 {
                return;
            }
            let d2 = if dot(n1, n2) < 0.0 { -d2 } else { d2 };
            let r = (d1 - d2).abs() * 0.5;
            let mid_d = (d1 + d2) * 0.5;
            let u = [-n1[1], n1[0]];
            let t1a = dot(u, a1);
            let t1b = dot(u, b1);
            let t2a = dot(u, a2);
            let t2b = dot(u, b2);
            let lo = t1a.min(t1b).max(t2a.min(t2b));
            let hi = t1a.max(t1b).min(t2a.max(t2b));
            if hi >= lo {
                let t = 0.5 * (lo + hi);
                out.push(([n1[0] * mid_d + u[0] * t, n1[1] * mid_d + u[1] * t], r));
            }
        }
        (MedialSiteKind::Circle { center, radius, .. }, MedialSiteKind::Line { n, d, .. })
        | (MedialSiteKind::Line { n, d, .. }, MedialSiteKind::Circle { center, radius, .. }) => {
            if radius <= 0.0 {
                return;
            }
            let sd = dot(n, center) - d;
            let q = [center[0] - n[0] * sd, center[1] - n[1] * sd];
            for sign in [-1.0_f64, 1.0_f64] {
                let c_pt = [center[0] + n[0] * (sign * radius), center[1] + n[1] * (sign * radius)];
                let mid = [(q[0] + c_pt[0]) * 0.5, (q[1] + c_pt[1]) * 0.5];
                out.push((mid, (sd + sign * radius).abs() * 0.5));
            }
        }
        (MedialSiteKind::Circle { center: c1, radius: r1, arc_span: span1 }, MedialSiteKind::Circle { center: c2, radius: r2, arc_span: span2 }) => {
            if r1 <= 0.0 && r2 <= 0.0 {
                return;
            }
            let v = sub(c2, c1);
            let d = hypot(v);
            if d <= 1e-6 {
                if r1 > 0.0
                    && r2 > 0.0
                    && let (Some((s1, w1)), Some((s2, w2))) = (span1, span2)
                    && let Some(mid_angle) = concentric_arc_overlap_midpoint(s1, w1, s2, w2)
                {
                    let r_mid = 0.5 * (r1 + r2);
                    let pt = [c1[0] + r_mid * mid_angle.cos(), c1[1] + r_mid * mid_angle.sin()];
                    out.push((pt, 0.5 * (r1 - r2).abs()));
                }
                return;
            }
            let u = [v[0] / d, v[1] / d];
            let s1_list: &[f64] = if r1 > 0.0 { &[-1.0, 1.0] } else { &[0.0] };
            let s2_list: &[f64] = if r2 > 0.0 { &[-1.0, 1.0] } else { &[0.0] };
            for &sg1 in s1_list {
                let q1 = [c1[0] + u[0] * (sg1 * r1), c1[1] + u[1] * (sg1 * r1)];
                for &sg2 in s2_list {
                    let q2 = [c2[0] + u[0] * (sg2 * r2), c2[1] + u[1] * (sg2 * r2)];
                    out.push(([(q1[0] + q2[0]) * 0.5, (q1[1] + q2[1]) * 0.5], dist(q1, q2) * 0.5));
                }
            }
        }
    }
}

/// Exact 3-line Voronoi vertices (incenter and excenters, including 2 parallel + 1 crossing).
fn medial_lll(n1: [f64; 2], d1: f64, n2: [f64; 2], d2: f64, n3: [f64; 2], d3: f64, out: &mut Vec<([f64; 2], f64)>) {
    for (s1, s2, s3) in [(1.0, 1.0, 1.0), (1.0, 1.0, -1.0), (1.0, -1.0, 1.0), (-1.0, 1.0, 1.0)] {
        // Solve [n1.x, n1.y, -s1; n2.x, n2.y, -s2; n3.x, n3.y, -s3] * [x, y, r]^T = [d1, d2, d3]^T.
        let det = n1[0] * (n2[1] * (-s3) - (-s2) * n3[1]) - n1[1] * (n2[0] * (-s3) - (-s2) * n3[0]) + (-s1) * (n2[0] * n3[1] - n2[1] * n3[0]);
        if det.abs() <= 1e-12 {
            continue;
        }
        let dx = d1 * (n2[1] * (-s3) - (-s2) * n3[1]) - n1[1] * (d2 * (-s3) - (-s2) * d3) + (-s1) * (d2 * n3[1] - n2[1] * d3);
        let dy = n1[0] * (d2 * (-s3) - (-s2) * d3) - d1 * (n2[0] * (-s3) - (-s2) * n3[0]) + (-s1) * (n2[0] * d3 - d2 * n3[0]);
        let dr = n1[0] * (n2[1] * d3 - d2 * n3[1]) - n1[1] * (n2[0] * d3 - d2 * n3[0]) + d1 * (n2[0] * n3[1] - n2[1] * n3[0]);
        out.push(([dx / det, dy / det], (dr / det).abs()));
    }
}

/// Exact 2-line + 1-circle (or vertex when `radius == 0`) Voronoi vertices.
fn medial_llc(n1: [f64; 2], d1: f64, n2: [f64; 2], d2: f64, c: [f64; 2], radius: f64, out: &mut Vec<([f64; 2], f64)>) {
    let mut bisectors: [([f64; 2], [f64; 2], f64, f64); 2] = [([0.0; 2], [0.0; 2], 0.0, 0.0); 2];
    let mut nb = 0_usize;
    let cr = cross(n1, n2);
    if cr.abs() <= 1e-8 {
        let d2a = if dot(n1, n2) < 0.0 { -d2 } else { d2 };
        let u = [-n1[1], n1[0]];
        let mid_d = 0.5 * (d1 + d2a);
        let t_c = dot(u, c);
        let o = [n1[0] * mid_d + u[0] * t_c, n1[1] * mid_d + u[1] * t_c];
        bisectors[0] = (o, u, 0.5 * (d1 - d2a).abs(), 0.0);
        nb = 1;
    } else {
        let o = [(d1 * n2[1] - n1[1] * d2) / cr, (n1[0] * d2 - d1 * n2[0]) / cr];
        for sign in [-1.0_f64, 1.0_f64] {
            let m = [n1[0] - sign * n2[0], n1[1] - sign * n2[1]];
            let m_len = hypot(m);
            if m_len <= 1e-12 {
                continue;
            }
            let u = [-m[1] / m_len, m[0] / m_len];
            let b = dot(n1, u).abs();
            bisectors[nb] = (o, u, 0.0, b);
            nb += 1;
        }
    }
    let sc_list: &[f64] = if radius > 0.0 { &[1.0, -1.0] } else { &[1.0] };
    let mut roots = [0.0_f64; 2];
    for &(o, u, a0, b0) in &bisectors[..nb] {
        let w = sub(o, c);
        let wu = dot(w, u);
        let ww = dot(w, w);
        let b_signs: &[f64] = if b0 > 1e-12 { &[b0, -b0] } else { &[0.0] };
        for &b in b_signs {
            for &sc in sc_list {
                let k = a0 + sc * radius;
                let qa = 1.0 - b * b;
                let qb = 2.0 * (wu - b * k);
                let qc = ww - k * k;
                let n_roots = solve_quadratic(qa, qb, qc, &mut roots);
                for &t in &roots[..n_roots] {
                    let r = a0 + b * t;
                    if r >= -1e-9 {
                        out.push(([o[0] + u[0] * t, o[1] + u[1] * t], r.max(0.0)));
                    }
                }
            }
        }
    }
}

/// Exact 1-line + 2-circle (or vertex) Voronoi vertices.
fn medial_lcc(n: [f64; 2], d: f64, c1: [f64; 2], r1: f64, c2: [f64; 2], r2: f64, out: &mut Vec<([f64; 2], f64)>) {
    let u = [-n[1], n[0]];
    let tc1 = dot(u, c1);
    let o = [n[0] * d + u[0] * tc1, n[1] * d + u[1] * tc1];
    let x2 = dot(sub(c2, o), u);
    let s1_list: &[f64] = if r1 > 0.0 { &[1.0, -1.0] } else { &[1.0] };
    let s2_list: &[f64] = if r2 > 0.0 { &[1.0, -1.0] } else { &[1.0] };
    let mut roots = [0.0_f64; 2];
    for &s_line in &[1.0_f64, -1.0_f64] {
        let nc = [n[0] * s_line, n[1] * s_line];
        let y1 = dot(sub(c1, o), nc);
        let y2 = dot(sub(c2, o), nc);
        let c1_const = y1 * y1 - r1 * r1;
        let gamma = x2 * x2 + y2 * y2 - r2 * r2 - c1_const;
        let alpha = -2.0 * x2;
        for &s1 in s1_list {
            let k1 = y1 + s1 * r1;
            for &s2 in s2_list {
                let k2 = y2 + s2 * r2;
                let beta = 2.0 * (k1 - k2);
                if beta.abs() >= alpha.abs() && beta.abs() > 1e-12 {
                    // y = -(alpha * x + gamma) / beta
                    let qa = 1.0;
                    let qb = 2.0 * k1 * alpha / beta;
                    let qc = 2.0 * k1 * gamma / beta + c1_const;
                    let n_roots = solve_quadratic(qa, qb, qc, &mut roots);
                    for &x in &roots[..n_roots] {
                        let y = -(alpha * x + gamma) / beta;
                        if y >= -1e-9 {
                            out.push(([o[0] + u[0] * x + nc[0] * y, o[1] + u[1] * x + nc[1] * y], y.max(0.0)));
                        }
                    }
                } else if alpha.abs() > 1e-12 {
                    // x = -(beta * y + gamma) / alpha
                    let ba = beta / alpha;
                    let ga = gamma / alpha;
                    let qa = ba * ba;
                    let qb = 2.0 * (ba * ga - k1);
                    let qc = ga * ga + c1_const;
                    let n_roots = solve_quadratic(qa, qb, qc, &mut roots);
                    for &y in &roots[..n_roots] {
                        if y >= -1e-9 {
                            let x = -(beta * y + gamma) / alpha;
                            out.push(([o[0] + u[0] * x + nc[0] * y, o[1] + u[1] * x + nc[1] * y], y.max(0.0)));
                        }
                    }
                }
            }
        }
    }
}

/// Exact 3-circle (Apollonius, including vertices with `radius == 0`) Voronoi vertices.
fn medial_ccc(c1: [f64; 2], r1: f64, c2: [f64; 2], r2: f64, c3: [f64; 2], r3: f64, out: &mut Vec<([f64; 2], f64)>) {
    let p2 = sub(c2, c1);
    let p3 = sub(c3, c1);
    let det = 4.0 * (p2[0] * p3[1] - p2[1] * p3[0]);
    let s1_list: &[f64] = if r1 > 0.0 { &[1.0, -1.0] } else { &[1.0] };
    let s2_list: &[f64] = if r2 > 0.0 { &[1.0, -1.0] } else { &[1.0] };
    let s3_list: &[f64] = if r3 > 0.0 { &[1.0, -1.0] } else { &[1.0] };
    let e2_const = dot(p2, p2) + r1 * r1 - r2 * r2;
    let e3_const = dot(p3, p3) + r1 * r1 - r3 * r3;
    let mut roots = [0.0_f64; 2];
    if det.abs() <= 1e-12 {
        // Collinear circle centers: solve 2×2 linear system in `(x_along, r)` then `y_perp`.
        let v = if hypot(p2) >= hypot(p3) { p2 } else { p3 };
        let v_len = hypot(v);
        if v_len <= 1e-9 {
            return;
        }
        let u = [v[0] / v_len, v[1] / v_len];
        let w = [-u[1], u[0]];
        let u2 = dot(p2, u);
        let u3 = dot(p3, u);
        for &s1 in s1_list {
            for &s2 in s2_list {
                let m2 = 2.0 * (s2 * r2 - s1 * r1);
                for &s3 in s3_list {
                    let m3 = 2.0 * (s3 * r3 - s1 * r1);
                    let cdet = 2.0 * u2 * m3 - m2 * 2.0 * u3;
                    if cdet.abs() <= 1e-12 {
                        continue;
                    }
                    let x = (e2_const * m3 - m2 * e3_const) / cdet;
                    let r = (2.0 * u2 * e3_const - e2_const * 2.0 * u3) / cdet;
                    if r < -1e-9 {
                        continue;
                    }
                    let rad1 = r + s1 * r1;
                    let y_sq = rad1 * rad1 - x * x;
                    if y_sq < -1e-6 * (rad1 * rad1).max(1.0) {
                        continue;
                    }
                    let y = y_sq.max(0.0).sqrt();
                    let r_out = r.max(0.0);
                    out.push(([c1[0] + u[0] * x + w[0] * y, c1[1] + u[1] * x + w[1] * y], r_out));
                    if y > 1e-9 {
                        out.push(([c1[0] + u[0] * x - w[0] * y, c1[1] + u[1] * x - w[1] * y], r_out));
                    }
                }
            }
        }
        return;
    }
    let inv_det = 1.0 / det;
    let ax = (e2_const * (2.0 * p3[1]) - (2.0 * p2[1]) * e3_const) * inv_det;
    let ay = ((2.0 * p2[0]) * e3_const - e2_const * (2.0 * p3[0])) * inv_det;
    for &s1 in s1_list {
        for &s2 in s2_list {
            let f2 = 2.0 * (s1 * r1 - s2 * r2);
            for &s3 in s3_list {
                let f3 = 2.0 * (s1 * r1 - s3 * r3);
                let bx = (f2 * (2.0 * p3[1]) - (2.0 * p2[1]) * f3) * inv_det;
                let by = ((2.0 * p2[0]) * f3 - f2 * (2.0 * p3[0])) * inv_det;
                let qa = bx * bx + by * by - 1.0;
                let qb = 2.0 * (ax * bx + ay * by - s1 * r1);
                let qc = ax * ax + ay * ay - r1 * r1;
                let n_roots = solve_quadratic(qa, qb, qc, &mut roots);
                for &r in &roots[..n_roots] {
                    if r >= -1e-9 {
                        out.push(([c1[0] + ax + bx * r, c1[1] + ay + by * r], r.max(0.0)));
                    }
                }
            }
        }
    }
}

/// Exact 3-site Voronoi vertices over any triple of line, arc, or vertex sites.
fn medial_triple_candidates(s1: MedialSiteKind, s2: MedialSiteKind, s3: MedialSiteKind, out: &mut Vec<([f64; 2], f64)>) {
    out.clear();
    let mut lines: [([f64; 2], f64); 3] = [([0.0; 2], 0.0); 3];
    let mut circles: [([f64; 2], f64); 3] = [([0.0; 2], 0.0); 3];
    let mut nl = 0_usize;
    let mut nc = 0_usize;
    for s in [s1, s2, s3] {
        match s {
            MedialSiteKind::Line { n, d, .. } => {
                lines[nl] = (n, d);
                nl += 1;
            }
            MedialSiteKind::Circle { center, radius, .. } => {
                circles[nc] = (center, radius);
                nc += 1;
            }
        }
    }
    match (nl, nc) {
        (3, 0) => medial_lll(lines[0].0, lines[0].1, lines[1].0, lines[1].1, lines[2].0, lines[2].1, out),
        (2, 1) => medial_llc(lines[0].0, lines[0].1, lines[1].0, lines[1].1, circles[0].0, circles[0].1, out),
        (1, 2) => medial_lcc(lines[0].0, lines[0].1, circles[0].0, circles[0].1, circles[1].0, circles[1].1, out),
        (0, 3) => medial_ccc(circles[0].0, circles[0].1, circles[1].0, circles[1].1, circles[2].0, circles[2].1, out),
        _ => {}
    }
}

/// Record a near-limit point on a 1 nm integer grid, checking only its 3×3 neighborhood
/// (at most 9 ordered-set lookups) so deduplication never scans linearly over prior points.
fn mark_near_limit(refined: &mut BTreeSet<(i64, i64)>, pt: [f64; 2]) -> bool {
    let gx = pt[0].round() as i64;
    let gy = pt[1].round() as i64;
    for dx in -1_i64..=1 {
        for dy in -1_i64..=1 {
            if refined.contains(&(gx.saturating_add(dx), gy.saturating_add(dy))) {
                return false;
            }
        }
    }
    refined.insert((gx, gy));
    true
}

async fn probe_medial_candidate(ctx: &MedialProbeCtx<'_>, pt: [f64; 2], r_solved: f64, refined: &mut BTreeSet<(i64, i64)>) -> Option<bool> {
    if !pt[0].is_finite() || !pt[1].is_finite() || !r_solved.is_finite() {
        return Some(false);
    }
    if r_solved < ctx.min_r || r_solved > ctx.max_r || !point_in_bounds(pt, ctx.bounds, 1.0) {
        return Some(false);
    }
    probe_center(ctx, pt, refined).await
}

/// Validate interior and solved centers on the original copper, not just its offset.
/// A hidden legal disk is not a witness; keep searching for a visible one.
async fn probe_center(ctx: &MedialProbeCtx<'_>, pt: [f64; 2], refined: &mut BTreeSet<(i64, i64)>) -> Option<bool> {
    if !ctx.domain.contains(pt) {
        return Some(false);
    }
    yield_unit().await;
    let r_island = -ctx.island.signed_point_margin_nm(pt).ok().flatten()?;
    if r_island >= ctx.required {
        return Some(ctx.domain.visible(ctx.island, pt).await);
    }
    if r_island >= ctx.required - 2.0 && mark_near_limit(refined, pt) {
        return refine_inscribed_center(ctx.island, pt, r_island, ctx.required, ctx.domain).await;
    }
    Some(false)
}

/// Search the eroded core for a disk witness. Release neighbor rows and refinement
/// keys cooperatively even if a probe succeeds or the kernel returns an error.
async fn medial_axis_witness_in_domain(
    island: &Regions,
    core: &Regions,
    required: f64,
    delta: f64,
    max_core_r: f64,
    domain: WitnessDomain<'_>,
) -> Option<bool> {
    yield_unit().await;
    let core_bounds = core.bounds_nm()?;
    let ctx = MedialProbeCtx { island, required, min_r: (delta - 1.0).max(0.0), max_r: max_core_r + 1.0, bounds: core_bounds, domain };
    let mut refined = BTreeSet::new();
    let mut higher_neighbors = Vec::new();
    let result = probe_core(&ctx, core, &mut refined, &mut higher_neighbors).await;
    while !higher_neighbors.is_empty() {
        yield_unit().await;
        higher_neighbors.pop();
    }
    while !refined.is_empty() {
        yield_unit().await;
        refined.pop_first();
    }
    result
}

async fn probe_core(
    ctx: &MedialProbeCtx<'_>,
    core: &Regions,
    refined: &mut BTreeSet<(i64, i64)>,
    higher_neighbors: &mut Vec<Vec<usize>>,
) -> Option<bool> {
    // 0-site check: interior point of each connected core component.
    yield_unit().await;
    for part in core.islands() {
        yield_unit().await;
        if let Some(pt) = interior_point(&part).await
            && probe_center(ctx, pt, refined).await?
        {
            return Some(true);
        }
    }

    // Extract all line, arc, and vertex sites from outer and hole boundaries of `core`.
    yield_unit().await;
    let boundaries = core.boundaries().ok()?;
    let mut sites: Vec<MedialSite> = Vec::new();
    for boundary in &boundaries {
        yield_unit().await;
        for lp in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            yield_unit().await;
            for edge in GeomEdge::from_boundary_loop(lp) {
                yield_unit().await;
                let v = edge.start();
                sites.push(MedialSite { kind: MedialSiteKind::Circle { center: v, radius: 0.0, arc_span: None }, bounds: [v[0], v[1], v[0], v[1]] });
                match edge {
                    GeomEdge::Line(a, b) => {
                        let d_vec = sub(b, a);
                        let len = hypot(d_vec);
                        if len > 1e-6 {
                            let n = [-d_vec[1] / len, d_vec[0] / len];
                            sites.push(MedialSite { kind: MedialSiteKind::Line { a, b, n, d: dot(n, a) }, bounds: edge_bounds_nm(edge) });
                        }
                    }
                    GeomEdge::Arc { center, radius, start_angle, sweep, .. } => {
                        if radius > 1e-6 {
                            sites.push(MedialSite {
                                kind: MedialSiteKind::Circle { center, radius, arc_span: Some((start_angle, sweep)) },
                                bounds: edge_bounds_nm(edge),
                            });
                        }
                    }
                }
            }
        }
    }
    release_boundaries(boundaries).await;

    // 1-site check: centers of circular arcs.
    for site in &sites {
        yield_unit().await;
        if let MedialSiteKind::Circle { center, radius, .. } = site.kind
            && radius > 0.0
            && probe_medial_candidate(ctx, center, radius, refined).await?
        {
            return Some(true);
        }
    }

    // Two sites tangent to the same disk can be at most a diameter apart.
    let neighbor_reach = 2.0 * ctx.max_r;
    let mut sweep: BinaryHeap<SweepEntry> = BinaryHeap::new();
    for (index, site) in sites.iter().enumerate() {
        yield_unit().await;
        higher_neighbors.push(Vec::new());
        sweep.push(SweepEntry { min_x: site.bounds[0], index });
    }
    let mut active: Vec<usize> = Vec::new();
    loop {
        yield_unit().await;
        let Some(SweepEntry { min_x, index }) = sweep.pop() else { break };
        let mut pos = 0_usize;
        while pos < active.len() {
            yield_unit().await;
            let other = active[pos];
            if sites[other].bounds[2] < min_x - neighbor_reach {
                active.swap_remove(pos);
                continue;
            }
            if boxes_within(sites[index].bounds, sites[other].bounds, neighbor_reach) {
                let (lo, hi) = if index < other { (index, other) } else { (other, index) };
                higher_neighbors[lo].push(hi);
            }
            pos += 1;
        }
        active.push(index);
    }

    let mut cands: Vec<([f64; 2], f64)> = Vec::new();

    // Yield even for empty rows: sparse cores may have long runs of them.
    for (site_i, nbrs) in sites.iter().zip(higher_neighbors.iter()) {
        yield_unit().await;
        for &j in nbrs {
            yield_unit().await;
            medial_pair_candidates(site_i.kind, sites[j].kind, &mut cands);
            for &(pt, r_solved) in &cands {
                if probe_medial_candidate(ctx, pt, r_solved, refined).await? {
                    return Some(true);
                }
            }
        }
    }

    // For each lowest index i, try unordered pairs of its higher neighbors.
    for (site_i, nbrs) in sites.iter().zip(higher_neighbors.iter()) {
        yield_unit().await;
        for (a, &j) in nbrs.iter().enumerate() {
            yield_unit().await;
            for &k in &nbrs[(a + 1)..] {
                yield_unit().await;
                if !boxes_within(sites[j].bounds, sites[k].bounds, neighbor_reach) {
                    continue;
                }
                medial_triple_candidates(site_i.kind, sites[j].kind, sites[k].kind, &mut cands);
                for &(pt, r_solved) in &cands {
                    if probe_medial_candidate(ctx, pt, r_solved, refined).await? {
                        return Some(true);
                    }
                }
            }
        }
    }

    Some(false)
}

/// Search for legal disks outside elbow pockets, or resolve an inconclusive spatial search.
/// Generate medial candidates from a smaller erosion and test them on the original copper.
/// An empty upper erosion narrows the radius range for the search.
async fn isolated_fallback_below_limit(island: &Regions, required: f64, elbows: &[Elbow]) -> Option<bool> {
    let Some((core, r_core)) = legal_disk_center_core(island, required).await else { return Some(true) };
    let core = without_elbow_cores(core, r_core, ElbowFilter::All(elbows)).await?;
    if core.is_empty() {
        return Some(true);
    }
    // Near equality the smaller erosion may still connect a bend to its arms.
    // Test individual disk centers too, not just disconnected erosion cores.
    let domain = WitnessDomain::OutsideElbows(elbows);
    let r_hi = (required + CORE_EROSION_MARGIN_NM).ceil() as i64;
    let mut hi_empty = false;
    yield_unit().await;
    if let Ok(eroded) = island.offset_line_arc(-r_hi)
        && let Some(upper) = without_elbow_cores(eroded, r_hi, ElbowFilter::All(elbows)).await
    {
        hi_empty = upper.is_empty();
        yield_unit().await;
        for part in upper.islands() {
            yield_unit().await;
            if let Some(pt) = interior_point(&part).await {
                yield_unit().await;
                if -island.signed_point_margin_nm(pt).ok().flatten()? >= required && domain.visible(island, pt).await {
                    return Some(false);
                }
            }
        }
    }
    let delta = (required - r_core as f64).max(0.0);
    let max_core_r = if hi_empty {
        (r_hi - r_core).max(1) as f64 + 1.0
    } else {
        yield_unit().await;
        let b = core.bounds_nm()?;
        (b[2] - b[0]).hypot(b[3] - b[1]) * 0.5
    };
    let found_witness = medial_axis_witness_in_domain(island, &core, required, delta, max_core_r, domain).await?;
    Some(!found_witness)
}

/// An eroded core can collapse to a point or split before the final integer offset.
/// Check the whole island, not just the component containing the initial sample.
/// First test exact directional slab widths along straight-edge normals (catching rotated
/// strips immediately), then run a strictly bounded best-first branch-and-bound search
/// (at most `ISOLATED_SEARCH_CAP` splits, using 1-Lipschitz clearance bounds), falling back
/// to [`isolated_fallback_below_limit`] if unresolved cells remain at the split cap.
async fn isolated_below_limit(island: &Regions, limit_nm: i64, elbows: &[Elbow]) -> Option<bool> {
    if slab_below_limit(island, limit_nm).await? {
        return Some(true);
    }
    let required = (limit_nm as f64 - WIDTH_TOL_NM) * 0.5;
    // A spatial search can stop at the widened disk in a bend. Search the
    // filtered center domain directly when a sub-limit elbow is present.
    if !elbows.is_empty() {
        return isolated_fallback_below_limit(island, required, elbows).await;
    }
    yield_unit().await;
    let [x0, y0, x1, y1] = island.bounds_nm()?;
    // A qualifying disk must fit entirely inside the island's bounding box.
    let root = [x0 + required, y0 + required, x1 - required, y1 - required];
    if root[0] > root[2] || root[1] > root[3] {
        return Some(true);
    }
    let eval = |radius: f64, rect: [f64; 4]| {
        let reach = (rect[2] - rect[0]).hypot(rect[3] - rect[1]) * 0.5;
        (radius, reach, radius + reach)
    };
    yield_unit().await;
    let root_center = [(root[0] + root[2]) * 0.5, (root[1] + root[3]) * 0.5];
    let (radius, reach, upper) = eval(-island.signed_point_margin_nm(root_center).ok().flatten()?, root);
    if upper < required {
        return Some(true);
    }
    if radius >= required || reach <= 0.001 {
        return Some(false);
    }
    let mut heap = BinaryHeap::new();
    heap.push(SearchCell { upper, rect: root });
    for _ in 0..ISOLATED_SEARCH_CAP {
        let Some(SearchCell { rect: [left, bottom, right, top], .. }) = heap.pop() else {
            return Some(true);
        };
        let dx = right - left;
        let dy = top - bottom;
        let x = (left + right) * 0.5;
        let y = (bottom + top) * 0.5;
        let children = if dx >= dy && left < x && x < right {
            [[left, bottom, x, top], [x, bottom, right, top]]
        } else if bottom < y && y < top {
            [[left, bottom, right, y], [left, y, right, top]]
        } else {
            return Some(false);
        };
        for child in children {
            yield_unit().await;
            let center = [(child[0] + child[2]) * 0.5, (child[1] + child[3]) * 0.5];
            let (radius, reach, upper) = eval(-island.signed_point_margin_nm(center).ok().flatten()?, child);
            if upper < required {
                continue;
            }
            if radius >= required || reach <= 0.001 {
                return Some(false);
            }
            heap.push(SearchCell { upper, rect: child });
        }
    }
    if heap.is_empty() {
        return Some(true);
    }
    isolated_fallback_below_limit(island, required, elbows).await
}

#[derive(Clone, Copy)]
struct SliverSection {
    width: f64,
    len: f64,
    mid: [f64; 2],
    at: Point,
}

impl SliverSection {
    fn better_than(self, best: Self) -> bool {
        const WIDTH_TIE_NM: f64 = 0.05;
        const LEN_TIE_NM: f64 = 1e-4;
        if self.width + WIDTH_TIE_NM < best.width {
            return true;
        }
        if self.width > best.width + WIDTH_TIE_NM {
            return false;
        }
        if self.len > best.len + LEN_TIE_NM {
            return true;
        }
        if self.len + LEN_TIE_NM < best.len {
            return false;
        }
        (f64_order_key(self.mid[0]), f64_order_key(self.mid[1])) < (f64_order_key(best.mid[0]), f64_order_key(best.mid[1]))
    }
}

#[derive(Clone, Copy)]
struct SliverContext<'a> {
    parent: &'a Regions,
    target: &'a Regions,
    opened: Option<&'a Regions>,
    limit_nm: i64,
}

/// Validate a physical cross-section between opposing copper walls `p1` and `p2` against
/// the finished copper `parent` and `target`.
async fn validate_sliver_section(ctx: SliverContext<'_>, p1: [f64; 2], p2: [f64; 2], gap_width: f64, run_len: f64) -> Option<SliverSection> {
    if gap_width <= WIDTH_TOL_NM || gap_width + WIDTH_TOL_NM >= ctx.limit_nm as f64 {
        return None;
    }
    let mid = [(p1[0] + p2[0]) * 0.5, (p1[1] + p2[1]) * 0.5];
    let at = point_round(mid);
    let marker = [at.x_nm as f64, at.y_nm as f64];
    for copper in [ctx.target, ctx.parent] {
        yield_unit().await;
        if copper.signed_point_margin_nm(marker).ok().flatten()? >= 0.0 {
            return None;
        }
    }
    if let Some(opened) = ctx.opened {
        yield_unit().await;
        if opened.signed_point_margin_nm(marker).ok().flatten().is_some_and(|m| m < -CONTACT_TOL_NM) {
            return None;
        }
        yield_unit().await;
        if ctx.target.signed_point_margin_nm(mid).ok().flatten()? >= 0.0 {
            return None;
        }
        // Ignore pairs that use the artificial opening seam rather than physical copper walls.
        for pt in [p1, p2] {
            yield_unit().await;
            if ctx.parent.signed_point_margin_nm(pt).ok().flatten()?.abs() > 1.0 {
                return None;
            }
        }
    }
    yield_unit().await;
    let clearance = -ctx.parent.signed_point_margin_nm(mid).ok().flatten()?;
    let actual_width = 2.0 * clearance;
    if actual_width <= WIDTH_TOL_NM || actual_width + WIDTH_TOL_NM >= ctx.limit_nm as f64 {
        return None;
    }
    // Require the full inscribed disk between the opposed walls to fit in finished copper
    // so short end-wall overlaps and corner truncations are skipped.
    if clearance + 0.05 < gap_width * 0.5 {
        return None;
    }
    Some(SliverSection { width: actual_width, len: run_len, mid, at })
}

/// Find the narrowest validated physical cross-section between opposed parallel lines or
/// concentric arcs on `target` (breaking ties toward longer runs and deterministic coordinates).
async fn sliver_wall_section(ctx: SliverContext<'_>) -> Option<(f64, Point)> {
    yield_unit().await;
    let boundaries = ctx.target.boundaries().ok()?;
    let mut lines: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let mut arcs: Vec<ArcEdge> = Vec::new();
    let arc_joins = |a: ArcEdge, b: ArcEdge| {
        a.sweep.signum() == b.sweep.signum()
            && (a.sweep + b.sweep).abs() <= TAU + 1e-9
            && dist(a.center, b.center) <= 1e-4
            && (a.radius - b.radius).abs() <= 1e-4
            && (a.start_angle + a.sweep - b.start_angle).sin().abs() < 1e-9
            && (a.start_angle + a.sweep - b.start_angle).cos() > 0.0
    };
    for boundary in &boundaries {
        yield_unit().await;
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            yield_unit().await;
            let mut loop_lines: Vec<([f64; 2], [f64; 2])> = Vec::new();
            let first_arc = arcs.len();
            for edge in GeomEdge::from_boundary_loop(edges) {
                yield_unit().await;
                match edge {
                    GeomEdge::Line(a, b) if dist(a, b) > 1e-9 => {
                        if let Some(last_line) = loop_lines.last_mut()
                            && collinear_continue(*last_line, (a, b))
                        {
                            last_line.1 = b;
                        } else {
                            loop_lines.push((a, b));
                        }
                    }
                    GeomEdge::Arc { center, radius, start_angle, sweep, .. } if radius > 1e-9 && sweep.abs() > 1e-9 => {
                        let arc = ArcEdge { center, radius, start_angle, sweep };
                        if let Some(last) = arcs[first_arc..].last_mut()
                            && arc_joins(*last, arc)
                        {
                            last.sweep += sweep;
                        } else {
                            arcs.push(arc);
                        }
                    }
                    _ => {}
                }
            }
            if matches!(loop_lines.as_slice(), [first, .., last] if collinear_continue(*last, *first))
                && let Some(tail) = loop_lines.pop()
                && let Some(first) = loop_lines.first_mut()
            {
                first.0 = tail.0;
            }
            if arcs.len() > first_arc + 1
                && arc_joins(arcs[arcs.len() - 1], arcs[first_arc])
                && let Some(last) = arcs.pop()
            {
                arcs[first_arc].start_angle = last.start_angle;
                arcs[first_arc].sweep += last.sweep;
            }
            for seg in loop_lines {
                yield_unit().await;
                lines.push(seg);
            }
        }
    }
    release_boundaries(boundaries).await;

    let mut best: Option<SliverSection> = None;
    for i in 0..lines.len() {
        yield_unit().await;
        let (a, b) = lines[i];
        let ab = sub(b, a);
        let len = hypot(ab);
        if len <= 1e-9 {
            continue;
        }
        let u = [ab[0] / len, ab[1] / len];
        for &(c, d) in &lines[i + 1..] {
            yield_unit().await;
            let cd = sub(d, c);
            let cd_len = hypot(cd);
            let sin_theta = if cd_len > 1e-9 { cross(ab, cd).abs() / (len * cd_len) } else { f64::INFINITY };
            if cd_len <= 1e-9 || dot(ab, cd) >= 0.0 || sin_theta > 1e-6 {
                continue;
            }
            let lo = dot(sub(d, a), u).max(0.0);
            let hi = dot(sub(c, a), u).min(len);
            let run_len = hi - lo;
            if run_len <= 1e-4 || run_len * sin_theta > 0.05 {
                continue;
            }
            let t_mid = (lo + hi) * 0.5;
            let p1 = [a[0] + u[0] * t_mid, a[1] + u[1] * t_mid];
            let p2 = point_to_segment(p1, c, d);
            let delta = sub(p2, p1);
            let gap_width = hypot(delta);
            if cross(u, delta) <= WIDTH_TOL_NM || dot(u, delta).abs() > gap_width * sin_theta + 0.5 {
                continue;
            }
            if best.is_some_and(|b| gap_width > b.width + 0.05) {
                continue;
            }
            if let Some(section) = validate_sliver_section(ctx, p1, p2, gap_width, run_len).await
                && best.is_none_or(|b| section.better_than(b))
            {
                best = Some(section);
            }
        }
    }

    for i in 0..arcs.len() {
        yield_unit().await;
        let a = arcs[i];
        for &b in &arcs[i + 1..] {
            yield_unit().await;
            if dist(a.center, b.center) > 1e-6 {
                continue;
            }
            let Some((lo, hi)) = concentric_arc_overlap(a.start_angle, a.sweep, b.start_angle, b.sweep) else {
                continue;
            };
            let span = hi - lo;
            if span <= 1e-9 {
                continue;
            }
            let run_len = span * 0.5 * (a.radius + b.radius);
            if run_len <= 1e-4 {
                continue;
            }
            let mid_angle = (lo + hi) * 0.5;
            let dir = [mid_angle.cos(), mid_angle.sin()];
            let p1 = [a.center[0] + dir[0] * a.radius, a.center[1] + dir[1] * a.radius];
            let p2 = [b.center[0] + dir[0] * b.radius, b.center[1] + dir[1] * b.radius];
            let gap_width = dist(p1, p2);
            if gap_width <= WIDTH_TOL_NM || best.is_some_and(|b| gap_width > b.width + 0.05) {
                continue;
            }
            let axis = sub(p2, p1).map(|v| v / gap_width);
            let n1 = [-dir[0] * a.sweep.signum(), -dir[1] * a.sweep.signum()];
            let n2 = [-dir[0] * b.sweep.signum(), -dir[1] * b.sweep.signum()];
            if dot(n1, axis) <= 1.0 - 1e-6 || dot(n2, axis) >= -1.0 + 1e-6 {
                continue;
            }
            if let Some(section) = validate_sliver_section(ctx, p1, p2, gap_width, run_len).await
                && best.is_none_or(|b| section.better_than(b))
            {
                best = Some(section);
            }
        }
    }

    while arcs.pop().is_some() {
        yield_unit().await;
    }
    while lines.pop().is_some() {
        yield_unit().await;
    }
    best.map(|s| (s.width, s.at))
}

/// Separate the whole-target below-limit decision from width measurement and marker placement.
/// For strips with opposing physical copper walls (straight or concentric), prefer the
/// narrowest validated cross-section instead of the widest surviving elbow disk; fall back
/// to the medial core search for tapered or non-parallel shapes (such as sharp wedges).
async fn measure_sliver(parent: &Regions, target: &Regions, opened: Option<&Regions>, limit_nm: i64, elbows: &[Elbow]) -> Option<(f64, Point)> {
    if !isolated_below_limit(target, limit_nm, elbows).await? {
        return None;
    }
    if let Some(measured) = sliver_wall_section(SliverContext { parent, target, opened, limit_nm }).await {
        return Some(measured);
    }

    let mut lo = 0;
    let mut hi = opening_radius(limit_nm);
    let mut best_core = None;
    for _ in 0..SLIVER_SEARCH_STEPS {
        if lo + 1 >= hi {
            break;
        }
        yield_unit().await;
        let mid = lo + (hi - lo) / 2;
        match target.offset_line_arc(-mid) {
            Ok(core) if !core.is_empty() => {
                lo = mid;
                best_core = Some(core);
            }
            _ => hi = mid,
        }
    }
    // Erosion can leave disconnected cores around elbows. Their combined bounds
    // can be centred far outside copper. Sample the components individually.
    let mut sample = None;
    if let Some(core) = best_core {
        yield_unit().await;
        for part in core.islands() {
            yield_unit().await;
            sample = sliver_sample(&part, target, parent).await;
            if sample.is_some() {
                break;
            }
        }
    }
    // A nearly collapsed offset may shift the centre of a uniform strip by a
    // nanometre. Prefer the original island's sample when it fits a wider disk.
    if (sample.is_none() || opened.is_none())
        && let Some(original) = sliver_sample(target, target, parent).await
        && sample.is_none_or(|(width, _)| original.0 > width)
    {
        sample = Some(original);
    }
    let (width_nm, at) = sample?;
    if width_nm + WIDTH_TOL_NM >= limit_nm as f64 {
        return None;
    }
    // Ensure protruding slivers report a point strictly inside `target` (outside `opened`).
    yield_unit().await;
    if let Some(opened) = opened
        && opened.signed_point_margin_nm([at.x_nm as f64, at.y_nm as f64]).ok().flatten().is_some_and(|m| m < -CONTACT_TOL_NM)
    {
        return None;
    }
    Some((width_nm, at))
}

/// Validate the integer marker as well as the continuous sample. Use the unrounded
/// point for the width so half-nanometre centres retain their correct diameter.
async fn sliver_sample(region: &Regions, target: &Regions, parent: &Regions) -> Option<(f64, Point)> {
    let pt = interior_point(region).await?;
    let at = point_round(pt);
    let marker = [at.x_nm as f64, at.y_nm as f64];
    for copper in [target, parent] {
        yield_unit().await;
        if copper.signed_point_margin_nm(marker).ok().flatten()? >= 0.0 {
            return None;
        }
    }
    yield_unit().await;
    let width = -2.0 * parent.signed_point_margin_nm(pt).ok().flatten()?;
    (width > WIDTH_TOL_NM).then_some((width, at))
}

/// Return a point strictly inside `region` (exact center when inside, otherwise horizontal
/// scanline midpoint over the widest interior chord).
async fn interior_point(region: &Regions) -> Option<[f64; 2]> {
    yield_unit().await;
    let [min_x, min_y, max_x, max_y] = region.bounds_nm()?;
    let center = [(min_x + max_x) * 0.5, (min_y + max_y) * 0.5];
    yield_unit().await;
    if region.signed_point_margin_nm(center).ok().flatten().is_some_and(|m| m < 0.0) {
        return Some(center);
    }
    yield_unit().await;
    let boundaries = region.boundaries().ok()?;
    for fraction in [0.5, 0.25, 0.75, 0.375, 0.625, 0.125, 0.875] {
        let y = min_y + (max_y - min_y) * fraction;
        // Include a serial so coincident crossings retain their multiplicity.
        let mut xs = BTreeSet::new();
        let mut crossings = Vec::with_capacity(2);
        for b in &boundaries {
            yield_unit().await;
            for lp in std::iter::once(&b.outer).chain(&b.holes) {
                yield_unit().await;
                for edge in GeomEdge::from_boundary_loop(lp) {
                    yield_unit().await;
                    horizontal_crossings(edge, y, &mut crossings);
                    for x in crossings.drain(..) {
                        xs.insert((f64_order_key(x), xs.len(), x.to_bits()));
                    }
                }
            }
        }
        let mut best: Option<(f64, [f64; 2])> = None;
        while let (Some((_, _, a)), Some((_, _, b))) = (xs.pop_first(), xs.pop_first()) {
            yield_unit().await;
            let pair = [f64::from_bits(a), f64::from_bits(b)];
            let span = pair[1] - pair[0];
            if span <= 0.0 {
                continue;
            }
            let cand = [(pair[0] + pair[1]) * 0.5, y];
            if region.signed_point_margin_nm(cand).ok().flatten().is_some_and(|m| m < 0.0) && best.is_none_or(|(best_span, _)| span > best_span) {
                best = Some((span, cand));
            }
        }
        if let Some((_, pt)) = best {
            release_boundaries(boundaries).await;
            return Some(pt);
        }
    }
    release_boundaries(boundaries).await;
    None
}

/// Exact horizontal scanline `y` crossings of a line or circular arc, using half-open Y intervals
/// so vertices are counted once.
fn horizontal_crossings(edge: GeomEdge, y: f64, out: &mut Vec<f64>) {
    match edge {
        GeomEdge::Line(a, b) => {
            if (a[1] <= y && b[1] > y) || (b[1] <= y && a[1] > y) {
                let t = (y - a[1]) / (b[1] - a[1]);
                out.push(a[0] + (b[0] - a[0]) * t);
            }
        }
        GeomEdge::Arc { center, radius, start_angle, sweep, .. } => {
            let dy = y - center[1];
            if dy.abs() >= radius {
                return;
            }
            let dx = (radius * radius - dy * dy).sqrt();
            // Check both circle intersections; skip horizontal tangencies (dy == ±radius already excluded).
            for sx in [-dx, dx] {
                let angle = dy.atan2(sx);
                let delta = ((angle - start_angle) * sweep.signum()).rem_euclid(TAU);
                if delta > 1e-12 && delta < sweep.abs() - 1e-12 {
                    out.push(center[0] + sx);
                } else if delta <= 1e-12 || (delta - sweep.abs()).abs() <= 1e-12 {
                    // Half-open endpoint rule: include only if the arc goes strictly above `y` locally.
                    let near = if delta <= 1e-12 { start_angle + sweep.signum() * 1e-6 } else { start_angle + sweep - sweep.signum() * 1e-6 };
                    if center[1] + radius * near.sin() > y {
                        out.push(center[0] + sx);
                    }
                }
            }
        }
    }
}

/// Closest pair across two free copper walls, returning `(distance_nm, midpoint_nm)`.
/// Candidate pairs whose midpoint falls strictly outside the parent copper `parent` are skipped.
/// When `require_medial` is set, the inscribed disk of diameter `d` around `mid` must fit inside
/// `parent` so chords across convex far caps (rounded, chamfered, or split-arc ends) are skipped.
/// When pairs tie within sub-nanometre boolean roundoff (`0.05 nm`), prefer midpoints inside
/// `candidate` and farthest from edge ends so uniform necks stay centered.
async fn wall_pair_closest(a: &[GeomEdge], b: &[GeomEdge], parent: &Regions, candidate: &Regions, require_medial: bool) -> Option<(f64, [f64; 2])> {
    let mut best: Option<(f64, [f64; 2])> = None;
    let mut best_in_candidate = false;
    let mut best_inset = -1.0;
    for &e1 in a {
        yield_unit().await;
        for &e2 in b {
            yield_unit().await;
            let (d, p1, p2) = edge_pair_closest(e1, e2);
            if best.is_some_and(|(best_d, _)| d > best_d + 0.05) {
                continue;
            }
            let inset = dist(p1, e1.start()).min(dist(p1, e1.end())).min(dist(p2, e2.start())).min(dist(p2, e2.end()));
            let mid = [(p1[0] + p2[0]) * 0.5, (p1[1] + p2[1]) * 0.5];
            yield_unit().await;
            let in_candidate = candidate.signed_point_margin_nm(mid).ok().flatten().is_some_and(|m| m <= CONTACT_TOL_NM);
            if best.is_some_and(|(best_d, _)| {
                (d - best_d).abs() <= 0.05 && ((best_in_candidate && !in_candidate) || (best_in_candidate == in_candidate && inset <= best_inset))
            }) {
                continue;
            }
            yield_unit().await;
            let inside = if require_medial {
                parent.signed_point_margin_nm(mid).ok().flatten().is_some_and(|m| -m + 1.0 >= d * 0.5)
            } else {
                in_candidate || parent.signed_point_margin_nm(mid).ok().flatten().is_some_and(|m| m <= CONTACT_TOL_NM)
            };
            if inside {
                best_in_candidate = in_candidate;
                best_inset = inset;
                best = Some((d, mid));
            }
        }
    }
    best
}

/// Exact closest pair `(distance_nm, p1, p2)` between two boundary edges (Line or Arc).
/// Parallel overlapping lines and concentric overlapping arcs return the midpoint of their
/// overlap so findings mark the center of a uniform neck rather than one end.
fn edge_pair_closest(e1: GeomEdge, e2: GeomEdge) -> (f64, [f64; 2], [f64; 2]) {
    match (e1, e2) {
        (GeomEdge::Line(a, b), GeomEdge::Line(c, d)) => line_line_closest(a, b, c, d),
        (GeomEdge::Line(a, b), GeomEdge::Arc { center, radius, start_angle, sweep, start, end }) => {
            line_arc_closest(a, b, center, radius, start_angle, sweep, start, end)
        }
        (GeomEdge::Arc { center, radius, start_angle, sweep, start, end }, GeomEdge::Line(a, b)) => {
            let (dist_nm, p_line, p_arc) = line_arc_closest(a, b, center, radius, start_angle, sweep, start, end);
            (dist_nm, p_arc, p_line)
        }
        (
            GeomEdge::Arc { center: c1, radius: r1, start_angle: s1, sweep: w1, start: a1, end: b1 },
            GeomEdge::Arc { center: c2, radius: r2, start_angle: s2, sweep: w2, start: a2, end: b2 },
        ) => arc_arc_closest((c1, r1, s1, w1, a1, b1), (c2, r2, s2, w2, a2, b2)),
    }
}

fn line_line_closest(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> (f64, [f64; 2], [f64; 2]) {
    if let Some(hit) = segments_intersect(a, b, c, d) {
        return (0.0, hit, hit);
    }
    let ab = sub(b, a);
    let cd = sub(d, c);
    let len_ab = hypot(ab);
    let len_cd = hypot(cd);
    // Parallel overlapping segments: choose the midpoint of their projected overlap.
    // Require both a small angle (`sin(theta) <= 1e-6`) and negligible width drift across the
    // overlap (`<= 0.05 nm`) so genuine tapers still select their narrow end while sub-nanometre
    // boolean roundoff keeps parallel necks centered.
    if len_ab > 1e-9 && len_cd > 1e-9 {
        let sin_theta = cross(ab, cd).abs() / (len_ab * len_cd);
        if sin_theta <= 1e-6 {
            let u = [ab[0] / len_ab, ab[1] / len_ab];
            let tc = dot(sub(c, a), u);
            let td = dot(sub(d, a), u);
            let lo = tc.min(td).max(0.0);
            let hi = tc.max(td).min(len_ab);
            if hi >= lo && (hi - lo) * sin_theta <= 0.05 {
                let t_mid = 0.5 * (lo + hi);
                let p1 = [a[0] + u[0] * t_mid, a[1] + u[1] * t_mid];
                let p2 = point_to_segment(p1, c, d);
                return (dist(p1, p2), p1, p2);
            }
        }
    }
    let candidates = [(a, point_to_segment(a, c, d)), (b, point_to_segment(b, c, d)), (point_to_segment(c, a, b), c), (point_to_segment(d, a, b), d)];
    let mut best = (dist(candidates[0].0, candidates[0].1), candidates[0].0, candidates[0].1);
    for (p1, p2) in candidates.into_iter().skip(1) {
        let d = dist(p1, p2);
        if d < best.0 {
            best = (d, p1, p2);
        }
    }
    best
}

#[test]
fn tapered_walls_use_the_narrow_end_in_either_direction() {
    let (a, b) = ([0., 0.], [6_000_000., 0.]);
    let (c, d) = ([0., 79_999.], [6_000_000., 80_001.]);
    for (start, end) in [(a, b), (b, a)] {
        for (other_start, other_end) in [(c, d), (d, c)] {
            let (width, first, second) = line_line_closest(start, end, other_start, other_end);
            assert_eq!((width, first, second), (79_999., a, c));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn line_arc_closest(
    a: [f64; 2],
    b: [f64; 2],
    center: [f64; 2],
    radius: f64,
    start_angle: f64,
    sweep: f64,
    arc_start: [f64; 2],
    arc_end: [f64; 2],
) -> (f64, [f64; 2], [f64; 2]) {
    // Check exact segment-arc intersections first.
    let ab = sub(b, a);
    let len = hypot(ab);
    if len > 1e-9 {
        let u = [ab[0] / len, ab[1] / len];
        let ac = sub(a, center);
        let proj = dot(ac, u);
        let perp_sq = dot(ac, ac) - proj * proj;
        let disc = radius * radius - perp_sq;
        if disc >= 0.0 {
            let root = disc.sqrt();
            for t in [-proj - root, -proj + root] {
                if t >= -1e-6 && t <= len + 1e-6 {
                    let t_clamped = t.clamp(0.0, len);
                    let pt = [a[0] + u[0] * t_clamped, a[1] + u[1] * t_clamped];
                    if arc_accepts(sub(pt, center), start_angle, sweep) {
                        return (0.0, pt, pt);
                    }
                }
            }
        }
    }
    let mut best = (f64::INFINITY, a, arc_start);
    let mut consider = |p1: [f64; 2], p2: [f64; 2]| {
        let d = dist(p1, p2);
        if d < best.0 {
            best = (d, p1, p2);
        }
    };
    // Closest point on the line to the arc's center projects radially onto the arc.
    let q = point_to_segment(center, a, b);
    let radial = sub(q, center);
    let r_len = hypot(radial);
    if r_len > 1e-9 {
        if arc_accepts(radial, start_angle, sweep) {
            consider(q, [center[0] + radial[0] * (radius / r_len), center[1] + radial[1] * (radius / r_len)]);
        }
        let opp = [-radial[0], -radial[1]];
        if arc_accepts(opp, start_angle, sweep) {
            consider(q, [center[0] + opp[0] * (radius / r_len), center[1] + opp[1] * (radius / r_len)]);
        }
    }
    for ep in [a, b] {
        consider(ep, point_to_arc(ep, center, radius, start_angle, sweep, arc_start, arc_end));
    }
    for ep in [arc_start, arc_end] {
        consider(point_to_segment(ep, a, b), ep);
    }
    best
}

type ArcTuple = ([f64; 2], f64, f64, f64, [f64; 2], [f64; 2]);

fn arc_arc_closest(first: ArcTuple, second: ArcTuple) -> (f64, [f64; 2], [f64; 2]) {
    let (c1, r1, s1, w1, a1, b1) = first;
    let (c2, r2, s2, w2, a2, b2) = second;
    let delta = sub(c2, c1);
    let center_dist = hypot(delta);
    // Concentric arcs: check angular overlap and return its midpoint.
    if center_dist <= 1e-6 {
        if let Some(mid_angle) = concentric_arc_overlap_midpoint(s1, w1, s2, w2) {
            let p1 = [c1[0] + r1 * mid_angle.cos(), c1[1] + r1 * mid_angle.sin()];
            let p2 = [c2[0] + r2 * mid_angle.cos(), c2[1] + r2 * mid_angle.sin()];
            return (dist(p1, p2), p1, p2);
        }
    } else {
        // Circle-circle intersections.
        let sum = r1 + r2;
        let diff = (r1 - r2).abs();
        if center_dist >= diff - 1e-6 && center_dist <= sum + 1e-6 {
            let u = [delta[0] / center_dist, delta[1] / center_dist];
            let along = (center_dist * center_dist + r1 * r1 - r2 * r2) / (2.0 * center_dist);
            let h = (r1 * r1 - along * along).max(0.0).sqrt();
            let perp = [-u[1], u[0]];
            for side in [-1.0, 1.0] {
                let pt = [c1[0] + u[0] * along + perp[0] * (h * side), c1[1] + u[1] * along + perp[1] * (h * side)];
                if arc_accepts(sub(pt, c1), s1, w1) && arc_accepts(sub(pt, c2), s2, w2) {
                    return (0.0, pt, pt);
                }
            }
        }
    }
    let mut best = (f64::INFINITY, a1, a2);
    let mut consider = |p1: [f64; 2], p2: [f64; 2]| {
        let d = dist(p1, p2);
        if d < best.0 {
            best = (d, p1, p2);
        }
    };
    if center_dist > 1e-6 {
        let u = [delta[0] / center_dist, delta[1] / center_dist];
        for sign1 in [-1.0, 1.0] {
            let dir1 = [u[0] * sign1, u[1] * sign1];
            if !arc_accepts(dir1, s1, w1) {
                continue;
            }
            let p1 = [c1[0] + dir1[0] * r1, c1[1] + dir1[1] * r1];
            for sign2 in [-1.0, 1.0] {
                let dir2 = [u[0] * sign2, u[1] * sign2];
                if !arc_accepts(dir2, s2, w2) {
                    continue;
                }
                let p2 = [c2[0] + dir2[0] * r2, c2[1] + dir2[1] * r2];
                consider(p1, p2);
            }
        }
    }
    for ep in [a1, b1] {
        consider(ep, point_to_arc(ep, c2, r2, s2, w2, a2, b2));
    }
    for ep in [a2, b2] {
        consider(point_to_arc(ep, c1, r1, s1, w1, a1, b1), ep);
    }
    best
}

fn concentric_arc_overlap_midpoint(s1: f64, w1: f64, s2: f64, w2: f64) -> Option<f64> {
    concentric_arc_overlap(s1, w1, s2, w2).map(|(lo, hi)| (lo + hi) * 0.5)
}

fn concentric_arc_overlap(s1: f64, w1: f64, s2: f64, w2: f64) -> Option<(f64, f64)> {
    // Normalize each arc to [lo, hi] in [0, 2*TAU) with positive span.
    let norm = |s: f64, w: f64| -> (f64, f64) {
        if w >= 0.0 {
            let lo = s.rem_euclid(TAU);
            (lo, lo + w)
        } else {
            let lo = (s + w).rem_euclid(TAU);
            (lo, lo - w)
        }
    };
    let (a0, a1) = norm(s1, w1);
    let (b0, b1) = norm(s2, w2);
    // The first image can touch at one endpoint while another overlaps across zero.
    let mut best = None;
    for shift in [-TAU, 0.0, TAU] {
        let lo = a0.max(b0 + shift);
        let hi = a1.min(b1 + shift);
        if hi >= lo && best.is_none_or(|(start, end)| hi - lo > end - start) {
            best = Some((lo, hi));
        }
    }
    best
}

#[test]
fn concentric_arc_overlap_prefers_a_run_to_a_touch() {
    use std::f64::consts::PI;
    for (a, b, start) in [((1.5 * PI, PI), (0.0, 1.5 * PI), TAU), ((0.0, 1.5 * PI), (1.5 * PI, PI), 0.0)] {
        let (lo, hi) = concentric_arc_overlap(a.0, a.1, b.0, b.1).unwrap();
        assert!((lo - start).abs() < 1e-12 && (hi - lo - 0.5 * PI).abs() < 1e-12);
    }
    assert_eq!(concentric_arc_overlap(0.0, PI, PI, 0.5 * PI), Some((PI, PI)));
    assert_eq!(concentric_arc_overlap(0.0, 0.5 * PI, PI, 0.5 * PI), None);
}

fn point_to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    let ab = sub(b, a);
    let len_sq = dot(ab, ab);
    if len_sq <= 1e-18 {
        return a;
    }
    let t = (dot(sub(p, a), ab) / len_sq).clamp(0.0, 1.0);
    [a[0] + ab[0] * t, a[1] + ab[1] * t]
}

fn point_to_arc(p: [f64; 2], center: [f64; 2], radius: f64, start_angle: f64, sweep: f64, arc_start: [f64; 2], arc_end: [f64; 2]) -> [f64; 2] {
    let radial = sub(p, center);
    let r_len = hypot(radial);
    if r_len > 1e-9 && arc_accepts(radial, start_angle, sweep) {
        return [center[0] + radial[0] * (radius / r_len), center[1] + radial[1] * (radius / r_len)];
    }
    if dist(p, arc_start) <= dist(p, arc_end) { arc_start } else { arc_end }
}

fn arc_accepts(radial: [f64; 2], start_angle: f64, sweep: f64) -> bool {
    let angle = radial[1].atan2(radial[0]);
    let delta = ((angle - start_angle) * sweep.signum()).rem_euclid(TAU);
    let tol = 1e-9;
    delta <= sweep.abs() + tol || TAU - delta <= tol
}

fn segments_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> Option<[f64; 2]> {
    let ab = sub(b, a);
    let cd = sub(d, c);
    let denom = cross(ab, cd);
    if denom.abs() <= 1e-12 {
        return None;
    }
    let ac = sub(c, a);
    let t = cross(ac, cd) / denom;
    let u = cross(ac, ab) / denom;
    if (-1e-9..=1.0 + 1e-9).contains(&t) && (-1e-9..=1.0 + 1e-9).contains(&u) {
        let tc = t.clamp(0.0, 1.0);
        Some([a[0] + ab[0] * tc, a[1] + ab[1] * tc])
    } else {
        None
    }
}

/// Items covering a throat that has no removed region to attribute.
async fn items_at(mid: [f64; 2], members: &[MemberRegion]) -> Vec<String> {
    let mut names = BTreeSet::new();
    for member in members {
        yield_unit().await;
        if member.region.signed_point_margin_nm(mid).ok().flatten().is_some_and(|m| m <= ATTRIBUTION_GAP_NM) {
            names.insert(member.name.clone());
        }
    }
    let mut items = Vec::new();
    while let Some(name) = names.pop_first() {
        yield_unit().await;
        items.push(name);
    }
    items
}

/// Collect the deterministic sorted list of board object names whose copper meets `feature`.
async fn attribute_items(feature: &Regions, members: &[MemberRegion]) -> Vec<String> {
    yield_unit().await;
    let bounds = feature.bounds_nm();
    let mut names = BTreeSet::new();
    for exact in [true, false] {
        for member in members {
            yield_unit().await;
            if bounds.is_some_and(|b| !boxes_within(b, member.bounds, ATTRIBUTION_GAP_NM)) {
                continue;
            }
            if bounds.is_none() || !exact || feature.material_gap_nm(&member.region).ok().flatten().is_some_and(|gap| gap <= ATTRIBUTION_GAP_NM) {
                names.insert(member.name.clone());
            }
        }
        if !names.is_empty() {
            break;
        }
    }
    let mut items = Vec::with_capacity(names.len());
    while let Some(name) = names.pop_first() {
        yield_unit().await;
        items.push(name);
    }
    items
}

fn boxes_within(a: [f64; 4], b: [f64; 4], margin: f64) -> bool {
    a[0] <= b[2] + margin && b[0] <= a[2] + margin && a[1] <= b[3] + margin && b[1] <= a[3] + margin
}

fn point_in_bounds(p: [f64; 2], b: [f64; 4], margin: f64) -> bool {
    p[0] >= b[0] - margin && p[0] <= b[2] + margin && p[1] >= b[1] - margin && p[1] <= b[3] + margin
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn hypot(a: [f64; 2]) -> f64 {
    a[0].hypot(a[1])
}

fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    hypot(sub(a, b))
}

fn point_round(p: [f64; 2]) -> Point {
    Point { x_nm: p[0].round() as i64, y_nm: p[1].round() as i64 }
}

#[cfg(test)]
mod medial_solver_tests {
    use super::*;

    fn has_candidate(candidates: &[([f64; 2], f64)], expected_pt: [f64; 2], expected_r: f64) -> bool {
        candidates.iter().any(|&(pt, r)| dist(pt, expected_pt) <= 1e-3 && (r - expected_r).abs() <= 1e-3)
    }

    #[test]
    fn copper_features_shoulder_cannot_look_through_a_narrower_step() {
        let points = [
            [-100_000, -50_000],
            [0, -50_000],
            [0, -49_500],
            [1_000_000, -49_500],
            [1_000_000, -80_000],
            [2_000_000, -80_000],
            [2_000_000, 80_000],
            [1_000_000, 80_000],
            [1_000_000, 49_500],
            [0, 49_500],
            [0, 50_000],
            [-100_000, 50_000],
        ];
        let island = Regions::polygon(&points).unwrap();
        let boundaries = island.boundaries().unwrap();
        let probe = ShoulderProbe { end: [-50_000.0, 0.0], dir: [1.0, 0.0], axis: [0.0, 1.0], radius: 75_000.0, travel: 25_000.0 };
        let mut test = std::pin::pin!(async {
            let mut shoulders = ShoulderSearch { island: &island, boundaries: &boundaries, lines: &[], centers: None, eroded_core: None };
            assert!(shoulders.connected_shoulder_fits(&probe).await.is_none());
            let step = ShoulderProbe { travel: 25_500.0, ..probe };
            assert!(shoulders.connected_shoulder_fits(&step).await.is_some());
        });
        let mut cx = Context::from_waker(Waker::noop());
        while test.as_mut().poll(&mut cx).is_pending() {}
    }

    #[test]
    fn triangular_shoulder_accepts_a_single_offset_center_at_equality() {
        // Slopes ±8/15: (0, 25000) is 75000 nm from the base and 85000 * 15/17
        // from both slopes. The connecting segment at y=0 has only 50000 nm clearance.
        let edges = [[-300_000.0, -50_000.0], [300_000.0, -50_000.0], [0.0, 110_000.0]].map(|start_nm| Edge::Line { start_nm });
        let island = Regions::line_arc_loop(&edges).unwrap();
        let boundaries = island.boundaries().unwrap();
        for (radius, expected) in [(75_000.0, true), (75_000.5, false)] {
            let domain = StripDomain { p: [-100_000.0, 0.0], u: [1.0, 0.0], len: 200_000.0, half_width: radius };
            let mut search = std::pin::pin!(async {
                let mut shoulders = ShoulderSearch { island: &island, boundaries: &boundaries, lines: &[], centers: None, eroded_core: None };
                let probe = ShoulderProbe { end: domain.p, dir: domain.u, axis: [0.0, 1.0], radius, travel: radius - 50_000.0 };
                assert_eq!(shoulders.connected_shoulder_fits(&probe).await.is_some(), expected, "radius={radius}");
                let away = ShoulderProbe { dir: [-1.0, 0.0], ..probe };
                assert!(shoulders.connected_shoulder_fits(&away).await.is_none());
                let found = has_intervening_legal_disk(&island, &boundaries, &mut shoulders.eroded_core, domain).await;
                assert_eq!(found, expected, "radius={radius}");
            });
            let mut cx = Context::from_waker(Waker::noop());
            while search.as_mut().poll(&mut cx).is_pending() {}
        }
    }

    #[test]
    fn medial_llc_finds_internally_tangent_arc_disk() {
        let mut out = Vec::new();
        // Disk at (50_000, 50_000) with r = 50_000: tangent to y = 0, x = 0,
        // and internally tangent to circle (20_000, 10_000) of radius R = 100_000 (r < R).
        medial_llc([0.0, 1.0], 0.0, [1.0, 0.0], 0.0, [20_000.0, 10_000.0], 100_000.0, &mut out);
        assert!(has_candidate(&out, [50_000.0, 50_000.0], 50_000.0), "got {out:?}");
    }

    #[test]
    fn medial_lcc_finds_internally_tangent_arc_disk() {
        let mut out = Vec::new();
        // Disk at (50_000, 50_000) with r = 50_000: tangent to y = 0,
        // internally tangent to (20_000, 10_000) R = 100_000, and externally tangent to (-10_000, 50_000) R = 10_000.
        medial_lcc([0.0, 1.0], 0.0, [20_000.0, 10_000.0], 100_000.0, [-10_000.0, 50_000.0], 10_000.0, &mut out);
        assert!(has_candidate(&out, [50_000.0, 50_000.0], 50_000.0), "got {out:?}");
    }

    #[test]
    fn medial_ccc_finds_internally_tangent_arc_disk_non_collinear_and_collinear() {
        let mut out = Vec::new();
        // Non-collinear centers: disk at (50_000, 50_000), r = 50_000.
        medial_ccc([20_000.0, 10_000.0], 100_000.0, [50_000.0, -10_000.0], 10_000.0, [-10_000.0, 50_000.0], 10_000.0, &mut out);
        assert!(has_candidate(&out, [50_000.0, 50_000.0], 50_000.0), "non-collinear got {out:?}");

        // Collinear centers on y = 0: disk at (0, 40) with r = 30 is internally tangent
        // to (0, 0) R = 70 and (30, 0) R = 80, and externally tangent to (-30, 0) R = 20.
        out.clear();
        medial_ccc([0.0, 0.0], 70.0, [-30.0, 0.0], 20.0, [30.0, 0.0], 80.0, &mut out);
        assert!(has_candidate(&out, [0.0, 40.0], 30.0), "collinear +y got {out:?}");
        assert!(has_candidate(&out, [0.0, -40.0], 30.0), "collinear -y got {out:?}");
    }

    #[test]
    fn mark_near_limit_deduplicates_within_unit_neighborhood() {
        let mut refined = BTreeSet::new();
        assert!(mark_near_limit(&mut refined, [100.2, 200.4]));
        assert!(!mark_near_limit(&mut refined, [100.8, 200.6]));
        assert!(mark_near_limit(&mut refined, [102.0, 200.0]));
    }
}
