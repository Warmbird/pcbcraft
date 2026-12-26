//! Dynamic per-inner-layer copper land resolution for vias and plated through-hole pads.
//!
//! Resolved from an immutable [`BoardView`] snapshot. Connected inner layers always retain their
//! normal copper land; unconnected inner layers resolve according to `unconnected_inner` (`same`,
//! `none`, or a custom shape). Outer copper layers are unaffected by `unconnected_inner`.
//!
//! One resolution is memoised per snapshot in the project's disposable inner-land cache, keyed by
//! the immutable board, electrical and completed-fill allocations it reads (as the fill cache is).
//! An edit, undo/redo or repour therefore addresses another entry and never reads a stale one,
//! while repeated lookups on one snapshot (a placement, a 32-placement range, one via's lands,
//! an inspection) share a single pass. Boards without a dynamic policy never resolve except for
//! inspection, which reports per-layer connection on every board.
//!
//! The pass itself is resumable ([`Work`]): placements are projected in ranges of at most 32, the
//! baseline island build advances by the caller's budget, and per-layer contacts are found
//! through a four-axis bounds tree per copper layer instead of scanning every item on the layer.

use super::{UnconnectedInner, ViaUnconnectedInner};
use crate::{
    Project,
    board::{
        Board,
        arc::{ArcTrack, geometry::ArcGeometry},
        fill,
        geometry::Contour as PadContour,
        pair_index::{Bounds, PairIndex, Search},
        track::{CopperItems, IslandBuilder, Land, Via, lands_from_footprints},
        view::{BoardTarget, BoardView, CopperLayers, PadLand},
    },
    schematic::Point,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Weak},
};
use uuid::Uuid;

/// Per-via conductive layer groups `(diameter_nm, layers)` matching `Via::conductive_layer_groups`.
pub(crate) type ViaConductiveGroups = Vec<(i64, Vec<Uuid>)>;

/// Placements projected per resumable step, as in the design checker's footprint phase.
const FOOTPRINTS_PER_STEP: usize = 32;

/// Resolutions kept alive by the cache itself; others stay findable while a holder keeps them.
const RECENT: usize = 2;

// Test-only counters: resolutions computed by the synchronous (unbudgeted) path, and index
// records visited by contact queries, so tests can show lookups reuse one pass and stay local.
#[cfg(test)]
thread_local! {
    pub(in crate::board) static SYNCHRONOUS_RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(in crate::board) static CONTACT_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Resolved copper land state for one copper layer of a via.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedViaLayer {
    pub layer: Uuid,
    pub connected: bool,
    pub land_diameter_nm: Option<i64>,
}

impl ResolvedViaLayer {
    /// Inspect one copper layer of a via: layer UUID, connection state, and resolved land or `"none"`.
    pub fn inspect(self) -> Value {
        json!({
            "layer": self.layer,
            "connected": self.connected,
            "reason": if self.connected { "connected" } else { "unconnected" },
            "state": if self.land_diameter_nm.is_some() { "land" } else { "none" },
            "land": match self.land_diameter_nm {
                Some(diameter_nm) => json!({"shape": "circle", "diameter_nm": diameter_nm}),
                None => json!("none"),
            },
        })
    }
}

/// Resolved copper land state for one copper layer of a placed pad.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPadLayer {
    pub layer: Uuid,
    pub connected: bool,
    pub land: Option<PadLand>,
}

impl ResolvedPadLayer {
    /// Inspect one copper layer of a pad: layer UUID, connection state, and resolved land or `"none"`.
    pub fn inspect(&self) -> Value {
        json!({
            "layer": self.layer,
            "connected": self.connected,
            "reason": if self.connected { "connected" } else { "unconnected" },
            "state": if self.land.is_some() { "land" } else { "none" },
            "land": match &self.land {
                Some(land) => json!(land),
                None => json!("none"),
            },
        })
    }
}

/// Per-board snapshot resolution of inner-layer connectivity and dynamic copper lands.
///
/// Immutable once built; shared through the project's inner-land cache for its snapshot.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct InnerLandResolution {
    vias: BTreeMap<Uuid, Vec<ResolvedViaLayer>>,
    pads: BTreeMap<(String, String), Vec<ResolvedPadLayer>>,
}

impl InnerLandResolution {
    /// The resolution dynamic lands need on this snapshot: empty (static lands everywhere) in O(1)
    /// after the first call per board allocation when no via or placed pad carries a dynamic
    /// `unconnected_inner` policy (`none` or custom shape), otherwise the memoised snapshot pass.
    pub(crate) fn for_board(view: BoardView<'_>) -> Arc<Self> {
        if !view.has_dynamic_unconnected_inner() {
            return Arc::default();
        }
        Self::current(view)
    }

    /// Resolve dynamic inner lands against an explicit `fill` (such as a frozen captured
    /// fabrication fill), bypassing the live `filled_zones()` slot while sharing the snapshot
    /// cache keyed by that exact fill.
    pub(crate) fn for_fill(view: BoardView<'_>, fill: Option<&Arc<fill::Fill>>) -> Arc<Self> {
        if !view.has_dynamic_unconnected_inner() {
            return Arc::default();
        }
        Self::for_inspection_with_fill(view, fill)
    }

    /// Resolve dynamic inner lands against an explicit borrowed `fill`, reusing the snapshot
    /// cache whenever `fill` matches an active cached `Arc<Fill>` (including the live slot) and
    /// computing directly against `fill` without cloning it otherwise.
    pub(crate) fn for_fill_ref(view: BoardView<'_>, fill: Option<&fill::Fill>) -> Arc<Self> {
        if !view.has_dynamic_unconnected_inner() {
            return Arc::default();
        }
        let Some(fill_ref) = fill else {
            return Self::for_fill(view, None);
        };
        if let Some(live) = view.filled_zones().and_then(Result::ok)
            && std::ptr::eq(live.as_ref(), fill_ref)
        {
            return Self::for_fill(view, Some(&live));
        }
        let base_key = Key::with_fill(view, None);
        if let Some(hit) = Cache::lock(view.project()).find_by_fill_ptr(&base_key, fill_ref) {
            return hit;
        }
        let order = view.copper_order();
        if order.is_empty() || (view.vias().is_empty() && view.project().board.footprints().is_empty()) {
            return Arc::default();
        }
        #[cfg(test)]
        {
            crate::board::track::WHOLE_BOARD_ISLANDS.set(crate::board::track::WHOLE_BOARD_ISLANDS.get() + 1);
            SYNCHRONOUS_RESOLUTIONS.set(SYNCHRONOUS_RESOLUTIONS.get() + 1);
        }
        let mut work = Work::with_key(view, base_key, None);
        while !work.step_with(view, Some(fill_ref), usize::MAX) {}
        Arc::new(work.resolved)
    }

    /// Full per-layer connectivity and resolved lands for board inspection against an explicit
    /// `fill` (or `None` when pours are suppressed), sharing the snapshot cache keyed by `fill`.
    pub(crate) fn for_inspection_with_fill(view: BoardView<'_>, fill: Option<&Arc<fill::Fill>>) -> Arc<Self> {
        let order = view.copper_order();
        if order.is_empty() || (view.vias().is_empty() && view.project().board.footprints().is_empty()) {
            return Arc::default();
        }
        let key = Key::with_fill(view, fill);
        if let Some(hit) = Cache::lock(view.project()).find(&key) {
            return hit;
        }
        #[cfg(test)]
        {
            crate::board::track::WHOLE_BOARD_ISLANDS.set(crate::board::track::WHOLE_BOARD_ISLANDS.get() + 1);
            SYNCHRONOUS_RESOLUTIONS.set(SYNCHRONOUS_RESOLUTIONS.get() + 1);
        }
        let mut work = Work::with_key(view, key, fill.cloned());
        while !work.step(view, usize::MAX) {}
        work.publish(view)
    }

    /// Full per-layer connectivity and resolved lands for board inspection (vias and pads),
    /// including boards whose pads/vias do not carry `unconnected_inner`. Memoised per snapshot,
    /// so every inspection entry point on one snapshot shares one pass.
    pub(crate) fn for_inspection(view: BoardView<'_>) -> Arc<Self> {
        let order = view.copper_order();
        if order.is_empty() || (view.vias().is_empty() && view.project().board.footprints().is_empty()) {
            return Arc::default();
        }
        Self::current(view)
    }

    /// The memoised resolution of this snapshot when one is held, without computing anything.
    pub(crate) fn cached(view: BoardView<'_>, fill: Option<&Arc<fill::Fill>>) -> Option<Arc<Self>> {
        Cache::lock(view.project()).find(&Key::with_fill(view, fill))
    }

    /// Look the snapshot's resolution up, or compute and publish it synchronously.
    fn current(view: BoardView<'_>) -> Arc<Self> {
        let (key, fill) = Key::of(view);
        if let Some(pinned) = pinned(&key) {
            return pinned;
        }
        if let Some(hit) = Cache::lock(view.project()).find(&key) {
            return hit;
        }
        // This path is an unbudgeted whole-board island pass; the regression counter sees it.
        #[cfg(test)]
        {
            crate::board::track::WHOLE_BOARD_ISLANDS.set(crate::board::track::WHOLE_BOARD_ISLANDS.get() + 1);
            SYNCHRONOUS_RESOLUTIONS.set(SYNCHRONOUS_RESOLUTIONS.get() + 1);
        }
        let mut work = Work::with_key(view, key, fill);
        while !work.step(view, usize::MAX) {}
        work.publish(view)
    }

    /// Resolved layers for `via`, falling back to static copper lands when not in the map.
    pub(crate) fn via_layers(&self, via: &Via, order: &[Uuid]) -> Vec<ResolvedViaLayer> {
        if let Some(resolved) = self.vias.get(&via.id) {
            return resolved.clone();
        }
        order
            .iter()
            .copied()
            .filter(|&layer| via.reaches(layer))
            .map(|layer| ResolvedViaLayer { layer, connected: false, land_diameter_nm: via.copper_diameter_on(order, layer) })
            .collect()
    }

    /// Resolved copper land diameter for `via` on `layer`, or `None` when omitted.
    pub(crate) fn via_copper_diameter_on(&self, via: &Via, order: &[Uuid], layer: Uuid) -> Option<i64> {
        if let Some(resolved) = self.vias.get(&via.id) {
            return resolved.iter().find(|entry| entry.layer == layer).and_then(|entry| entry.land_diameter_nm);
        }
        via.copper_diameter_on(order, layer)
    }

    /// Resolved conductive diameter for `via` on `layer`: copper land diameter when present,
    /// else `via.drill_nm` (the plated barrel).
    pub(crate) fn via_conductive_diameter_on(&self, via: &Via, order: &[Uuid], layer: Uuid) -> i64 {
        self.via_copper_diameter_on(via, order, layer).unwrap_or(via.drill_nm)
    }

    /// Group copper layers that carry a resolved copper land by diameter, omitting layers with no land.
    pub(crate) fn via_grouped_copper_lands(&self, via: &Via, order: &[Uuid]) -> Vec<(i64, Vec<Uuid>)> {
        if let Some(resolved) = self.vias.get(&via.id) {
            let mut groups: BTreeMap<i64, Vec<Uuid>> = BTreeMap::new();
            for entry in resolved {
                if let Some(diameter) = entry.land_diameter_nm {
                    groups.entry(diameter).or_default().push(entry.layer);
                }
            }
            return groups.into_iter().collect();
        }
        via.grouped_copper_lands(order)
    }

    /// Group every copper layer in `order` by resolved conductive diameter (land or plated barrel).
    pub(crate) fn via_conductive_layer_groups(&self, via: &Via, order: &[Uuid]) -> Vec<(i64, Vec<Uuid>)> {
        if let Some(resolved) = self.vias.get(&via.id) {
            let mut groups: BTreeMap<i64, Vec<Uuid>> = BTreeMap::new();
            for entry in resolved {
                groups.entry(entry.land_diameter_nm.unwrap_or(via.drill_nm)).or_default().push(entry.layer);
            }
            return groups.into_iter().collect();
        }
        via.conductive_layer_groups(order)
    }

    /// Largest resolved conductive diameter of `via` across all copper layers.
    pub(crate) fn via_max_copper_diameter_nm(&self, via: &Via, order: &[Uuid]) -> i64 {
        if let Some(resolved) = self.vias.get(&via.id) {
            return resolved.iter().map(|entry| entry.land_diameter_nm.unwrap_or(via.drill_nm)).max().unwrap_or(via.diameter_nm);
        }
        via.max_copper_diameter_nm(order)
    }

    /// Per-via conductive layer groups aligned 1:1 with `vias`, for `CopperItems::via_groups`.
    pub(crate) fn via_conductive_groups_slice(&self, vias: &[Via], order: &[Uuid]) -> Vec<Vec<(i64, Vec<Uuid>)>> {
        vias.iter().map(|via| self.via_conductive_layer_groups(via, order)).collect()
    }

    /// Resolved layers for a placed pad, if present in this resolution.
    pub(crate) fn pad_layers(&self, footprint_id: &str, pad_number: &str) -> Option<&[ResolvedPadLayer]> {
        self.pads.get(&(footprint_id.to_owned(), pad_number.to_owned())).map(Vec::as_slice)
    }
}

/// Identity of every immutable input a resolution reads. Weak allocation identities prevent
/// ABA while allowing old project history to be released, as in the fill cache.
#[derive(Clone, Debug)]
struct Key {
    target: Option<BoardTarget>,
    board: Weak<Board>,
    components: Weak<BTreeMap<u64, crate::PartInstance>>,
    sheets: Weak<Vec<crate::sheets::SchematicSheet>>,
    units: Weak<BTreeMap<(u64, String), u64>>,
    pin_functions: Weak<crate::pin_functions::Selections>,
    nets: Weak<crate::nets::Registry>,
    classes: Weak<crate::net_classes::Catalog>,
    /// The completed fill the resolution counted pour connections from, if any.
    fill: Option<Weak<fill::Fill>>,
}

impl Key {
    /// Capture the snapshot's identities and the completed fill the resolution must read.
    fn of(view: BoardView<'_>) -> (Self, Option<Arc<fill::Fill>>) {
        let fill = view.filled_zones().and_then(Result::ok);
        (Self::with_fill(view, fill.as_ref()), fill)
    }

    /// A check uses its captured fill even if another session replaces the live slot.
    fn with_fill(view: BoardView<'_>, fill: Option<&Arc<fill::Fill>>) -> Self {
        let project = view.project();
        Self {
            target: Some(view.target),
            board: Arc::downgrade(&project.board),
            components: Arc::downgrade(&project.components),
            sheets: Arc::downgrade(&project.sheets),
            units: Arc::downgrade(&project.units),
            pin_functions: Arc::downgrade(&project.pin_functions),
            nets: Arc::downgrade(&project.net_registry),
            classes: Arc::downgrade(&project.net_classes),
            fill: fill.map(Arc::downgrade),
        }
    }

    /// The same authored and electrical inputs, whatever fill was read.
    fn same_inputs(&self, other: &Self) -> bool {
        self.target == other.target
            && Weak::ptr_eq(&self.board, &other.board)
            && Weak::ptr_eq(&self.components, &other.components)
            && Weak::ptr_eq(&self.sheets, &other.sheets)
            && Weak::ptr_eq(&self.units, &other.units)
            && Weak::ptr_eq(&self.pin_functions, &other.pin_functions)
            && Weak::ptr_eq(&self.nets, &other.nets)
            && Weak::ptr_eq(&self.classes, &other.classes)
    }

    /// Exactly the same inputs, including the completed fill.
    fn same(&self, other: &Self) -> bool {
        self.same_inputs(other)
            && match (&self.fill, &other.fill) {
                (None, None) => true,
                (Some(a), Some(b)) => Weak::ptr_eq(a, b),
                _ => false,
            }
    }
}

/// Whether any via or any placed pad of one board allocation carries a dynamic policy.
#[derive(Clone, Copy, Debug)]
struct Dynamic {
    vias: bool,
    pads: bool,
}

/// One disposable inner-land cache per project history, shared like the graphics and fill
/// caches. The dynamic-policy flags are keyed by the board allocation alone. Resolutions are
/// found by their full input key while anyone holds them; the cache itself keeps the `RECENT`
/// newest alive, so a snapshot and the candidate of an edit check do not evict each other.
/// Lookups hold the lock only to compare keys; resolution work runs after releasing it.
#[derive(Debug, Default)]
pub(crate) struct Cache {
    flags: Option<(Weak<Board>, Dynamic)>,
    entries: Vec<(Key, Weak<InnerLandResolution>)>,
    recent: VecDeque<(Weak<Board>, Arc<InnerLandResolution>)>,
}

impl Cache {
    fn lock(project: &Project) -> std::sync::MutexGuard<'_, Self> {
        project.board_inner_lands.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn find(&self, key: &Key) -> Option<Arc<InnerLandResolution>> {
        self.entries.iter().find(|(entry, _)| entry.same(key)).and_then(|(_, resolution)| resolution.upgrade())
    }

    fn find_by_fill_ptr(&self, base_key: &Key, fill: *const fill::Fill) -> Option<Arc<InnerLandResolution>> {
        self.entries
            .iter()
            .find(|(entry, _)| {
                entry.same_inputs(base_key) && entry.fill.as_ref().and_then(Weak::upgrade).is_some_and(|arc| std::ptr::eq(arc.as_ref(), fill))
            })
            .and_then(|(_, resolution)| resolution.upgrade())
    }

    /// Publish a finished resolution, dropping entries whose board or resolution nobody holds.
    /// Keep at most one strong recent slot per board allocation so a post-reconcile or post-fill
    /// resolution for the current board replaces its earlier slot without evicting the undo snapshot.
    fn publish(&mut self, key: Key, resolution: &Arc<InnerLandResolution>) {
        self.recent.retain(|(board, held)| board.strong_count() > 0 && !Weak::ptr_eq(board, &key.board) && !Arc::ptr_eq(held, resolution));
        self.recent.push_front((key.board.clone(), resolution.clone()));
        self.recent.truncate(RECENT);
        self.entries.retain(|(entry, held)| entry.board.strong_count() > 0 && held.strong_count() > 0 && !entry.same(&key));
        self.entries.push((key, Arc::downgrade(resolution)));
    }
}

// A resumable checker step pins its own captured resolution, so every derived lookup inside that
// step (dimensions, rule areas, placements) reads it instead of resolving again when the fill
// completes during the check. Only lookups with the same authored and electrical inputs match.
thread_local! {
    static PINNED: std::cell::RefCell<Vec<(Key, Arc<InnerLandResolution>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn pinned(key: &Key) -> Option<Arc<InnerLandResolution>> {
    PINNED.with(|pins| pins.borrow().iter().rev().find(|(pinned, _)| pinned.same_inputs(key)).map(|(_, resolution)| resolution.clone()))
}

/// Keeps an explicit-fill dynamic inner-land resolution pinned on this thread until dropped.
pub struct InnerLandPin(#[allow(dead_code)] Pin);

/// Keeps a resolution pinned for lookups of its snapshot on this thread until dropped.
pub(crate) struct Pin(bool);

impl Pin {
    /// Pin `resolution` for `view`'s snapshot; `None` pins nothing.
    pub(crate) fn new(view: BoardView<'_>, resolution: Option<&Arc<InnerLandResolution>>) -> Self {
        let Some(resolution) = resolution else { return Self(false) };
        let (key, _) = Key::of(view);
        PINNED.with(|pins| pins.borrow_mut().push((key, resolution.clone())));
        Self(true)
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        if self.0 {
            PINNED.with(|pins| pins.borrow_mut().pop());
        }
    }
}

enum UnconnectedInnerPolicy {
    Same,
    None,
    Shape(PadLand),
}

/// One placed physical pad captured for resolution, with its static land per copper layer.
struct PadRecord {
    key: (String, String),
    name: String,
    through_hole: bool,
    layers: Vec<Uuid>,
    lands: Vec<Option<PadLand>>,
    drill: Option<PadContour>,
    net_membership: Option<usize>,
}

/// One copper item on one layer, as indexed for contact queries.
enum Feature {
    Track { node: usize, start: Point, end: Point, half_width: f64, contour: PadContour },
    Arc { node: usize, geom: ArcGeometry },
    Zone { zone: usize, island: usize },
    Pad { node: usize, contour: PadContour },
    Via { node: usize, contour: PadContour },
}

/// Every copper item of one layer under one four-axis bounds tree.
struct LayerIndex {
    features: Vec<Feature>,
    index: PairIndex,
}

/// One stage's contact-query cursor and the bounds-tree records it has visited in this step.
#[derive(Default)]
struct Probe {
    search: Search,
    visits: usize,
}

/// One currently-unconnected inner-layer via or pad that a newly restored neighbor may wake.
enum PropagateCandidate {
    Via { via_idx: usize, node: usize, layer_idx: usize, contour: PadContour },
    Pad { pad_idx: usize, node: usize, layer_idx: usize, contour: PadContour },
}

/// Four-axis bounds tree of currently-unconnected inner-layer candidates on one copper layer.
struct CandidateIndex {
    items: Vec<PropagateCandidate>,
    index: PairIndex,
}

/// One newly restored dynamic via or pad land to propagate across layer-local neighbors.
struct RestoredSeed {
    node: usize,
    own_pad: Option<(String, String)>,
    layer: Uuid,
    contour: PadContour,
}

/// Phases of one resumable resolution.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Footprints,
    Prepare,
    Islands,
    Index,
    Vias,
    Pads,
    Propagate,
    Done,
}

/// Node and island facts of the baseline island build.
#[derive(Default)]
struct Islands {
    via_start: usize,
    node_island: Vec<usize>,
    island_net: Vec<Option<usize>>,
    island_conflict: Vec<bool>,
    island_unresolved: Vec<bool>,
    island_persistent: Vec<Option<Uuid>>,
    persistent_map: BTreeMap<usize, Option<Uuid>>,
    pad_node: BTreeMap<(String, String), usize>,
}

impl Islands {
    /// Whether nodes `a` and `b` can connect: both on the same resolved net, or both in one
    /// baseline island without conflicting nets. Opposite-net copper never connects.
    fn same_net(&self, a: usize, b: usize) -> bool {
        let (ia, ib) = (self.node_island[a], self.node_island[b]);
        match (self.island_net[ia], self.island_net[ib]) {
            (Some(na), Some(nb)) => na == nb,
            _ => ia == ib && !self.island_conflict[ia],
        }
    }

    /// Whether a track or arc ending on an inner land can connect to `a` without crossing known
    /// foreign-net copper: neither baseline island has a net conflict or unresolved assignment,
    /// and they do not belong to two distinct known nets.
    fn compatible_endpoint(&self, a: usize, b: usize) -> bool {
        let (ia, ib) = (self.node_island[a], self.node_island[b]);
        if self.island_conflict[ia] || self.island_conflict[ib] || self.island_unresolved[ia] || self.island_unresolved[ib] {
            return false;
        }
        match (self.island_net[ia], self.island_net[ib]) {
            (Some(na), Some(nb)) => na == nb,
            _ => true,
        }
    }
}

/// Whether either end cap of a track or arc touches `contour`.
fn endpoint_touches(start: Point, end: Point, half_width: f64, contour: &PadContour) -> bool {
    PadContour::capsule(start, start, half_width).touches(contour) || PadContour::capsule(end, end, half_width).touches(contour)
}

/// One resumable resolution of one snapshot. Each [`Work::step`] must receive a view of the
/// snapshot the work was created from. Its work per step:
/// - placements: at most 32 projected (with their pads and baseline lands);
/// - preparation: one linear pass over arcs and vias and the island builder's index build,
///   the same bounds as the checker's own preparation step;
/// - islands: the baseline island builder advanced by `budget` index visits;
/// - index: island grouping, net membership and one bounds tree per copper layer, O(n log n);
/// - vias, then pads: whole items until `budget` index visits are spent; one item's layer
///   queries are never split, so a step exceeds `budget` by at most one item's queries;
/// - propagate: layer-local fixed point over newly restored dynamic lands until `budget` index
///   visits are spent; each `(item, inner_layer)` transitions at most once (`false -> true`).
pub(crate) struct Work {
    key: Key,
    fill: Option<Arc<fill::Fill>>,
    stage: Stage,
    order: Vec<Uuid>,
    inner: BTreeSet<Uuid>,
    next_footprint: usize,
    policies: BTreeMap<(String, String), UnconnectedInnerPolicy>,
    pads: Vec<PadRecord>,
    lands: Vec<Land>,
    arcs: Vec<ArcTrack>,
    arc_geoms: Vec<ArcGeometry>,
    via_groups: Vec<ViaConductiveGroups>,
    builder: Option<IslandBuilder>,
    islands: Islands,
    layers: BTreeMap<Uuid, LayerIndex>,
    pad_process: BTreeMap<String, (crate::board::pad_process::Process, bool)>,
    zone_options: Vec<Option<crate::board::zones::Options>>,
    propagate_queue: VecDeque<RestoredSeed>,
    candidates: Option<BTreeMap<Uuid, CandidateIndex>>,
    probe: Probe,
    cursor: usize,
    resolved: InnerLandResolution,
}

impl Work {
    /// Capture one snapshot's resolution without doing any geometry work.
    pub(crate) fn new(view: BoardView<'_>, fill: Option<Arc<fill::Fill>>) -> Self {
        Self::with_key(view, Key::with_fill(view, fill.as_ref()), fill)
    }

    fn with_key(view: BoardView<'_>, key: Key, fill: Option<Arc<fill::Fill>>) -> Self {
        let order = view.copper_order();
        let inner = if order.len() > 2 { order[1..order.len() - 1].iter().copied().collect() } else { BTreeSet::new() };
        let stage = if order.is_empty() { Stage::Done } else { Stage::Footprints };
        Self {
            key,
            fill,
            stage,
            order,
            inner,
            next_footprint: 0,
            policies: BTreeMap::new(),
            pads: Vec::new(),
            lands: Vec::new(),
            arcs: Vec::new(),
            arc_geoms: Vec::new(),
            via_groups: Vec::new(),
            builder: None,
            islands: Islands::default(),
            layers: BTreeMap::new(),
            pad_process: BTreeMap::new(),
            zone_options: Vec::new(),
            propagate_queue: VecDeque::new(),
            candidates: None,
            probe: Probe::default(),
            cursor: 0,
            resolved: InnerLandResolution::default(),
        }
    }

    /// Advance by at most `budget` units of the current stage (see [`Work`]); `true` when done.
    /// A zero budget does no work.
    pub(crate) fn step(&mut self, view: BoardView<'_>, budget: usize) -> bool {
        let fill = self.fill.clone();
        self.step_with(view, fill.as_deref(), budget)
    }

    fn step_with(&mut self, view: BoardView<'_>, fill: Option<&fill::Fill>, budget: usize) -> bool {
        if budget == 0 || self.stage == Stage::Done {
            return self.stage == Stage::Done;
        }
        match self.stage {
            Stage::Footprints => self.project_footprints(view, budget),
            Stage::Prepare => self.prepare(view),
            Stage::Islands => {
                if self.builder.as_mut().is_none_or(|builder| builder.step(budget)) {
                    self.stage = Stage::Index;
                }
            }
            Stage::Index => self.index(view, fill),
            Stage::Vias => self.resolve_vias(view, fill, budget),
            Stage::Pads => self.resolve_pads(fill, budget),
            Stage::Propagate => self.resolve_propagate(view, budget),
            Stage::Done => {}
        }
        self.stage == Stage::Done
    }

    /// Finish and publish the resolution for its snapshot. Unfinished work is completed first.
    pub(crate) fn publish(mut self, view: BoardView<'_>) -> Arc<InnerLandResolution> {
        while !self.step(view, usize::MAX) {}
        let resolution = Arc::new(std::mem::take(&mut self.resolved));
        Cache::lock(view.project()).publish(self.key, &resolution);
        resolution
    }

    /// Project one range of placements with static lands, capture each pad's authored policy,
    /// and keep the baseline lands where dynamic pads take their unconnected fallback.
    fn project_footprints(&mut self, view: BoardView<'_>, budget: usize) {
        let project = view.project();
        let count = budget.min(FOOTPRINTS_PER_STEP);
        for footprint in project.board.footprints().iter().skip(self.next_footprint).take(count) {
            let definition = project.board.definition_for(footprint);
            let fp_id = format!("footprint-{}", footprint.id);
            for (pad_num, _, physical) in footprint.projected_pads(definition) {
                let Some(physical) = physical else { continue };
                let Some(policy) = physical.pad_stack.as_ref().and_then(|s| s.unconnected_inner.as_ref()) else { continue };
                let resolved_policy = match policy {
                    UnconnectedInner::Same => UnconnectedInnerPolicy::Same,
                    UnconnectedInner::None => UnconnectedInnerPolicy::None,
                    UnconnectedInner::Shape { land } => match land.place_on(physical.center, footprint) {
                        Some(placed_land) => UnconnectedInnerPolicy::Shape(placed_land),
                        None => UnconnectedInnerPolicy::Same,
                    },
                };
                self.policies.insert((fp_id.clone(), pad_num.as_str().to_owned()), resolved_policy);
            }
        }
        for footprint in view.raw_footprints_range(self.next_footprint, count) {
            for pad in &footprint.pads {
                let Some(CopperLayers::Resolved { layers, .. }) = &pad.copper_layers else { continue };
                self.pads.push(PadRecord {
                    key: (footprint.id.clone(), pad.number.clone()),
                    name: format!("{}:{}", footprint.id, pad.number),
                    through_hole: pad.drill_nm.is_some() || pad.plated_slot.is_some(),
                    layers: layers.clone(),
                    lands: layers.iter().map(|&layer| pad.copper_land_on(layer)).collect(),
                    drill: pad.drill_nm.map(|d| PadContour::capsule(pad.center, pad.center, d as f64 / 2.0)),
                    net_membership: pad.net_membership,
                });
            }
            let baseline = self.baseline_footprint(footprint);
            self.lands.extend(lands_from_footprints(std::iter::once(baseline)));
        }
        self.next_footprint = self.next_footprint.saturating_add(count);
        if self.next_footprint >= project.board.footprints().len() {
            self.stage = Stage::Prepare;
        }
    }

    /// Dynamic pads take their unconnected fallback (barrel for `None`, fallback land for
    /// `Shape`) on inner layers in the baseline, so opposite-net tracks passing near a removed
    /// inner land do not cause a false baseline short.
    fn baseline_footprint<'f>(&self, mut footprint: crate::board::view::FootprintView<'f>) -> crate::board::view::FootprintView<'f> {
        if self.inner.is_empty() || self.policies.is_empty() {
            return footprint;
        }
        let id = footprint.id.clone();
        for pad in &mut footprint.pads {
            let Some(policy) = self.policies.get(&(id.clone(), pad.number.clone())) else { continue };
            if matches!(policy, UnconnectedInnerPolicy::Same) {
                continue;
            }
            let Some(CopperLayers::Resolved { layers, .. }) = &pad.copper_layers else { continue };
            let inner_pad_layers: Vec<Uuid> = layers.iter().copied().filter(|l| self.inner.contains(l)).collect();
            for layer in inner_pad_layers {
                // Only apply fallback if the layer has a normal connected land (not explicitly omitted).
                if pad.copper_land_on(layer).is_none() {
                    continue;
                }
                let replacement = match policy {
                    UnconnectedInnerPolicy::Same => continue,
                    UnconnectedInnerPolicy::None => None,
                    UnconnectedInnerPolicy::Shape(land) => Some(land.clone()),
                };
                let stack = pad.stack.get_or_insert_with(Default::default);
                if let Some((_, slot)) = stack.copper.iter_mut().find(|(id, _)| *id == layer) {
                    *slot = replacement;
                } else {
                    stack.copper.push((layer, replacement));
                }
            }
        }
        footprint
    }

    /// Valid arcs, baseline via groups and the baseline island builder.
    fn prepare(&mut self, view: BoardView<'_>) {
        // Keep only geometrically valid arcs so malformed arcs never panic inspection.
        for arc in view.arc_tracks() {
            if let Ok(geom) = ArcGeometry::from_track(arc) {
                self.arcs.push(arc.clone());
                self.arc_geoms.push(geom);
            }
        }
        // Baseline via conductive groups: use the unconnected fallback on inner layers for dynamic vias.
        let order = &self.order;
        self.via_groups = view
            .vias()
            .iter()
            .map(|via| {
                let mut groups: BTreeMap<i64, Vec<Uuid>> = BTreeMap::new();
                let policy = via.pad_stack.as_deref().and_then(|s| s.unconnected_inner);
                for &layer in order.iter().filter(|&&layer| via.reaches(layer)) {
                    let static_diam = via.copper_diameter_on(order, layer);
                    let diam = match (self.inner.contains(&layer), static_diam) {
                        (true, Some(base_diam)) => match policy {
                            Some(ViaUnconnectedInner::None) => via.drill_nm,
                            Some(ViaUnconnectedInner::Circle { diameter_nm }) => diameter_nm,
                            None | Some(ViaUnconnectedInner::Same) => base_diam,
                        },
                        (_, Some(base_diam)) => base_diam,
                        (_, None) => via.drill_nm,
                    };
                    groups.entry(diam).or_default().push(layer);
                }
                groups.into_iter().collect()
            })
            .collect();
        let items = CopperItems {
            lands: &self.lands,
            tracks: view.tracks(),
            vias: view.vias(),
            arcs: &self.arcs,
            copper_order: &self.order,
            via_groups: Some(&self.via_groups),
        };
        self.builder = Some(IslandBuilder::with_arc_geometries(items, &self.arc_geoms));
        self.stage = Stage::Islands;
    }

    /// Group the baseline islands, resolve their nets, and index every layer's copper.
    fn index(&mut self, view: BoardView<'_>, fill: Option<&fill::Fill>) {
        let project = view.project();
        let (tracks, vias) = (view.tracks(), view.vias());
        let items = CopperItems { lands: &self.lands, tracks, vias, arcs: &self.arcs, copper_order: &self.order, via_groups: Some(&self.via_groups) };
        let Some(builder) = self.builder.take() else {
            self.stage = Stage::Done;
            return;
        };
        let (_copper, members) = builder.finish_with_arcs(items);

        let track_start = self.lands.len();
        let via_start = track_start + tracks.len();
        let arc_start = via_start + vias.len();
        let total_nodes = arc_start + self.arcs.len();

        let intent = project.board_intent_memberships();
        let intrinsic = crate::board::via_nets::node_membership_with_arcs(project, items, &intent);
        let persistent_map = fill::persistent_memberships(view).unwrap_or_default();

        // Map every node to its baseline island, resolved single net index, conflict state,
        // and persistent net UUID (for zone matching).
        let mut islands = Islands {
            via_start,
            node_island: vec![0usize; total_nodes],
            island_net: vec![None; members.len()],
            island_conflict: vec![false; members.len()],
            island_unresolved: vec![false; members.len()],
            island_persistent: vec![None; members.len()],
            persistent_map,
            pad_node: BTreeMap::new(),
        };
        for (island_idx, nodes) in members.iter().enumerate() {
            let unresolved = nodes
                .iter()
                .filter_map(|n| n.checked_sub(via_start).and_then(|i| vias.get(i)))
                .any(|v| v.net_assignment.is_some_and(|a| project.via_net_state(a) != "active"));
            let ids: BTreeSet<usize> = nodes.iter().filter_map(|&n| intrinsic.get(n).copied().flatten()).collect();
            islands.island_conflict[island_idx] = ids.len() > 1;
            islands.island_unresolved[island_idx] = unresolved;
            let single = if !unresolved && ids.len() == 1 { ids.first().copied() } else { None };
            islands.island_net[island_idx] = single;
            islands.island_persistent[island_idx] = single.and_then(|m| islands.persistent_map.get(&m).copied().flatten());
            for &n in nodes {
                if n < total_nodes {
                    islands.node_island[n] = island_idx;
                }
            }
        }
        // Each pad key's first baseline land node (every group of a pad is joined in the same
        // baseline island by `join_plated_lands`).
        for (idx, land) in self.lands.iter().enumerate() {
            islands.pad_node.entry(land.key.clone()).or_insert(idx);
        }
        self.islands = islands;

        // One bounds tree per copper layer over its tracks, arcs, filled zone islands, pads and vias.
        let mut features: BTreeMap<Uuid, (Vec<Feature>, Vec<Bounds>)> = BTreeMap::new();
        let mut add = |layer: Uuid, feature: Feature, bounds: Bounds| {
            let (list, all) = features.entry(layer).or_default();
            list.push(feature);
            all.push(bounds);
        };
        for (idx, track) in tracks.iter().enumerate() {
            let half_width = track.width_nm as f64 / 2.0;
            let contour = PadContour::capsule(track.start, track.end, half_width);
            let bounds = Bounds::from_contour(&contour);
            add(track.layer, Feature::Track { node: track_start + idx, start: track.start, end: track.end, half_width, contour }, bounds);
        }
        for (idx, (arc, geom)) in self.arcs.iter().zip(&self.arc_geoms).enumerate() {
            add(arc.layer, Feature::Arc { node: arc_start + idx, geom: *geom }, Bounds::from_arc(geom));
        }
        if let Some(fill) = fill {
            self.pad_process = crate::board::pad_process::projected(view, |process| process.zone_connection.is_some());
            self.zone_options = fill
                .zones
                .iter()
                .map(|zf| view.zones().iter().find(|z| z.id == zf.id).and_then(|z| view.project().effective_zone_options(z).ok()))
                .collect();
            for (zone_idx, zone) in fill.zones.iter().enumerate() {
                for (island_idx, island) in zone.islands.iter().enumerate() {
                    if let Some(bounds) = island.region.bounds_nm() {
                        add(zone.layer, Feature::Zone { zone: zone_idx, island: island_idx }, Bounds::from_xy(bounds));
                    }
                }
            }
        }
        for (idx, land) in self.lands.iter().enumerate() {
            let contour = land.contour();
            let bounds = Bounds::from_contour(&contour);
            for &layer in &land.layers {
                add(layer, Feature::Pad { node: idx, contour: contour.clone() }, bounds);
            }
        }
        for (idx, (via, groups)) in vias.iter().zip(&self.via_groups).enumerate() {
            for (diam, layers) in groups {
                let contour = PadContour::capsule(via.at, via.at, *diam as f64 / 2.0);
                let bounds = Bounds::from_contour(&contour);
                for &layer in layers {
                    add(layer, Feature::Via { node: via_start + idx, contour: contour.clone() }, bounds);
                }
            }
        }
        self.layers =
            features.into_iter().map(|(layer, (features, bounds))| (layer, LayerIndex { features, index: PairIndex::from_bounds(bounds) })).collect();
        self.cursor = 0;
        self.stage = Stage::Vias;
    }

    /// Whether same-net-compatible copper (or a same-net zone island) touches `contour` on
    /// `layer`. Only items whose four-axis bounds meet the contour's are tested; the probe
    /// counts the bounds-tree records visited. Exclude the query via by node and all
    /// groups of the query pad by key, but allow other same-net conductors.
    #[allow(clippy::too_many_arguments)]
    fn touches(
        &self,
        fill: Option<&fill::Fill>,
        node: usize,
        persistent: Option<Uuid>,
        own_pad: Option<&PadRecord>,
        layer: Uuid,
        contour: &PadContour,
        probe: &mut Probe,
    ) -> bool {
        let Some(layer_index) = self.layers.get(&layer) else { return false };
        let islands = &self.islands;
        let lands = &self.lands;
        layer_index.index.any_overlapping_counted(contour, &mut probe.search, &mut probe.visits, |item| match &layer_index.features[item] {
            Feature::Track { node: other, start, end, half_width, contour: track } => {
                if islands.same_net(node, *other) {
                    contour.touches(track)
                } else {
                    islands.compatible_endpoint(node, *other) && endpoint_touches(*start, *end, *half_width, contour)
                }
            }
            Feature::Arc { node: other, geom } => {
                if islands.same_net(node, *other) {
                    if contour.resolved_regions().is_some() { PadContour::from_arc(*geom).touches(contour) } else { geom.touches_contour(contour) }
                } else {
                    islands.compatible_endpoint(node, *other) && endpoint_touches(geom.start_point(), geom.end_point(), geom.half_width(), contour)
                }
            }
            Feature::Zone { zone, island } => fill.is_some_and(|fill| {
                let zf = &fill.zones[*zone];
                if persistent != Some(zf.net) {
                    return false;
                }
                if let Some(pad) = own_pad {
                    if zf.isolated_thermals.contains(&pad.name) {
                        return false;
                    }
                    if let Some(options) = self.zone_options.get(*zone).and_then(Option::as_ref) {
                        let process = self.pad_process.get(&pad.name).map_or_else(crate::board::pad_process::Process::default, |&(p, _)| p);
                        if process.resolve(options, pad.through_hole).0 == crate::board::zones::Connection::None {
                            return false;
                        }
                    }
                }
                fill::intersects_copper(&zf.islands[*island].region, contour, 0).unwrap_or(false)
            }),
            Feature::Pad { node: other, contour: pad } => {
                own_pad.is_none_or(|own| own.key != lands[*other].key) && islands.same_net(node, *other) && contour.touches(pad)
            }
            Feature::Via { node: other, contour: via } => node != *other && islands.same_net(node, *other) && contour.touches(via),
        })
    }

    /// Resolve whole vias, in board order, until `budget` index visits are spent.
    fn resolve_vias(&mut self, view: BoardView<'_>, fill: Option<&fill::Fill>, budget: usize) {
        let vias = view.vias();
        let mut probe = Probe { search: std::mem::take(&mut self.probe.search), visits: 0 };
        while self.cursor < vias.len() && probe.visits < budget {
            let via = &vias[self.cursor];
            let node = self.islands.via_start + self.cursor;
            // Match the pour's resolved copper graph, not the barrel-only baseline. A net
            // learned through a restored track endpoint applies on every reached layer. An
            // ambiguous or unknown pour net must not fall back to an assigned or nearby net.
            let persistent = fill.and_then(|fill| fill.via_nets.get(&via.id).copied());
            let policy = via.pad_stack.as_deref().and_then(|s| s.unconnected_inner);
            let mut new_seeds = Vec::new();
            let layers = self
                .order
                .iter()
                .copied()
                .filter(|&layer| via.reaches(layer))
                .map(|layer| {
                    let static_diam = via.copper_diameter_on(&self.order, layer);
                    let test_diam = static_diam.unwrap_or(via.drill_nm);
                    let test_contour = PadContour::capsule(via.at, via.at, test_diam as f64 / 2.0);
                    let connected = self.touches(fill, node, persistent, None, layer, &test_contour, &mut probe);
                    let land_diameter_nm = if !self.inner.contains(&layer) || connected || static_diam.is_none() {
                        static_diam
                    } else {
                        match policy {
                            None | Some(ViaUnconnectedInner::Same) => static_diam,
                            Some(ViaUnconnectedInner::None) => None,
                            Some(ViaUnconnectedInner::Circle { diameter_nm }) => Some(diameter_nm),
                        }
                    };
                    if connected
                        && self.inner.contains(&layer)
                        && let Some(restored_diam) = static_diam
                    {
                        let baseline_diam = match policy {
                            Some(ViaUnconnectedInner::None) => via.drill_nm,
                            Some(ViaUnconnectedInner::Circle { diameter_nm }) => diameter_nm,
                            None | Some(ViaUnconnectedInner::Same) => restored_diam,
                        };
                        if restored_diam != baseline_diam {
                            new_seeds.push(RestoredSeed { node, own_pad: None, layer, contour: test_contour });
                        }
                    }
                    ResolvedViaLayer { layer, connected, land_diameter_nm }
                })
                .collect();
            self.propagate_queue.extend(new_seeds);
            self.resolved.vias.insert(via.id, layers);
            self.cursor += 1;
        }
        #[cfg(test)]
        CONTACT_VISITS.set(CONTACT_VISITS.get() + probe.visits);
        self.probe = probe;
        if self.cursor >= vias.len() {
            self.cursor = 0;
            self.stage = Stage::Pads;
        }
    }

    /// Resolve whole placed pads, in board order, until `budget` index visits are spent.
    fn resolve_pads(&mut self, fill: Option<&fill::Fill>, budget: usize) {
        let mut probe = Probe { search: std::mem::take(&mut self.probe.search), visits: 0 };
        while self.cursor < self.pads.len() && probe.visits < budget {
            let pad = &self.pads[self.cursor];
            let pad_node = self.islands.pad_node.get(&pad.key).copied();
            let persistent = pad_node
                .and_then(|n| self.islands.island_persistent[self.islands.node_island[n]])
                .or_else(|| pad.net_membership.and_then(|m| self.islands.persistent_map.get(&m).copied().flatten()));
            let policy = self.policies.get(&pad.key);
            let dynamic_pad = matches!(policy, Some(UnconnectedInnerPolicy::None | UnconnectedInnerPolicy::Shape(_)));
            let mut new_seeds = Vec::new();
            let resolved = pad
                .layers
                .iter()
                .zip(&pad.lands)
                .map(|(&layer, static_land)| {
                    let test_contour = static_land.as_ref().map(PadLand::contour).or_else(|| pad.drill.clone());
                    let connected = match (pad_node, test_contour.as_ref()) {
                        (Some(node), Some(contour)) => self.touches(fill, node, persistent, Some(pad), layer, contour, &mut probe),
                        _ => false,
                    };
                    let land = if !self.inner.contains(&layer) || connected || static_land.is_none() {
                        static_land.clone()
                    } else {
                        match policy {
                            None | Some(UnconnectedInnerPolicy::Same) => static_land.clone(),
                            Some(UnconnectedInnerPolicy::None) => None,
                            Some(UnconnectedInnerPolicy::Shape(fallback)) => Some(fallback.clone()),
                        }
                    };
                    if connected
                        && dynamic_pad
                        && self.inner.contains(&layer)
                        && static_land.is_some()
                        && let (Some(node), Some(contour)) = (pad_node, test_contour)
                    {
                        new_seeds.push(RestoredSeed { node, own_pad: Some(pad.key.clone()), layer, contour });
                    }
                    ResolvedPadLayer { layer, connected, land }
                })
                .collect();
            self.resolved.pads.insert(pad.key.clone(), resolved);
            self.propagate_queue.extend(new_seeds);
            self.cursor += 1;
        }
        #[cfg(test)]
        CONTACT_VISITS.set(CONTACT_VISITS.get() + probe.visits);
        self.probe = probe;
        if self.cursor >= self.pads.len() {
            self.stage = if self.propagate_queue.is_empty() { Stage::Done } else { Stage::Propagate };
        }
    }

    /// Build a per-layer bounds index over currently-unconnected inner-layer vias and pads so
    /// newly restored dynamic lands propagate layer-locally to touching same-net neighbors.
    fn build_candidates(&mut self, view: BoardView<'_>) {
        let vias = view.vias();
        let active_layers: BTreeSet<Uuid> = self.propagate_queue.iter().map(|seed| seed.layer).collect();
        let mut by_layer: BTreeMap<Uuid, (Vec<PropagateCandidate>, Vec<Bounds>)> = BTreeMap::new();
        for (via_idx, via) in vias.iter().enumerate() {
            let Some(layers) = self.resolved.vias.get(&via.id) else { continue };
            let node = self.islands.via_start + via_idx;
            for (layer_idx, entry) in layers.iter().enumerate() {
                if entry.connected || !active_layers.contains(&entry.layer) {
                    continue;
                }
                let test_diam = via.copper_diameter_on(&self.order, entry.layer).unwrap_or(via.drill_nm);
                let contour = PadContour::capsule(via.at, via.at, test_diam as f64 / 2.0);
                let bounds = Bounds::from_contour(&contour);
                let (items, all) = by_layer.entry(entry.layer).or_default();
                items.push(PropagateCandidate::Via { via_idx, node, layer_idx, contour });
                all.push(bounds);
            }
        }
        for (pad_idx, pad) in self.pads.iter().enumerate() {
            let Some(node) = self.islands.pad_node.get(&pad.key).copied() else { continue };
            let Some(layers) = self.resolved.pads.get(&pad.key) else { continue };
            for (layer_idx, entry) in layers.iter().enumerate() {
                if entry.connected || !active_layers.contains(&entry.layer) {
                    continue;
                }
                let Some(contour) = pad.lands[layer_idx].as_ref().map(PadLand::contour).or_else(|| pad.drill.clone()) else {
                    continue;
                };
                let bounds = Bounds::from_contour(&contour);
                let (items, all) = by_layer.entry(entry.layer).or_default();
                items.push(PropagateCandidate::Pad { pad_idx, node, layer_idx, contour });
                all.push(bounds);
            }
        }
        self.candidates = Some(
            by_layer.into_iter().map(|(layer, (items, bounds))| (layer, CandidateIndex { items, index: PairIndex::from_bounds(bounds) })).collect(),
        );
    }

    /// Propagate restored dynamic lands through layer-local same-net neighbors until consistent,
    /// charging each bounds-tree visit to `budget`. Each `(item, inner_layer)` can transition from
    /// unconnected to connected at most once, so propagation terminates within the item count.
    fn resolve_propagate(&mut self, view: BoardView<'_>, budget: usize) {
        if self.propagate_queue.is_empty() {
            self.stage = Stage::Done;
            return;
        }
        if self.candidates.is_none() {
            self.build_candidates(view);
        }
        let vias = view.vias();
        let mut probe = Probe { search: std::mem::take(&mut self.probe.search), visits: 0 };
        let mut hits: Vec<usize> = Vec::new();
        while probe.visits < budget
            && let Some(seed) = self.propagate_queue.pop_front()
        {
            let Some(layer_candidates) = self.candidates.as_ref().and_then(|map| map.get(&seed.layer)) else {
                continue;
            };
            hits.clear();
            layer_candidates.index.for_each_overlapping_counted(&seed.contour, &mut probe.search, &mut probe.visits, |idx| {
                hits.push(idx);
            });
            for &idx in &hits {
                match &layer_candidates.items[idx] {
                    PropagateCandidate::Via { via_idx, node, layer_idx, contour } => {
                        if *node == seed.node || !self.islands.same_net(seed.node, *node) {
                            continue;
                        }
                        let via = &vias[*via_idx];
                        let Some(entry) = self.resolved.vias.get_mut(&via.id).and_then(|ls| ls.get_mut(*layer_idx)) else {
                            continue;
                        };
                        if entry.connected || !seed.contour.touches(contour) {
                            continue;
                        }
                        let static_diam = via.copper_diameter_on(&self.order, seed.layer);
                        entry.connected = true;
                        entry.land_diameter_nm = static_diam;
                        if let Some(restored_diam) = static_diam {
                            let policy = via.pad_stack.as_deref().and_then(|s| s.unconnected_inner);
                            let baseline_diam = match policy {
                                Some(ViaUnconnectedInner::None) => via.drill_nm,
                                Some(ViaUnconnectedInner::Circle { diameter_nm }) => diameter_nm,
                                None | Some(ViaUnconnectedInner::Same) => restored_diam,
                            };
                            if restored_diam != baseline_diam {
                                self.propagate_queue.push_back(RestoredSeed {
                                    node: *node,
                                    own_pad: None,
                                    layer: seed.layer,
                                    contour: contour.clone(),
                                });
                            }
                        }
                    }
                    PropagateCandidate::Pad { pad_idx, node, layer_idx, contour } => {
                        let pad = &self.pads[*pad_idx];
                        if seed.own_pad.as_ref().is_some_and(|own| own == &pad.key) || !self.islands.same_net(seed.node, *node) {
                            continue;
                        }
                        let Some(entry) = self.resolved.pads.get_mut(&pad.key).and_then(|ls| ls.get_mut(*layer_idx)) else {
                            continue;
                        };
                        if entry.connected || !seed.contour.touches(contour) {
                            continue;
                        }
                        let static_land = pad.lands[*layer_idx].clone();
                        entry.connected = true;
                        entry.land = static_land.clone();
                        if static_land.is_some()
                            && matches!(self.policies.get(&pad.key), Some(UnconnectedInnerPolicy::None | UnconnectedInnerPolicy::Shape(_)))
                        {
                            self.propagate_queue.push_back(RestoredSeed {
                                node: *node,
                                own_pad: Some(pad.key.clone()),
                                layer: seed.layer,
                                contour: contour.clone(),
                            });
                        }
                    }
                }
            }
        }
        #[cfg(test)]
        CONTACT_VISITS.set(CONTACT_VISITS.get() + probe.visits);
        self.probe = probe;
        if self.propagate_queue.is_empty() {
            self.candidates = None;
            self.stage = Stage::Done;
        }
    }
}

/// Whether any of `pads` carries a dynamic `unconnected_inner` policy.
fn any_dynamic_pad<'p>(mut pads: impl Iterator<Item = &'p crate::board::definition::RectPad>) -> bool {
    pads.any(crate::board::definition::RectPad::has_dynamic_unconnected_inner)
}

impl<'a> BoardView<'a> {
    /// Dynamic-policy flags of this board allocation, scanned once and then memoised.
    fn dynamic_unconnected_inner(self) -> Dynamic {
        let project = self.project();
        {
            let cache = Cache::lock(project);
            if let Some((board, flags)) = &cache.flags
                && std::ptr::eq(board.as_ptr(), Arc::as_ptr(&project.board))
            {
                return *flags;
            }
        }
        let board = &project.board;
        let pads =
            board.footprints().iter().any(|fp| fp.pad_overrides.values().any(crate::board::definition::RectPad::has_dynamic_unconnected_inner))
                || (board.definitions.values().any(|def| any_dynamic_pad(def.pads.iter()))
                    && board.footprints().iter().any(|fp| board.definition_for(fp).is_some_and(|def| any_dynamic_pad(def.pads.iter()))));
        let flags = Dynamic { vias: self.vias().iter().any(Via::has_dynamic_unconnected_inner), pads };
        Cache::lock(project).flags = Some((Arc::downgrade(board), flags));
        flags
    }

    /// Whether any via on this board carries a dynamic `unconnected_inner` policy (`none` or `circle`).
    pub(crate) fn has_dynamic_via_unconnected_inner(self) -> bool {
        self.dynamic_unconnected_inner().vias
    }

    /// Whether any placed pad on this board carries a dynamic `unconnected_inner` policy (`none` or `shape`).
    pub(crate) fn has_dynamic_pad_unconnected_inner(self) -> bool {
        self.dynamic_unconnected_inner().pads
    }

    /// Whether any via or placed pad on this board carries a dynamic `unconnected_inner` policy.
    pub fn has_dynamic_unconnected_inner(self) -> bool {
        let flags = self.dynamic_unconnected_inner();
        flags.vias || flags.pads
    }

    /// Resolve and pin dynamic inner lands against an explicit `fill` on this thread until the
    /// returned guard is dropped. Does nothing on boards without a dynamic inner-land policy.
    pub fn pin_inner_lands_with_fill(self, fill: Option<&fill::Fill>) -> InnerLandPin {
        if !self.has_dynamic_unconnected_inner() {
            return InnerLandPin(Pin(false));
        }
        let resolved = InnerLandResolution::for_fill_ref(self, fill);
        InnerLandPin(Pin::new(self, Some(&resolved)))
    }

    /// Dynamically resolved per-copper-layer land and connection status for one via.
    pub fn resolve_via_lands(self, via: &Via) -> Vec<ResolvedViaLayer> {
        let order = self.copper_order();
        if order.is_empty() {
            return Vec::new();
        }
        InnerLandResolution::for_inspection(self).via_layers(via, &order)
    }

    /// Dynamically resolved per-copper-layer land and connection status for one placed pad.
    pub fn resolve_pad_lands(self, footprint: &str, pad: &str) -> Option<Vec<ResolvedPadLayer>> {
        let order = self.copper_order();
        if order.is_empty() {
            return None;
        }
        InnerLandResolution::for_inspection(self).pad_layers(footprint, pad).map(|slice| slice.to_vec())
    }

    /// Dynamically resolved copper land diameter for `via` on `layer`, or `None` when omitted
    /// (explicitly or because `unconnected_inner: none` suppresses an unconnected inner layer).
    pub fn via_copper_diameter_on(self, via: &Via, layer: Uuid) -> Option<i64> {
        let order = self.copper_order();
        if !via.has_dynamic_unconnected_inner() {
            return via.copper_diameter_on(&order, layer);
        }
        InnerLandResolution::for_board(self).via_copper_diameter_on(via, &order, layer)
    }

    /// Dynamically resolved conductive diameter for `via` on `layer` (land diameter or plated barrel).
    pub fn via_conductive_diameter_on(self, via: &Via, layer: Uuid) -> i64 {
        let order = self.copper_order();
        if !via.has_dynamic_unconnected_inner() {
            return via.conductive_diameter_on(&order, layer).unwrap_or(via.drill_nm);
        }
        InnerLandResolution::for_board(self).via_conductive_diameter_on(via, &order, layer)
    }

    /// Dynamically resolved copper land groups `(diameter_nm, layers)` for `via`, omitting absent lands.
    pub fn via_grouped_copper_lands(self, via: &Via) -> Vec<(i64, Vec<Uuid>)> {
        let order = self.copper_order();
        if !via.has_dynamic_unconnected_inner() {
            return via.grouped_copper_lands(&order);
        }
        InnerLandResolution::for_board(self).via_grouped_copper_lands(via, &order)
    }

    /// Dynamically resolved conductive groups `(diameter_nm, layers)` covering every copper layer.
    pub fn via_conductive_layer_groups(self, via: &Via) -> Vec<(i64, Vec<Uuid>)> {
        let order = self.copper_order();
        if !via.has_dynamic_unconnected_inner() {
            return via.conductive_layer_groups(&order);
        }
        InnerLandResolution::for_board(self).via_conductive_layer_groups(via, &order)
    }

    /// Largest dynamically resolved conductive diameter of `via` across all copper layers.
    pub fn via_max_copper_diameter_nm(self, via: &Via) -> i64 {
        let order = self.copper_order();
        if !via.has_dynamic_unconnected_inner() {
            return via.max_copper_diameter_nm(&order);
        }
        InnerLandResolution::for_board(self).via_max_copper_diameter_nm(via, &order)
    }

    /// Batch-resolve copper land groups for every via on the board in one connectivity pass.
    /// Used by 3D rendering and Gerber/DRC passes to avoid per-via recomputation.
    pub fn resolve_all_via_copper_groups(self) -> BTreeMap<Uuid, Vec<(i64, Vec<Uuid>)>> {
        let order = self.copper_order();
        let resolved = InnerLandResolution::for_board(self);
        self.vias().iter().map(|via| (via.id, resolved.via_grouped_copper_lands(via, &order))).collect()
    }

    /// Batch-resolve the copper land diameter on one `layer` for every via in one pass.
    pub fn resolve_all_via_copper_diameters_on(self, layer: Uuid) -> BTreeMap<Uuid, Option<i64>> {
        let order = self.copper_order();
        let resolved = InnerLandResolution::for_board(self);
        self.vias().iter().map(|via| (via.id, resolved.via_copper_diameter_on(via, &order, layer))).collect()
    }

    /// Batch-resolve the 2D display diameter for every via on `active_layer` (or largest across
    /// all layers when `active_layer` is `None`) in one connectivity pass.
    pub fn resolve_all_via_display_diameters(self, active_layer: Option<Uuid>) -> BTreeMap<Uuid, i64> {
        let order = self.copper_order();
        let resolved = InnerLandResolution::for_board(self);
        self.vias()
            .iter()
            .map(|via| {
                let diameter = match active_layer {
                    Some(layer) if order.contains(&layer) => resolved.via_conductive_diameter_on(via, &order, layer),
                    _ => resolved.via_max_copper_diameter_nm(via, &order),
                };
                (via.id, diameter)
            })
            .collect()
    }

    /// Batch-resolve conductive layer groups for every via when any via carries a dynamic
    /// `unconnected_inner` policy; returns `None` otherwise so static paths allocate nothing.
    pub(crate) fn resolve_via_conductive_groups_if_dynamic(self) -> Option<Vec<ViaConductiveGroups>> {
        if !self.has_dynamic_via_unconnected_inner() {
            return None;
        }
        let order = self.copper_order();
        if order.is_empty() {
            return None;
        }
        Some(InnerLandResolution::for_board(self).via_conductive_groups_slice(self.vias(), &order))
    }
}
