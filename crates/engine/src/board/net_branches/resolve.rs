//! Snapshot-based Net Branch sizing resolution and contact-aware branch queries.
//!
//! Resolves per-layer track widths, via dimensions, conservative parallel via counts,
//! provenance, conflicts and warnings purely from an immutable board snapshot. Never
//! mutates electrical membership, never persists branch IDs on tracks or vias, and
//! never overrides net-scoped clearances.

use super::{
    NetBranch, PadRef,
    membership::{local_ids, split_counts},
};
use crate::{
    CommandError, Project,
    board::{
        Pad,
        arc::geometry::ArcGeometry,
        clearance::index::Tree as BoundsIndex,
        fill::{Fill, FillObservation, SlotStamp},
        geometry::Contour,
        power::{self, CopperClass, IPC2221_K_INNER, IPC2221_K_OUTER, voltage_drop::VIA_PLATING_RANGE_NM},
        route_length::signal_path::persistent_nets,
        rules::{Effective as EffectiveBoardRules, Source as BoardRuleSource},
        setup::{LayerPurpose, ThicknessBasis},
        track,
        via_nets::Memberships,
        view::BoardView,
    },
    design_rules::{Level, Mode, Rule},
    net_classes::{self, Property},
    nets::State,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Weak},
};
use uuid::Uuid;

const IPC2221_FORMULA: &str = "I = k * temp_rise_k^0.44 * area_mil2^0.725";

#[cfg(test)]
std::thread_local! {
    pub(super) static SNAPSHOT_INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static COPPER_QUERY_CANDIDATE_SHAPES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static COPPER_QUERY_BRANCHES_CHECKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reusable snapshot-scoped spatial, membership and lineage index for Net Branch queries.
/// Keyed by immutable allocation identity so repeated queries on the same snapshot avoid
/// rebuilding global indexes and touch only spatially overlapping copper and the contacted
/// net's branches.
pub(crate) struct BranchSnapshotIndex {
    board: Weak<crate::Board>,
    components: Weak<BTreeMap<u64, crate::PartInstance>>,
    sheets: Weak<Vec<crate::sheets::SchematicSheet>>,
    net_registry: Weak<crate::nets::Registry>,
    net_classes: Weak<net_classes::Catalog>,
    terminals: Option<crate::board::update::TerminalNets>,
    pub(crate) net_rules: std::sync::OnceLock<Result<Option<crate::board::class_rules::NetRules>, CommandError>>,
    fill_stamp: Option<SlotStamp>,

    all_copper_layers: Vec<Uuid>,
    track_bounds: Vec<[f64; 4]>,
    track_by_layer: BTreeMap<Uuid, (Vec<usize>, BoundsIndex)>,
    arc_bounds: Vec<[f64; 4]>,
    arc_by_layer: BTreeMap<Uuid, (Vec<usize>, BoundsIndex)>,
    via_bounds: Vec<[f64; 4]>,
    via_index: BoundsIndex,
    footprint_indices: Vec<usize>,
    footprint_index: BoundsIndex,
    zone_by_layer: BTreeMap<Uuid, (Vec<(usize, usize)>, BoundsIndex)>,

    nets: BTreeMap<usize, Uuid>,
    net_to_membership: BTreeMap<Uuid, usize>,
    locals: BTreeSet<Uuid>,
    splits: BTreeMap<Uuid, u32>,
    accepted_intent: Memberships,
    branches_by_net: BTreeMap<Uuid, Vec<usize>>,
    branches_by_pad: BTreeMap<PadRef, Vec<usize>>,
}

impl std::fmt::Debug for BranchSnapshotIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BranchSnapshotIndex")
            .field("tracks", &self.track_bounds.len())
            .field("arcs", &self.arc_bounds.len())
            .field("vias", &self.via_bounds.len())
            .field("footprints", &self.footprint_indices.len())
            .finish_non_exhaustive()
    }
}

impl BranchSnapshotIndex {
    fn matches(&self, project: &Project, fill_stamp: Option<&SlotStamp>) -> bool {
        self.board.as_ptr() == Arc::as_ptr(&project.board)
            && self.components.as_ptr() == Arc::as_ptr(&project.components)
            && self.sheets.as_ptr() == Arc::as_ptr(&project.sheets)
            && self.net_registry.as_ptr() == Arc::as_ptr(&project.net_registry)
            && self.net_classes.as_ptr() == Arc::as_ptr(&project.net_classes)
            && self.fill_stamp.as_ref() == fill_stamp
    }

    fn build(view: BoardView<'_>, fill_stamp: Option<SlotStamp>, ready_fill: Option<&Fill>) -> Result<Self, CommandError> {
        #[cfg(test)]
        SNAPSHOT_INDEX_BUILDS.with(|c| c.set(c.get() + 1));

        let project = view.project();
        let all_copper_layers: Vec<Uuid> =
            view.layers().into_iter().filter(|record| record.purpose == LayerPurpose::Copper).map(|record| record.id).collect();

        // Tracks grouped by copper layer.
        let tracks = view.tracks();
        let mut track_bounds = Vec::with_capacity(tracks.len());
        let mut track_groups: BTreeMap<Uuid, (Vec<usize>, Vec<[f64; 4]>)> = BTreeMap::new();
        for (i, t) in tracks.iter().enumerate() {
            let half = t.width_nm as f64 / 2.0;
            let b = [
                t.start.x_nm.min(t.end.x_nm) as f64 - half,
                t.start.y_nm.min(t.end.y_nm) as f64 - half,
                t.start.x_nm.max(t.end.x_nm) as f64 + half,
                t.start.y_nm.max(t.end.y_nm) as f64 + half,
            ];
            track_bounds.push(b);
            let entry = track_groups.entry(t.layer).or_default();
            entry.0.push(i);
            entry.1.push(b);
        }
        let track_by_layer = track_groups.into_iter().map(|(l, (ids, b))| (l, (ids, BoundsIndex::new(b)))).collect();

        // Arc tracks grouped by copper layer; contours are built lazily only for touched arcs.
        let arcs = view.arc_tracks();
        let mut arc_bounds = Vec::with_capacity(arcs.len());
        let mut arc_groups: BTreeMap<Uuid, (Vec<usize>, Vec<[f64; 4]>)> = BTreeMap::new();
        for (i, a) in arcs.iter().enumerate() {
            let geom = ArcGeometry::from_track(a).map_err(CommandError::Unavailable)?;
            let b = geom.bounds();
            arc_bounds.push(b);
            let entry = arc_groups.entry(a.layer).or_default();
            entry.0.push(i);
            entry.1.push(b);
        }
        let arc_by_layer = arc_groups.into_iter().map(|(l, (ids, b))| (l, (ids, BoundsIndex::new(b)))).collect();

        // Vias (spanning layers).
        let vias = view.vias();
        let mut via_bounds = Vec::with_capacity(vias.len());
        for v in vias {
            let half = v.diameter_nm as f64 / 2.0;
            via_bounds.push([v.at.x_nm as f64 - half, v.at.y_nm as f64 - half, v.at.x_nm as f64 + half, v.at.y_nm as f64 + half]);
        }
        let via_index = BoundsIndex::new(via_bounds.clone());

        // Footprints indexed by conservative pad + pad-artwork copper bounding box.
        let placements = project.board.footprints();
        let mut footprint_indices = Vec::with_capacity(placements.len());
        let mut fp_bounds = Vec::with_capacity(placements.len());
        for (fp_idx, fp) in placements.iter().enumerate() {
            if let Some(b) = view.placement_copper_bounds(fp) {
                footprint_indices.push(fp_idx);
                fp_bounds.push(b);
            }
        }
        let footprint_index = BoundsIndex::new(fp_bounds);

        // Ready zone fill islands grouped by copper layer.
        type ZoneGroupMap = BTreeMap<Uuid, (Vec<(usize, usize)>, Vec<[f64; 4]>)>;
        let mut zone_groups: ZoneGroupMap = BTreeMap::new();
        if let Some(fill) = ready_fill {
            for (z_idx, zone) in fill.zones.iter().enumerate() {
                for (i_idx, island) in zone.islands.iter().enumerate() {
                    if let Some(ib) = island.region.bounds_nm() {
                        let entry = zone_groups.entry(zone.layer).or_default();
                        entry.0.push((z_idx, i_idx));
                        entry.1.push(ib);
                    }
                }
            }
        }
        let zone_by_layer = zone_groups.into_iter().map(|(l, (ids, b))| (l, (ids, BoundsIndex::new(b)))).collect();

        // Snapshot-wide membership, split lineage and per-net branch index (computed once).
        let accepted_intent = project.accepted_net_memberships();
        let mut nets = persistent_nets(project, &view.net_counterparts());
        let locals_map = local_ids(project);
        let locals: BTreeSet<Uuid> = locals_map.values().copied().collect();
        nets.extend(locals_map);
        let mut net_to_membership = BTreeMap::new();
        for (&member, &net_id) in &nets {
            net_to_membership.entry(net_id).or_insert(member);
        }
        let splits = split_counts(project);
        let mut branches_by_net: BTreeMap<Uuid, Vec<usize>> = BTreeMap::new();
        let mut branches_by_pad: BTreeMap<PadRef, Vec<usize>> = BTreeMap::new();
        for (idx, branch) in project.board.net_branches.iter().enumerate() {
            branches_by_net.entry(branch.net).or_default().push(idx);
            for &pad in &branch.pads {
                branches_by_pad.entry(pad).or_default().push(idx);
            }
        }

        Ok(Self {
            board: Arc::downgrade(&project.board),
            components: Arc::downgrade(&project.components),
            sheets: Arc::downgrade(&project.sheets),
            net_registry: Arc::downgrade(&project.net_registry),
            net_classes: Arc::downgrade(&project.net_classes),
            terminals: project.board.baseline.as_ref().map(|b| b.terminal_nets()),
            net_rules: Default::default(),
            fill_stamp,
            all_copper_layers,
            track_bounds,
            track_by_layer,
            arc_bounds,
            arc_by_layer,
            via_bounds,
            via_index,
            footprint_indices,
            footprint_index,
            zone_by_layer,
            nets,
            net_to_membership,
            locals,
            splits,
            accepted_intent,
            branches_by_net,
            branches_by_pad,
        })
    }

    fn track_candidates(&self, bounds: [f64; 4], layers: &[Uuid], out: &mut Vec<usize>) {
        out.clear();
        for layer in layers {
            if let Some((ids, tree)) = self.track_by_layer.get(layer) {
                for pos in tree.candidates(bounds, 0.0) {
                    out.push(ids[pos]);
                }
            }
        }
    }

    fn arc_candidates(&self, bounds: [f64; 4], layers: &[Uuid], out: &mut Vec<usize>) {
        out.clear();
        for layer in layers {
            if let Some((ids, tree)) = self.arc_by_layer.get(layer) {
                for pos in tree.candidates(bounds, 0.0) {
                    out.push(ids[pos]);
                }
            }
        }
    }

    fn via_candidates(&self, bounds: [f64; 4]) -> Vec<usize> {
        self.via_index.candidates(bounds, 0.0)
    }

    fn footprint_candidates(&self, bounds: [f64; 4]) -> Vec<usize> {
        self.footprint_index.candidates(bounds, 0.0).into_iter().map(|pos| self.footprint_indices[pos]).collect()
    }

    fn zone_candidates(&self, bounds: [f64; 4], layers: &[Uuid], out: &mut Vec<(usize, usize)>) {
        out.clear();
        for layer in layers {
            if let Some((ids, tree)) = self.zone_by_layer.get(layer) {
                for pos in tree.candidates(bounds, 0.0) {
                    out.push(ids[pos]);
                }
            }
        }
    }
}

/// Obtain or build the snapshot-scoped index without ever holding the index lock while
/// observing zone fill or projecting geometry (avoiding lock ordering issues).
pub(crate) fn snapshot_index_with_fill(view: BoardView<'_>) -> Result<(Arc<BranchSnapshotIndex>, Option<Arc<Fill>>), CommandError> {
    let project = view.project();
    let (fill_stamp, ready_fill) = if view.zones().is_empty() {
        (None, None)
    } else {
        match view.observe_zone_fill().1 {
            FillObservation::Ready { stamp, fill } => (Some(stamp), Some(fill)),
            _ => (None, None),
        }
    };
    {
        let cache = project.branch_index.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = cache.as_ref()
            && existing.matches(project, fill_stamp.as_ref())
        {
            return Ok((Arc::clone(existing), ready_fill));
        }
    }
    let built = Arc::new(BranchSnapshotIndex::build(view, fill_stamp, ready_fill.as_deref())?);
    {
        let mut cache = project.branch_index.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *cache = Some(Arc::clone(&built));
    }
    Ok((built, ready_fill))
}

/// Health status of a stored branch after rechecking live board membership and split lineage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchHealth {
    Active,
    NeedsReview,
}

/// Non-fatal diagnostic returned when a branch is excluded or lacks required derivation inputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BranchWarning {
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<Uuid>,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<Value>,
}

/// Explicit infeasibility or preference conflict on a branch dimension.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BranchConflict {
    pub code: String,
    pub properties: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<Uuid>,
    pub message: String,
}

/// Provenance of one resolved dimension along the unified ladder
/// `Project < Board < NetClass < Net < Branch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DimensionProvenance {
    pub level: Level,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    pub value_nm: i64,
}

/// Where the copper thickness used for IPC-2221A derivation came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CopperThicknessSource {
    Finished {
        #[serde(skip_serializing_if = "Option::is_none")]
        basis: Option<ThicknessBasis>,
    },
    BaseFoil,
}

/// Where the temperature rise used for IPC-2221A derivation came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TempRiseSource {
    Branch,
    Net,
    NetClass,
}

/// IPC-2221A Figure 6-4 minimum width derivation for one copper layer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LayerWidthDerivation {
    pub formula: &'static str,
    pub current_a: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_rise_k: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_rise_source: Option<TempRiseSource>,
    pub copper_class: &'static str,
    pub ipc2221_k: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copper_thickness_nm: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copper_thickness_source: Option<CopperThicknessSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub derived_min_width_nm: Option<i64>,
    pub incomplete_intent: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_inputs: Vec<&'static str>,
}

/// Resolved width bounds, preferred width, provenance and optional IPC-2221A derivation
/// for one copper layer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LayerWidthResolution {
    pub layer: Uuid,
    pub layer_name: String,
    pub copper_class: &'static str,
    pub min_width_nm: i64,
    pub preferred_width_nm: Option<i64>,
    pub max_width_nm: i64,
    pub min_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_provenance: Option<DimensionProvenance>,
    pub max_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub derivation: Option<LayerWidthDerivation>,
    /// Independent net or class current target, including inconclusive estimates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherited_derivation: Option<Value>,
}

/// Layer-independent track width resolution used when a board has no copper setup.
/// Preserves explicit width bounds and preferences without fabricating layers or thickness.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WidthResolution {
    pub min_width_nm: i64,
    pub preferred_width_nm: Option<i64>,
    pub max_width_nm: i64,
    pub min_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_provenance: Option<DimensionProvenance>,
    pub max_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherited_derivation: Option<Value>,
}

/// Conservative parallel via count derivation using pessimistic 20 um barrel plating.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ViaCountDerivation {
    pub current_a: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_rise_k: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_rise_source: Option<TempRiseSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drill_nm: Option<i64>,
    pub barrel_wall_nm: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pessimistic_capacity_a: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub derived_min_via_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explicit_min_via_count: Option<u16>,
    pub incomplete_intent: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_inputs: Vec<&'static str>,
}

/// Resolved via dimensions, annular ring floor, parallel via count and provenance.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ViaResolution {
    pub min_diameter_nm: i64,
    pub preferred_diameter_nm: Option<i64>,
    pub max_diameter_nm: i64,
    pub min_drill_nm: i64,
    pub preferred_drill_nm: Option<i64>,
    pub max_drill_nm: i64,
    pub min_annular_ring_nm: i64,
    pub min_via_count: u32,
    pub min_diameter_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_diameter_provenance: Option<DimensionProvenance>,
    pub max_diameter_provenance: DimensionProvenance,
    pub min_drill_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_drill_provenance: Option<DimensionProvenance>,
    pub max_drill_provenance: DimensionProvenance,
    pub min_annular_ring_provenance: DimensionProvenance,
    pub min_via_count_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count_derivation: Option<ViaCountDerivation>,
}

/// Complete snapshot resolution of one Net Branch.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BranchResolution {
    pub branch_id: Uuid,
    pub revision: u32,
    pub name: String,
    pub net: Uuid,
    pub health: BranchHealth,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub review_reasons: Vec<Value>,
    /// Net-scoped clearance minimum; branches never override clearances.
    pub clearance_nm: i64,
    pub clearance_level: Level,
    #[serde(skip)]
    pub(crate) clearance_provenance: DimensionProvenance,
    pub layers: Vec<LayerWidthResolution>,
    /// Layer-independent width resolution populated only when the board has no copper setup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_width: Option<WidthResolution>,
    pub via: ViaResolution,
    pub conflicts: Vec<BranchConflict>,
    /// All top-ranked inputs of each unresolved inherited preference, once across layers.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub preference_conflicts: BTreeMap<Property, Vec<DimensionProvenance>>,
    pub warnings: Vec<BranchWarning>,
    pub feasible: bool,
}

/// Classification of an offered candidate branch at a pad or copper contact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateStatus {
    /// Active branch at a pad or pad-pair query.
    PadCandidate,
    /// Unfinished branch (members both on and off the contacted component) compatible with the copper.
    UnfinishedCompatible,
    /// Completed branch (all members on the contacted component) compatible with the copper.
    CompletedCompatible,
    /// Offered branch whose minimum width exceeds the contacted track's width; kept for deliberate promotion.
    BelowMinimum,
}

/// One active branch candidate ordered for selection or deliberate promotion.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BranchCandidate {
    pub branch_id: Uuid,
    pub revision: u32,
    pub name: String,
    pub net: Uuid,
    pub status: CandidateStatus,
    pub effective_preferred_width_nm: Option<i64>,
    pub effective_min_width_nm: i64,
    pub resolution: BranchResolution,
}

/// Whether automatic resolution selected a Net Branch or stayed on Net Default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SelectedSource {
    NetDefault,
    Branch { branch_id: Uuid, revision: u32, name: String },
}

/// Contact-aware query result returning ordered candidates, automatic selection and warnings.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BranchQueryResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<Uuid>,
    pub selected_source: SelectedSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<BranchResolution>,
    pub candidates: Vec<BranchCandidate>,
    pub warnings: Vec<BranchWarning>,
    pub fast_path: bool,
}

/// Stackup facts needed for per-layer IPC-2221A inversion.
struct LayerFact {
    id: Uuid,
    name: String,
    class: CopperClass,
    thickness: Option<(i64, CopperThicknessSource)>,
}

fn collect_layer_facts(view: BoardView<'_>, layer_filter: Option<Uuid>) -> Vec<LayerFact> {
    let mut facts = Vec::new();
    let Some(setup) = view.setup() else {
        return facts;
    };
    let names: BTreeMap<Uuid, String> =
        setup.layers().iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| (layer.id, layer.name.clone())).collect();
    let stack: Vec<_> = setup.copper_stack().collect();
    let first = stack.first().map(|c| c.layer);
    let last = stack.last().map(|c| c.layer);
    for stratum in stack {
        if let Some(target) = layer_filter
            && stratum.layer != target
        {
            continue;
        }
        let class = if Some(stratum.layer) == first || Some(stratum.layer) == last { CopperClass::Outer } else { CopperClass::Inner };
        let thickness = stratum
            .finished
            .filter(|f| f.thickness_nm > 0)
            .map(|f| (f.thickness_nm, CopperThicknessSource::Finished { basis: f.basis }))
            .or_else(|| stratum.base_copper.and_then(|base| base.thickness_nm).filter(|&t| t > 0).map(|t| (t, CopperThicknessSource::BaseFoil)));
        let name = names.get(&stratum.layer).cloned().unwrap_or_else(|| stratum.layer.to_string());
        facts.push(LayerFact { id: stratum.layer, name, class, thickness });
    }
    facts
}

/// Resolve authored temperature rise from branch, falling back to authored net or net-class rise only.
/// Never assumes a default temperature rise such as 10 K, never uses a stale net rise awaiting
/// post-split review, and never guesses between disagreeing net-class rises.
fn resolve_temp_rise(project: &Project, branch: &NetBranch, classes: &BTreeSet<Uuid>, splits: u32) -> Option<(String, TempRiseSource)> {
    if let Some(rise) = &branch.temp_rise_k {
        return Some((rise.as_str().to_owned(), TempRiseSource::Branch));
    }
    if let Some(record) = project.net_registry.canonical_record(branch.net).filter(|r| matches!(r.state, crate::nets::State::Active {}))
        && let Some((_, Some(rise))) = record.authored_intent.width_inputs()
    {
        if record.authored_intent.needs_width_review_at(splits) {
            return None;
        }
        return Some((rise.to_owned(), TempRiseSource::Net));
    }
    let class_rises: BTreeSet<&str> =
        classes.iter().filter_map(|id| project.net_classes().get(*id)?.authored_intent.width_inputs().and_then(|(_, rise)| rise)).collect();
    if class_rises.len() == 1 {
        let rise = *class_rises.iter().next()?;
        return Some((rise.to_owned(), TempRiseSource::NetClass));
    }
    None
}

/// Matching enabled design rules at Project/Board/Class/Net for one board and persistent net.
fn matching_design_rules<'a>(project: &'a Project, board: Uuid, net: Uuid, classes: &BTreeSet<Uuid>, mode: Mode) -> Vec<&'a Rule> {
    project
        .design_rules()
        .iter()
        .map(Arc::as_ref)
        .filter(|rule| {
            let enabled = match mode {
                Mode::Live => rule.enabled.live,
                Mode::Full => rule.enabled.full,
            };
            enabled
                && rule.scope.boards.as_ref().is_none_or(|ids| ids.contains(&board))
                && rule.scope.nets.as_ref().is_none_or(|ids| ids.contains(&net))
                && rule.scope.net_classes.as_ref().is_none_or(|ids| ids.iter().any(|id| classes.contains(id)))
        })
        .collect()
}

/// Extract the authored board rule UUID (`Settings.id`) for `property` from `effective_rules().sources`,
/// matching baseline board provenance without substituting the board UUID.
fn baseline_rule_id(baseline: &EffectiveBoardRules, property: Property) -> Option<Uuid> {
    match baseline.sources.get(property.as_str()) {
        Some(BoardRuleSource::Board { rule }) => Some(*rule),
        _ => None,
    }
}

/// Pick the tightest minimum bound across baseline, net classes, design rules and physical floor.
/// Hard limits only tighten; equal values keep the higher-specificity provenance.
fn strictest_min(
    property: Property,
    physical_floor: i64,
    baseline_value: i64,
    baseline_rule: Option<Uuid>,
    class_res: &net_classes::Resolution,
    design_rules: &[&Rule],
) -> DimensionProvenance {
    let mut best =
        DimensionProvenance { level: Level::Project, source: "fabrication_floor".into(), rule_id: None, revision: None, value_nm: physical_floor };
    let mut offer = |cand: DimensionProvenance| {
        if cand.value_nm > best.value_nm || (cand.value_nm == best.value_nm && cand.level >= best.level) {
            best = cand;
        }
    };
    offer(DimensionProvenance {
        level: Level::Board,
        source: if baseline_rule.is_some() { "board_rule".into() } else { "builtin_default".into() },
        rule_id: baseline_rule,
        revision: None,
        value_nm: baseline_value,
    });
    if let Some(contribs) = class_res.contributions.get(&property) {
        for c in contribs {
            if let net_classes::Source::Class { rule, revision } = c.source {
                offer(DimensionProvenance {
                    level: Level::Class,
                    source: "net_class".into(),
                    rule_id: Some(rule),
                    revision: Some(revision),
                    value_nm: c.value_nm,
                });
            }
        }
    }
    for &rule in design_rules {
        if rule.kind == property {
            offer(DimensionProvenance {
                level: rule.scope.level(),
                source: "design_rule".into(),
                rule_id: Some(rule.id),
                revision: Some(rule.revision),
                value_nm: rule.value_nm,
            });
        }
    }
    best
}

/// Pick the tightest maximum bound across baseline, net classes, design rules and physical ceiling.
fn strictest_max(
    property: Property,
    physical_ceiling: i64,
    baseline_value: Option<i64>,
    baseline_rule: Option<Uuid>,
    class_res: &net_classes::Resolution,
    design_rules: &[&Rule],
) -> DimensionProvenance {
    let mut best = DimensionProvenance {
        level: Level::Project,
        source: "fabrication_ceiling".into(),
        rule_id: None,
        revision: None,
        value_nm: physical_ceiling,
    };
    let mut offer = |cand: DimensionProvenance| {
        if cand.value_nm < best.value_nm || (cand.value_nm == best.value_nm && cand.level >= best.level) {
            best = cand;
        }
    };
    if let Some(value) = baseline_value {
        offer(DimensionProvenance {
            level: Level::Board,
            source: if baseline_rule.is_some() { "board_rule".into() } else { "builtin_default".into() },
            rule_id: baseline_rule,
            revision: None,
            value_nm: value,
        });
    }
    if let Some(contribs) = class_res.contributions.get(&property) {
        for c in contribs {
            if let net_classes::Source::Class { rule, revision } = c.source {
                offer(DimensionProvenance {
                    level: Level::Class,
                    source: "net_class".into(),
                    rule_id: Some(rule),
                    revision: Some(revision),
                    value_nm: c.value_nm,
                });
            }
        }
    }
    for &rule in design_rules {
        if rule.kind == property {
            offer(DimensionProvenance {
                level: rule.scope.level(),
                source: "design_rule".into(),
                rule_id: Some(rule.id),
                revision: Some(rule.revision),
                value_nm: rule.value_nm,
            });
        }
    }
    best
}

enum InheritedPreference {
    Resolved(DimensionProvenance),
    Conflict(Vec<DimensionProvenance>),
}

/// Resolve inherited preference along `Project < Board < NetClass < Net`, preserving
/// equal-rank conflicts among net classes or equal-rank design rules.
fn inherited_preference(
    property: Property,
    baseline_value: i64,
    baseline_rule: Option<Uuid>,
    class_res: &net_classes::Resolution,
    design_rules: &[&Rule],
) -> InheritedPreference {
    let mut top_rules: Vec<&Rule> = Vec::new();
    for &rule in design_rules {
        if rule.kind != property {
            continue;
        }
        let rank = (rule.scope.level(), rule.priority);
        if let Some(first) = top_rules.first() {
            match rank.cmp(&(first.scope.level(), first.priority)) {
                std::cmp::Ordering::Less => continue,
                std::cmp::Ordering::Greater => top_rules.clear(),
                std::cmp::Ordering::Equal => {}
            }
        }
        top_rules.push(rule);
    }

    let dr_level = top_rules.first().map(|r| r.scope.level());
    let mut sources = Vec::new();
    if dr_level != Some(Level::Net) {
        for c in class_res.contributions.get(&property).into_iter().flatten() {
            if let net_classes::Source::Class { rule, revision } = c.source {
                sources.push(DimensionProvenance {
                    level: Level::Class,
                    source: "net_class".into(),
                    rule_id: Some(rule),
                    revision: Some(revision),
                    value_nm: c.value_nm,
                });
            }
        }
    }
    // Only class-ranked rules can tie a class contribution. An authored board baseline
    // outranks a project preference, but a builtin default does not.
    if (sources.is_empty() || dr_level == Some(Level::Class)) && !(dr_level == Some(Level::Project) && baseline_rule.is_some()) {
        sources.extend(top_rules.into_iter().map(|r| DimensionProvenance {
            level: r.scope.level(),
            source: "design_rule".into(),
            rule_id: Some(r.id),
            revision: Some(r.revision),
            value_nm: r.value_nm,
        }));
    }
    if let Some(first) = sources.first() {
        if sources.iter().any(|s| s.value_nm != first.value_nm) {
            return InheritedPreference::Conflict(sources);
        }
        return InheritedPreference::Resolved(first.clone());
    }
    InheritedPreference::Resolved(DimensionProvenance {
        level: Level::Board,
        source: if baseline_rule.is_some() { "board_rule".into() } else { "builtin_default".into() },
        rule_id: baseline_rule,
        revision: None,
        value_nm: baseline_value,
    })
}

/// Resolve interval feasibility and preferred track width for one layer (or layerless board).
fn resolve_width_preference(
    branch: &NetBranch,
    eff_min: &DimensionProvenance,
    eff_max: &DimensionProvenance,
    inherited_width_pref: &InheritedPreference,
    layer: Option<(Uuid, &str)>,
    conflicts: &mut Vec<BranchConflict>,
) -> (Option<i64>, Option<DimensionProvenance>) {
    let layer_id = layer.map(|(id, _)| id);
    let suffix = layer.map_or_else(String::new, |(_, name)| format!(" on layer '{name}'"));
    let interval_ok = eff_min.value_nm <= eff_max.value_nm;
    if !interval_ok {
        conflicts.push(BranchConflict {
            code: "infeasible_width_interval".into(),
            properties: vec!["min_track_width_nm".into(), "max_track_width_nm".into()],
            layer: layer_id,
            message: format!("Effective minimum track width ({} nm) exceeds maximum ({} nm){suffix}.", eff_min.value_nm, eff_max.value_nm),
        });
        return (None, None);
    }
    if let Some(branch_pref) = branch.preferred_width_nm {
        if branch_pref < eff_min.value_nm || branch_pref > eff_max.value_nm {
            conflicts.push(BranchConflict {
                code: "incompatible_width_preference".into(),
                properties: vec!["preferred_track_width_nm".into(), "min_track_width_nm".into(), "max_track_width_nm".into()],
                layer: layer_id,
                message: format!(
                    "Branch preferred width ({branch_pref} nm) lies outside effective [{}, {}] nm{suffix}.",
                    eff_min.value_nm, eff_max.value_nm
                ),
            });
            return (None, None);
        }
        return (
            Some(branch_pref),
            Some(DimensionProvenance {
                level: Level::Branch,
                source: "net_branch".into(),
                rule_id: Some(branch.id),
                revision: Some(branch.revision),
                value_nm: branch_pref,
            }),
        );
    }

    let branch_raises_min =
        branch.min_width_nm.is_some() || branch.current_a.is_some() || matches!(eff_min.source.as_str(), "net_ipc2221" | "net_class_ipc2221");
    match inherited_width_pref {
        InheritedPreference::Conflict(_) => {
            conflicts.push(BranchConflict {
                code: "conflicting_width_preference".into(),
                properties: vec!["preferred_track_width_nm".into()],
                layer: layer_id,
                message: "Equally ranked width preferences disagree.".into(),
            });
            (None, None)
        }
        InheritedPreference::Resolved(inh) => {
            if branch_raises_min {
                // With current or minimum width but no preferred width,
                // choose max(inherited preferred, effective layer minimum), subject to ceiling.
                if inh.value_nm >= eff_min.value_nm {
                    if inh.value_nm <= eff_max.value_nm {
                        (Some(inh.value_nm), Some(inh.clone()))
                    } else {
                        conflicts.push(BranchConflict {
                            code: "incompatible_width_preference".into(),
                            properties: vec!["preferred_track_width_nm".into(), "max_track_width_nm".into()],
                            layer: layer_id,
                            message: format!(
                                "Inherited preferred width ({} nm) exceeds branch maximum ({} nm){suffix}.",
                                inh.value_nm, eff_max.value_nm
                            ),
                        });
                        (None, None)
                    }
                } else {
                    // eff_min.value_nm <= eff_max.value_nm is guaranteed here because interval_ok is true.
                    (Some(eff_min.value_nm), Some(eff_min.clone()))
                }
            } else if inh.value_nm < eff_min.value_nm || inh.value_nm > eff_max.value_nm {
                conflicts.push(BranchConflict {
                    code: "incompatible_width_preference".into(),
                    properties: vec!["preferred_track_width_nm".into(), "min_track_width_nm".into(), "max_track_width_nm".into()],
                    layer: layer_id,
                    message: format!(
                        "Inherited preferred width ({} nm) lies outside effective [{}, {}] nm{suffix}.",
                        inh.value_nm, eff_min.value_nm, eff_max.value_nm
                    ),
                });
                (None, None)
            } else {
                (Some(inh.value_nm), Some(inh.clone()))
            }
        }
    }
}

/// Apply the ordinary net/class target independently of branch current, including
/// owner selection, split review and diagnostics for an inconclusive calculation.
fn inherited_width(
    view: BoardView<'_>,
    branch: &NetBranch,
    classes: &BTreeSet<Uuid>,
    splits: u32,
    layer: Option<Uuid>,
    minimum: &mut DimensionProvenance,
    (warnings, conflicts): (&mut Vec<BranchWarning>, &mut Vec<BranchConflict>),
) -> Option<Value> {
    let project = view.project();
    let record = project.net_registry.canonical_record(branch.net).filter(|r| matches!(r.state, State::Active {}))?;
    let (width, report) = project.width_target(record, classes, view.setup(), layer, Some(splits))?;
    if let Some(value_nm) = width {
        let (level, source, id) = if record.authored_intent.width_inputs().is_some() {
            (Level::Net, "net_ipc2221", Some(record.id))
        } else {
            let owner =
                report["source"]["net_classes"].as_array().and_then(|ids| ids.first()).and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok());
            (Level::Class, "net_class_ipc2221", owner)
        };
        if value_nm > minimum.value_nm || (value_nm == minimum.value_nm && level >= minimum.level) {
            *minimum = DimensionProvenance { level, source: source.into(), rule_id: id, revision: None, value_nm };
        }
    } else if report["status"] == "out_of_range" {
        conflicts.push(BranchConflict {
            code: "infeasible_derived_width".into(),
            properties: vec!["min_track_width_nm".into(), "max_track_width_nm".into()],
            layer,
            message: "Inherited IPC-2221A width exceeds the track width limit.".into(),
        });
    } else {
        warnings.push(BranchWarning {
            code: "incomplete_intent".into(),
            branch_id: Some(branch.id),
            branch_name: Some(branch.name.clone()),
            layer,
            message: "Cannot derive an inherited IPC-2221A width from the current net or class target.".into(),
            reasons: vec![report.clone()],
        });
    }
    Some(report)
}

/// Resolve one branch given pre-checked review reasons and the current split count.
pub(super) fn resolve_branch_with_reasons(view: BoardView<'_>, branch: &NetBranch, review_reasons: Vec<Value>, splits: u32) -> BranchResolution {
    resolve_branch_inner(view, branch, review_reasons, None, Mode::Live, splits)
}

/// Resolve one branch under an explicit design-rule evaluation mode (`Live` or `Full`).
pub(crate) fn resolve_branch_with_mode(view: BoardView<'_>, branch: &NetBranch, layer_filter: Option<Uuid>, mode: Mode) -> BranchResolution {
    let (reasons, splits) = check_branch_review_reasons(view, branch);
    resolve_branch_inner(view, branch, reasons, layer_filter, mode, splits)
}

/// Resolve one stored branch by UUID on `view`.
pub fn resolve_branch(view: BoardView<'_>, branch_id: Uuid, layer: Option<Uuid>) -> Result<BranchResolution, CommandError> {
    validate_layer(view, layer)?;
    let rows = &view.project().board.net_branches;
    let index = rows.binary_search_by_key(&branch_id, |b| b.id).map_err(|_| CommandError::NotFound("Unknown net branch.".into()))?;
    let branch = &rows[index];
    Ok(resolve_branch_with_mode(view, branch, layer, Mode::Live))
}

fn resolve_branch_inner(
    view: BoardView<'_>,
    branch: &NetBranch,
    review_reasons: Vec<Value>,
    layer_filter: Option<Uuid>,
    mode: Mode,
    splits: u32,
) -> BranchResolution {
    let project = view.project();
    let baseline = view.effective_rules();
    let classes_vec = view.net_class_ids(branch.net);
    let classes_set: BTreeSet<Uuid> = classes_vec.iter().copied().collect();
    let class_res =
        project.resolve_net_classes_with_rules(&classes_vec, Some(view.target), Some(&baseline)).unwrap_or_else(|_| net_classes::Resolution {
            classes: classes_vec.clone(),
            board: Some(view.target),
            values: BTreeMap::new(),
            contributions: BTreeMap::new(),
            conflicts: Vec::new(),
            thermal: Default::default(),
        });
    let dr = matching_design_rules(project, view.target.board, branch.net, &classes_set, mode);

    let health = if review_reasons.is_empty() { BranchHealth::Active } else { BranchHealth::NeedsReview };
    let mut warnings = Vec::new();
    if health == BranchHealth::NeedsReview {
        warnings.push(BranchWarning {
            code: "needs_review".into(),
            branch_id: Some(branch.id),
            branch_name: Some(branch.name.clone()),
            layer: None,
            message: format!("Net branch '{}' needs review and is excluded from automatic sizing.", branch.name),
            reasons: review_reasons.clone(),
        });
    }

    // Clearance is ALWAYS net-scoped (never overridden by a branch).
    let clearance_prov =
        strictest_min(Property::ClearanceNm, 0, baseline.values.clearance_nm, baseline_rule_id(&baseline, Property::ClearanceNm), &class_res, &dr);

    let mut conflicts = Vec::new();

    // Base inherited track width limits & preference (before per-layer IPC-2221A derivation).
    let base_min_width = strictest_min(
        Property::MinTrackWidthNm,
        track::MIN_WIDTH_NM,
        baseline.values.min_track_width_nm,
        baseline_rule_id(&baseline, Property::MinTrackWidthNm),
        &class_res,
        &dr,
    );
    let mut base_max_width = DimensionProvenance {
        level: Level::Project,
        source: "fabrication_ceiling".into(),
        rule_id: None,
        revision: None,
        value_nm: track::MAX_WIDTH_NM,
    };
    if let Some(branch_max) = branch.max_width_nm
        && branch_max <= base_max_width.value_nm
    {
        base_max_width = DimensionProvenance {
            level: Level::Branch,
            source: "net_branch".into(),
            rule_id: Some(branch.id),
            revision: Some(branch.revision),
            value_nm: branch_max,
        };
    }
    let inherited_width_pref = inherited_preference(
        Property::PreferredTrackWidthNm,
        baseline.values.preferred_track_width_nm,
        baseline_rule_id(&baseline, Property::PreferredTrackWidthNm),
        &class_res,
        &dr,
    );

    let temp_rise = resolve_temp_rise(project, branch, &classes_set, splits);
    let mut preference_conflicts = BTreeMap::new();

    let layer_facts = collect_layer_facts(view, layer_filter);
    let mut layers = Vec::with_capacity(layer_facts.len());
    let mut default_width = None;

    if layer_facts.is_empty() {
        // Layerless board: retain independent inputs without inventing a layer.
        let mut eff_min = base_min_width.clone();
        let inherited_derivation = inherited_width(view, branch, &classes_set, splits, None, &mut eff_min, (&mut warnings, &mut conflicts));
        if let Some(branch_min) = branch.min_width_nm
            && (branch_min > eff_min.value_nm || (branch_min == eff_min.value_nm && Level::Branch >= eff_min.level))
        {
            eff_min = DimensionProvenance {
                level: Level::Branch,
                source: "net_branch".into(),
                rule_id: Some(branch.id),
                revision: Some(branch.revision),
                value_nm: branch_min,
            };
        }
        let eff_max = base_max_width.clone();
        let (preferred_width_nm, preferred_provenance) =
            resolve_width_preference(branch, &eff_min, &eff_max, &inherited_width_pref, None, &mut conflicts);
        if branch.current_a.is_some() {
            warnings.push(BranchWarning {
                code: "incomplete_intent".into(),
                branch_id: Some(branch.id),
                branch_name: Some(branch.name.clone()),
                layer: layer_filter,
                message: "Current-based width derivation requires board stackup copper thickness; no copper layers are configured.".into(),
                reasons: vec![json!({"missing":"board_setup"})],
            });
        }
        default_width = Some(WidthResolution {
            min_width_nm: eff_min.value_nm,
            preferred_width_nm,
            max_width_nm: eff_max.value_nm,
            min_provenance: eff_min,
            preferred_provenance,
            max_provenance: eff_max,
            inherited_derivation,
        });
    }

    for fact in &layer_facts {
        let mut eff_min = base_min_width.clone();
        let inherited_derivation = inherited_width(view, branch, &classes_set, splits, Some(fact.id), &mut eff_min, (&mut warnings, &mut conflicts));
        if let Some(branch_min) = branch.min_width_nm
            && (branch_min > eff_min.value_nm || (branch_min == eff_min.value_nm && Level::Branch >= eff_min.level))
        {
            eff_min = DimensionProvenance {
                level: Level::Branch,
                source: "net_branch".into(),
                rule_id: Some(branch.id),
                revision: Some(branch.revision),
                value_nm: branch_min,
            };
        }

        let class_label = match fact.class {
            CopperClass::Outer => "outer",
            CopperClass::Inner => "inner",
        };
        let k_val = match fact.class {
            CopperClass::Outer => IPC2221_K_OUTER,
            CopperClass::Inner => IPC2221_K_INNER,
        };

        let derivation = branch.current_a.as_ref().map(|current_dec| {
            let mut missing = Vec::new();
            if temp_rise.is_none() {
                missing.push("temp_rise_k");
            }
            if fact.thickness.is_none() {
                missing.push("copper_thickness_nm");
            }
            let derived = match (&temp_rise, fact.thickness) {
                (Some((rise_dec, _)), Some((t_nm, _))) => {
                    let w = power::ipc2221_min_width_nm_exact(current_dec.as_str(), t_nm, rise_dec.as_str(), fact.class);
                    if w.is_none() {
                        conflicts.push(BranchConflict {
                            code: "infeasible_derived_width".into(),
                            properties: vec!["min_track_width_nm".into(), "max_track_width_nm".into()],
                            layer: Some(fact.id),
                            message: format!(
                                "Derived IPC-2221A width for {} A on layer '{}' exceeds representable track width.",
                                current_dec.as_str(),
                                fact.name
                            ),
                        });
                    }
                    w
                }
                _ => None,
            };
            let incomplete_intent = !missing.is_empty();
            if incomplete_intent {
                warnings.push(BranchWarning {
                    code: "incomplete_intent".into(),
                    branch_id: Some(branch.id),
                    branch_name: Some(branch.name.clone()),
                    layer: Some(fact.id),
                    message: format!("Cannot derive IPC-2221A width on layer '{}': missing {}.", fact.name, missing.join(", ")),
                    reasons: missing.iter().map(|m| json!({"missing": m})).collect(),
                });
            }
            if let Some(derived_nm) = derived
                && (derived_nm > eff_min.value_nm || (derived_nm == eff_min.value_nm && Level::Branch >= eff_min.level))
            {
                eff_min = DimensionProvenance {
                    level: Level::Branch,
                    source: "net_branch_ipc2221".into(),
                    rule_id: Some(branch.id),
                    revision: Some(branch.revision),
                    value_nm: derived_nm,
                };
            }
            LayerWidthDerivation {
                formula: IPC2221_FORMULA,
                current_a: current_dec.as_str().to_owned(),
                temp_rise_k: temp_rise.as_ref().map(|(d, _)| d.clone()),
                temp_rise_source: temp_rise.as_ref().map(|(_, s)| *s),
                copper_class: class_label,
                ipc2221_k: k_val,
                copper_thickness_nm: fact.thickness.map(|(t, _)| t),
                copper_thickness_source: fact.thickness.map(|(_, s)| s),
                derived_min_width_nm: derived,
                incomplete_intent,
                missing_inputs: missing,
            }
        });

        let eff_max = base_max_width.clone();
        let (preferred_width_nm, preferred_provenance) =
            resolve_width_preference(branch, &eff_min, &eff_max, &inherited_width_pref, Some((fact.id, &fact.name)), &mut conflicts);

        layers.push(LayerWidthResolution {
            layer: fact.id,
            layer_name: fact.name.clone(),
            copper_class: class_label,
            min_width_nm: eff_min.value_nm,
            preferred_width_nm,
            max_width_nm: eff_max.value_nm,
            min_provenance: eff_min,
            preferred_provenance,
            max_provenance: eff_max,
            derivation,
            inherited_derivation,
        });
    }
    if let InheritedPreference::Conflict(sources) = inherited_width_pref
        && conflicts.iter().any(|c| c.code == "conflicting_width_preference")
    {
        preference_conflicts.insert(Property::PreferredTrackWidthNm, sources);
    }

    // Via bounds & preferences.
    let mut min_via_dia = strictest_min(
        Property::MinViaDiameterNm,
        track::MIN_VIA_DRILL_NM + 1,
        baseline.values.min_via_diameter_nm,
        baseline_rule_id(&baseline, Property::MinViaDiameterNm),
        &class_res,
        &dr,
    );
    if let Some(d) = branch.min_via_diameter_nm
        && (d > min_via_dia.value_nm || (d == min_via_dia.value_nm && Level::Branch >= min_via_dia.level))
    {
        min_via_dia = DimensionProvenance {
            level: Level::Branch,
            source: "net_branch".into(),
            rule_id: Some(branch.id),
            revision: Some(branch.revision),
            value_nm: d,
        };
    }
    let max_via_dia = strictest_max(
        Property::MaxViaDiameterNm,
        track::MAX_VIA_DIAMETER_NM,
        Some(baseline.values.max_via_diameter_nm),
        baseline_rule_id(&baseline, Property::MaxViaDiameterNm),
        &class_res,
        &dr,
    );
    let mut min_via_drill = strictest_min(
        Property::MinViaDrillNm,
        track::MIN_VIA_DRILL_NM,
        baseline.values.min_via_drill_nm,
        baseline_rule_id(&baseline, Property::MinViaDrillNm),
        &class_res,
        &dr,
    );
    if let Some(h) = branch.min_via_drill_nm
        && (h > min_via_drill.value_nm || (h == min_via_drill.value_nm && Level::Branch >= min_via_drill.level))
    {
        min_via_drill = DimensionProvenance {
            level: Level::Branch,
            source: "net_branch".into(),
            rule_id: Some(branch.id),
            revision: Some(branch.revision),
            value_nm: h,
        };
    }
    let max_via_drill = strictest_max(
        Property::MaxViaDrillNm,
        track::MAX_VIA_DIAMETER_NM - 1,
        Some(baseline.values.max_via_drill_nm),
        baseline_rule_id(&baseline, Property::MaxViaDrillNm),
        &class_res,
        &dr,
    );
    let min_annular_ring = strictest_min(
        Property::MinAnnularRingNm,
        0,
        baseline.values.min_annular_ring_nm,
        baseline_rule_id(&baseline, Property::MinAnnularRingNm),
        &class_res,
        &dr,
    );

    let ring_gap = (2 * min_annular_ring.value_nm).max(1);
    let via_dia_interval_ok = min_via_dia.value_nm <= max_via_dia.value_nm;
    let via_drill_interval_ok = min_via_drill.value_nm <= max_via_drill.value_nm;
    let via_ring_feasible = max_via_dia.value_nm - min_via_drill.value_nm >= ring_gap;

    if !via_dia_interval_ok {
        conflicts.push(BranchConflict {
            code: "infeasible_via_diameter_interval".into(),
            properties: vec!["min_via_diameter_nm".into(), "max_via_diameter_nm".into()],
            layer: None,
            message: format!("Effective minimum via diameter ({} nm) exceeds maximum ({} nm).", min_via_dia.value_nm, max_via_dia.value_nm),
        });
    }
    if !via_drill_interval_ok {
        conflicts.push(BranchConflict {
            code: "infeasible_via_drill_interval".into(),
            properties: vec!["min_via_drill_nm".into(), "max_via_drill_nm".into()],
            layer: None,
            message: format!("Effective minimum via drill ({} nm) exceeds maximum ({} nm).", min_via_drill.value_nm, max_via_drill.value_nm),
        });
    }
    if !via_ring_feasible {
        conflicts.push(BranchConflict {
            code: "infeasible_annular_ring".into(),
            properties: vec!["min_via_drill_nm".into(), "min_annular_ring_nm".into(), "max_via_diameter_nm".into()],
            layer: None,
            message: format!(
                "Maximum via diameter ({} nm) minus minimum drill ({} nm) cannot meet required annular ring ({} nm).",
                max_via_dia.value_nm, min_via_drill.value_nm, min_annular_ring.value_nm
            ),
        });
    }

    let inh_via_dia = inherited_preference(
        Property::PreferredViaDiameterNm,
        baseline.values.preferred_via_diameter_nm,
        baseline_rule_id(&baseline, Property::PreferredViaDiameterNm),
        &class_res,
        &dr,
    );
    let inh_via_drill = inherited_preference(
        Property::PreferredViaDrillNm,
        baseline.values.preferred_via_drill_nm,
        baseline_rule_id(&baseline, Property::PreferredViaDrillNm),
        &class_res,
        &dr,
    );

    let (mut pref_via_dia, mut pref_via_dia_prov) = if !via_dia_interval_ok {
        (None, None)
    } else if let Some(d) = branch.preferred_via_diameter_nm {
        if d < min_via_dia.value_nm || d > max_via_dia.value_nm {
            conflicts.push(BranchConflict {
                code: "incompatible_via_diameter_preference".into(),
                properties: vec!["preferred_via_diameter_nm".into(), "min_via_diameter_nm".into(), "max_via_diameter_nm".into()],
                layer: None,
                message: format!(
                    "Branch preferred via diameter ({d} nm) lies outside effective [{}, {}] nm.",
                    min_via_dia.value_nm, max_via_dia.value_nm
                ),
            });
            (None, None)
        } else {
            (
                Some(d),
                Some(DimensionProvenance {
                    level: Level::Branch,
                    source: "net_branch".into(),
                    rule_id: Some(branch.id),
                    revision: Some(branch.revision),
                    value_nm: d,
                }),
            )
        }
    } else {
        match inh_via_dia {
            InheritedPreference::Conflict(sources) => {
                preference_conflicts.insert(Property::PreferredViaDiameterNm, sources);
                conflicts.push(BranchConflict {
                    code: "conflicting_via_diameter_preference".into(),
                    properties: vec!["preferred_via_diameter_nm".into()],
                    layer: None,
                    message: "Equally ranked via diameter preferences disagree.".into(),
                });
                (None, None)
            }
            InheritedPreference::Resolved(inh) => {
                let raised = if branch.min_via_diameter_nm.is_some() { inh.value_nm.max(min_via_dia.value_nm) } else { inh.value_nm };
                if raised < min_via_dia.value_nm || raised > max_via_dia.value_nm {
                    conflicts.push(BranchConflict {
                        code: "incompatible_via_diameter_preference".into(),
                        properties: vec!["preferred_via_diameter_nm".into(), "min_via_diameter_nm".into(), "max_via_diameter_nm".into()],
                        layer: None,
                        message: format!(
                            "Inherited preferred via diameter ({} nm) lies outside effective [{}, {}] nm.",
                            inh.value_nm, min_via_dia.value_nm, max_via_dia.value_nm
                        ),
                    });
                    (None, None)
                } else {
                    let prov = if raised > inh.value_nm { min_via_dia.clone() } else { inh };
                    (Some(raised), Some(prov))
                }
            }
        }
    };

    let (mut pref_via_drill, mut pref_via_drill_prov) = if !via_drill_interval_ok {
        (None, None)
    } else if let Some(h) = branch.preferred_via_drill_nm {
        if h < min_via_drill.value_nm || h > max_via_drill.value_nm {
            conflicts.push(BranchConflict {
                code: "incompatible_via_drill_preference".into(),
                properties: vec!["preferred_via_drill_nm".into(), "min_via_drill_nm".into(), "max_via_drill_nm".into()],
                layer: None,
                message: format!(
                    "Branch preferred via drill ({h} nm) lies outside effective [{}, {}] nm.",
                    min_via_drill.value_nm, max_via_drill.value_nm
                ),
            });
            (None, None)
        } else {
            (
                Some(h),
                Some(DimensionProvenance {
                    level: Level::Branch,
                    source: "net_branch".into(),
                    rule_id: Some(branch.id),
                    revision: Some(branch.revision),
                    value_nm: h,
                }),
            )
        }
    } else {
        match inh_via_drill {
            InheritedPreference::Conflict(sources) => {
                preference_conflicts.insert(Property::PreferredViaDrillNm, sources);
                conflicts.push(BranchConflict {
                    code: "conflicting_via_drill_preference".into(),
                    properties: vec!["preferred_via_drill_nm".into()],
                    layer: None,
                    message: "Equally ranked via drill preferences disagree.".into(),
                });
                (None, None)
            }
            InheritedPreference::Resolved(inh) => {
                let raised = if branch.min_via_drill_nm.is_some() { inh.value_nm.max(min_via_drill.value_nm) } else { inh.value_nm };
                if raised < min_via_drill.value_nm || raised > max_via_drill.value_nm {
                    conflicts.push(BranchConflict {
                        code: "incompatible_via_drill_preference".into(),
                        properties: vec!["preferred_via_drill_nm".into(), "min_via_drill_nm".into(), "max_via_drill_nm".into()],
                        layer: None,
                        message: format!(
                            "Inherited preferred via drill ({} nm) lies outside effective [{}, {}] nm.",
                            inh.value_nm, min_via_drill.value_nm, max_via_drill.value_nm
                        ),
                    });
                    (None, None)
                } else {
                    let prov = if raised > inh.value_nm { min_via_drill.clone() } else { inh };
                    (Some(raised), Some(prov))
                }
            }
        }
    };

    // Check annular ring consistency on resolved preferred via pair.
    if let (Some(d), Some(h)) = (pref_via_dia, pref_via_drill)
        && d - h < ring_gap
    {
        conflicts.push(BranchConflict {
            code: "incompatible_via_annular_ring".into(),
            properties: vec!["preferred_via_diameter_nm".into(), "preferred_via_drill_nm".into(), "min_annular_ring_nm".into()],
            layer: None,
            message: format!("Preferred via diameter ({d} nm) and drill ({h} nm) leave less than {} nm annular ring.", min_annular_ring.value_nm),
        });
        pref_via_dia = None;
        pref_via_dia_prov = None;
        pref_via_drill = None;
        pref_via_drill_prov = None;
    }

    // Conservative parallel via count from pessimistic 20 um barrel capacity,
    // taking max(derived_count, explicit min_via_count).
    let effective_drill_for_count = if via_drill_interval_ok { pref_via_drill.or(Some(min_via_drill.value_nm)) } else { None };

    let mut derived_via_count: Option<u32> = None;
    let count_derivation = branch.current_a.as_ref().map(|current_dec| {
        let mut missing = Vec::new();
        if temp_rise.is_none() {
            missing.push("temp_rise_k");
        }
        if effective_drill_for_count.is_none() {
            missing.push("effective_via_drill_nm");
        }
        let incomplete_intent = !missing.is_empty();
        if incomplete_intent {
            warnings.push(BranchWarning {
                code: "incomplete_intent".into(),
                branch_id: Some(branch.id),
                branch_name: Some(branch.name.clone()),
                layer: None,
                message: format!("Cannot derive conservative parallel via count: missing {}.", missing.join(", ")),
                reasons: missing.iter().map(|m| json!({"missing": m})).collect(),
            });
        }
        let mut pessimistic_capacity_a = None;
        if let (Some((rise_dec, _)), Some(drill_nm)) = (&temp_rise, effective_drill_for_count) {
            if let Some((count, cap_a)) = power::ipc2221_min_via_count_exact(current_dec.as_str(), drill_nm, rise_dec.as_str()) {
                derived_via_count = Some(count);
                pessimistic_capacity_a = Some(cap_a);
            } else {
                conflicts.push(BranchConflict {
                    code: "infeasible_via_count".into(),
                    properties: vec!["min_via_count".into(), "min_via_drill_nm".into()],
                    layer: None,
                    message: format!("Cannot derive parallel via count for {} A at drill {drill_nm} nm.", current_dec.as_str()),
                });
            }
        }
        ViaCountDerivation {
            current_a: current_dec.as_str().to_owned(),
            temp_rise_k: temp_rise.as_ref().map(|(d, _)| d.clone()),
            temp_rise_source: temp_rise.as_ref().map(|(_, s)| *s),
            drill_nm: effective_drill_for_count,
            barrel_wall_nm: VIA_PLATING_RANGE_NM.0,
            pessimistic_capacity_a,
            derived_min_via_count: derived_via_count,
            explicit_min_via_count: branch.min_via_count,
            incomplete_intent,
            missing_inputs: missing,
        }
    });

    let explicit_count = branch.min_via_count.map(u32::from).unwrap_or(1);
    let derived_count = derived_via_count.unwrap_or(1);
    let min_via_count = 1u32.max(explicit_count).max(derived_count);
    let min_via_count_provenance = if derived_via_count.is_some_and(|c| c >= explicit_count) {
        DimensionProvenance {
            level: Level::Branch,
            source: "net_branch_ipc2221_via_barrel".into(),
            rule_id: Some(branch.id),
            revision: Some(branch.revision),
            value_nm: i64::from(min_via_count),
        }
    } else if branch.min_via_count.is_some() {
        DimensionProvenance {
            level: Level::Branch,
            source: "net_branch".into(),
            rule_id: Some(branch.id),
            revision: Some(branch.revision),
            value_nm: i64::from(min_via_count),
        }
    } else {
        DimensionProvenance { level: Level::Board, source: "builtin_default".into(), rule_id: None, revision: None, value_nm: 1 }
    };

    let via = ViaResolution {
        min_diameter_nm: min_via_dia.value_nm,
        preferred_diameter_nm: pref_via_dia,
        max_diameter_nm: max_via_dia.value_nm,
        min_drill_nm: min_via_drill.value_nm,
        preferred_drill_nm: pref_via_drill,
        max_drill_nm: max_via_drill.value_nm,
        min_annular_ring_nm: min_annular_ring.value_nm,
        min_via_count,
        min_diameter_provenance: min_via_dia,
        preferred_diameter_provenance: pref_via_dia_prov,
        max_diameter_provenance: max_via_dia,
        min_drill_provenance: min_via_drill,
        preferred_drill_provenance: pref_via_drill_prov,
        max_drill_provenance: max_via_drill,
        min_annular_ring_provenance: min_annular_ring,
        min_via_count_provenance,
        count_derivation,
    };

    let feasible = conflicts.is_empty();
    BranchResolution {
        branch_id: branch.id,
        revision: branch.revision,
        name: branch.name.clone(),
        net: branch.net,
        health,
        review_reasons,
        clearance_nm: clearance_prov.value_nm,
        clearance_level: clearance_prov.level,
        clearance_provenance: clearance_prov,
        layers,
        default_width,
        via,
        conflicts,
        preference_conflicts,
        warnings,
        feasible,
    }
}

/// Recheck net liveness, split watermark and member pads for one branch using the reusable
/// snapshot index and targeted footprint lookups rather than scanning the entire board.
fn check_branch_review_reasons(view: BoardView<'_>, branch: &NetBranch) -> (Vec<Value>, u32) {
    if let Ok((snapshot, _)) = snapshot_index_with_fill(view) {
        let splits = snapshot.splits.get(&branch.net).copied().unwrap_or_default();
        return (indexed_review(view, branch, &snapshot), splits);
    }
    // Invalid spatial geometry does not prevent explicit branch inspection.
    let live = super::membership::Membership::new(view);
    (live.review_reasons(view.project(), branch), live.splits.get(&branch.net).copied().unwrap_or_default())
}

fn indexed_review(view: BoardView<'_>, branch: &NetBranch, snapshot: &BranchSnapshotIndex) -> Vec<Value> {
    let BranchSnapshotIndex { nets, locals, splits, .. } = snapshot;
    let project = view.project();
    let mut reasons = Vec::new();
    let net_active =
        locals.contains(&branch.net) || matches!(project.net_registry.canonical_record(branch.net).map(|r| &r.state), Some(State::Active {}));
    if !net_active {
        reasons.push(json!({"kind":"NetInactive"}));
    }
    let current_splits = splits.get(&branch.net).copied().unwrap_or_default();
    if branch.net_splits_seen != current_splits {
        reasons.push(json!({"kind":"NetSplit","net_splits":current_splits}));
    }
    let mut fp_cache: BTreeMap<u64, Option<BTreeMap<String, Option<usize>>>> = BTreeMap::new();
    for &pad in &branch.pads {
        let fp_num = pad.footprint_id();
        let entry = fp_cache.entry(fp_num).or_insert_with(|| {
            let fp_id = format!("footprint-{fp_num}");
            view.indexed_copper(view.placement(&fp_id)?, snapshot.terminals.as_ref())
                .map(|fp| fp.pads.into_iter().map(|p| (p.number, p.net_membership)).collect())
        });
        let pad_str = pad_number_str(pad);
        match entry.as_ref().and_then(|pads| pads.get(&pad_str).copied()) {
            None => reasons.push(json!({"kind":"PadMissing","pad":pad,"actual_net":Value::Null})),
            Some(None) => reasons.push(json!({"kind":"PadUnassigned","pad":pad,"actual_net":Value::Null})),
            Some(Some(membership)) => {
                let actual = nets.get(&membership).copied();
                if actual != Some(branch.net) {
                    reasons.push(json!({"kind":"PadNetChanged","pad":pad,"actual_net":actual}));
                }
            }
        }
    }
    reasons
}

fn pad_number_str(pad: PadRef) -> String {
    let name = pad.geometry_name();
    name.split_once(':').map_or(name.clone(), |(_, num)| num.to_owned())
}

fn validate_layer(view: BoardView<'_>, layer: Option<Uuid>) -> Result<(), CommandError> {
    let Some(layer_id) = layer else {
        return Ok(());
    };
    let is_copper = view.layers().into_iter().any(|record| record.purpose == LayerPurpose::Copper && record.id == layer_id);
    if !is_copper {
        return Err(CommandError::InvalidParams("Route rules require a copper layer of the addressed board.".into()));
    }
    Ok(())
}

/// Representative (preferred, min) widths for candidate sorting.
/// Uses the requested layer when present, otherwise the most demanding copper layer,
/// or the layer-independent `default_width` when the board has no copper setup.
fn candidate_sort_widths(resolution: &BranchResolution, layer: Option<Uuid>) -> (Option<i64>, i64) {
    if let Some(layer_id) = layer
        && let Some(row) = resolution.layers.iter().find(|r| r.layer == layer_id)
    {
        return (row.preferred_width_nm, row.min_width_nm);
    }
    if !resolution.layers.is_empty() {
        let min_w = resolution.layers.iter().map(|r| r.min_width_nm).max().unwrap_or(track::MIN_WIDTH_NM);
        let pref_w = resolution.layers.iter().filter_map(|r| r.preferred_width_nm).max();
        return (pref_w, min_w);
    }
    if let Some(width) = &resolution.default_width {
        return (width.preferred_width_nm, width.min_width_nm);
    }
    (None, track::MIN_WIDTH_NM)
}

/// Shared-pad candidate ordering:
/// descending effective preferred width, descending minimum, ascending name, ascending UUID.
fn compare_candidates(a: &BranchCandidate, b: &BranchCandidate) -> std::cmp::Ordering {
    b.effective_preferred_width_nm
        .cmp(&a.effective_preferred_width_nm)
        .then_with(|| b.effective_min_width_nm.cmp(&a.effective_min_width_nm))
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.branch_id.cmp(&b.branch_id))
}

fn empty_fast_path() -> BranchQueryResult {
    BranchQueryResult {
        net: None,
        selected_source: SelectedSource::NetDefault,
        selected: None,
        candidates: Vec::new(),
        warnings: Vec::new(),
        fast_path: true,
    }
}

/// Pick the first feasible candidate in already-sorted order; fall back to Net Default if none qualify.
fn select_first_feasible(candidates: &[BranchCandidate]) -> (SelectedSource, Option<BranchResolution>) {
    match candidates.iter().find(|c| c.resolution.feasible) {
        Some(top) => {
            (SelectedSource::Branch { branch_id: top.branch_id, revision: top.revision, name: top.name.clone() }, Some(top.resolution.clone()))
        }
        None => (SelectedSource::NetDefault, None),
    }
}

/// Look up the board membership currently assigned to one pad without scanning the full board.
fn pad_membership(view: BoardView<'_>, pad: PadRef) -> Result<Option<usize>, CommandError> {
    let fp_id = format!("footprint-{}", pad.footprint_id());
    let fp = view.footprint(&fp_id).ok_or_else(|| CommandError::NotFound(format!("Unknown footprint {fp_id}.")))?;
    let pad_num = pad_number_str(pad);
    let item =
        fp.pads.into_iter().find(|p| p.number == pad_num).ok_or_else(|| CommandError::NotFound(format!("Unknown pad {pad_num} on {fp_id}.")))?;
    Ok(item.net_membership)
}

/// Look up the persistent net currently assigned to one pad without scanning the full board.
fn pad_persistent_net_with(view: BoardView<'_>, pad: PadRef, snapshot: &BranchSnapshotIndex) -> Result<Option<Uuid>, CommandError> {
    let id = format!("footprint-{}", pad.footprint_id());
    let number = pad_number_str(pad);
    let item = view
        .placement(&id)
        .and_then(|fp| view.indexed_copper(fp, snapshot.terminals.as_ref()))
        .and_then(|fp| fp.pads.into_iter().find(|p| p.number == number));
    match item {
        Some(item) => Ok(item.net_membership.and_then(|m| snapshot.nets.get(&m).copied())),
        None if snapshot.branches_by_pad.contains_key(&pad) => Ok(None), // retain PadMissing diagnostics
        None => Err(CommandError::NotFound(format!("Unknown pad {number} on {id}."))),
    }
}

/// Resolve active Net Branch candidates containing `pad`, ordered by descending effective
/// preferred width, descending minimum width, ascending name then UUID.
/// Excludes `needs_review` branches from automatic choices with warnings and reasons,
/// and never automatically recommends an infeasible branch.
pub fn branches_for_pad(view: BoardView<'_>, pad: PadRef, layer: Option<Uuid>) -> Result<BranchQueryResult, CommandError> {
    validate_layer(view, layer)?;
    if view.project().board.net_branches.is_empty() {
        let membership = pad_membership(view, pad)?;
        let net = membership.and_then(|m| {
            let project = view.project();
            let mut nets = persistent_nets(project, &view.net_counterparts());
            nets.extend(local_ids(project));
            nets.get(&m).copied()
        });
        let mut fast = empty_fast_path();
        fast.net = net;
        return Ok(fast);
    }

    indexed_pad_query(view, pad, pad, layer)
}

/// Resolve active Net Branch candidates containing BOTH `pad_a` and `pad_b` (intersection),
/// ordered by descending effective preferred width, descending minimum, ascending name then UUID.
pub fn branches_for_pad_pair(view: BoardView<'_>, pad_a: PadRef, pad_b: PadRef, layer: Option<Uuid>) -> Result<BranchQueryResult, CommandError> {
    validate_layer(view, layer)?;
    if view.project().board.net_branches.is_empty() {
        let mem_a = pad_membership(view, pad_a)?;
        let mem_b = pad_membership(view, pad_b)?;
        let mut fast = empty_fast_path();
        if mem_a.is_some() && mem_a == mem_b {
            let project = view.project();
            let mut nets = persistent_nets(project, &view.net_counterparts());
            nets.extend(local_ids(project));
            fast.net = mem_a.and_then(|m| nets.get(&m).copied());
        }
        return Ok(fast);
    }

    indexed_pad_query(view, pad_a, pad_b, layer)
}

/// Start with authored addresses, not their current net. A moved member must still
/// explain why the original branch disappeared, even if the pair no longer shares a net.
fn indexed_pad_query(view: BoardView<'_>, pad_a: PadRef, pad_b: PadRef, layer: Option<Uuid>) -> Result<BranchQueryResult, CommandError> {
    let (snapshot, _) = snapshot_index_with_fill(view)?;
    let net_a = pad_persistent_net_with(view, pad_a, &snapshot)?;
    let net_b = if pad_a == pad_b { net_a } else { pad_persistent_net_with(view, pad_b, &snapshot)? };
    let net = net_a.filter(|_| net_a == net_b);
    let project = view.project();
    let mut candidates = Vec::new();
    let mut warnings = Vec::new();

    if let Some(indices) = snapshot.branches_by_pad.get(&pad_a) {
        for &b_idx in indices {
            let branch = &project.board.net_branches[b_idx];
            if branch.pads.binary_search(&pad_b).is_err() {
                continue;
            }
            let reasons = indexed_review(view, branch, &snapshot);
            if !reasons.is_empty() {
                warnings.push(BranchWarning {
                    code: "needs_review".into(),
                    branch_id: Some(branch.id),
                    branch_name: Some(branch.name.clone()),
                    layer: None,
                    message: format!("Excluded net branch '{}' from automatic selection because it needs review.", branch.name),
                    reasons,
                });
                continue;
            }
            if net != Some(branch.net) {
                continue;
            }
            let resolution = resolve_branch_inner(view, branch, Vec::new(), layer, Mode::Live, branch.net_splits_seen);
            let (eff_pref, eff_min) = candidate_sort_widths(&resolution, layer);
            candidates.push(BranchCandidate {
                branch_id: branch.id,
                revision: branch.revision,
                name: branch.name.clone(),
                net: branch.net,
                status: CandidateStatus::PadCandidate,
                effective_preferred_width_nm: eff_pref,
                effective_min_width_nm: eff_min,
                resolution,
            });
        }
    }

    candidates.sort_by(compare_candidates);
    let (selected_source, selected) = select_first_feasible(&candidates);
    if let Some(sel) = &selected {
        warnings.extend(sel.warnings.iter().cloned());
    }

    Ok(BranchQueryResult { net, selected_source, selected, candidates, warnings, fast_path: false })
}

/// Seed copper identity for `branches_for_copper`.
#[derive(Clone, Copy)]
enum CopperSeed {
    Track { index: usize, layer: Uuid, width_nm: i64 },
    Arc { index: usize, layer: Uuid, width_nm: i64 },
    Via { index: usize },
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BfsNode {
    Track(usize),
    Arc(usize),
    Via(usize),
    Pad(usize, usize),
    ZoneIsland(usize, usize),
}

type PadLandEntry = (Uuid, Contour, [f64; 4]);

struct CachedPad {
    pad_ref: PadRef,
    lands: Vec<PadLandEntry>,
    membership: Option<usize>,
}

struct ComponentTrace {
    component_count: usize,
    pads: BTreeSet<PadRef>,
    memberships: BTreeSet<usize>,
    unresolved_zone_nets: BTreeSet<Uuid>,
    active_unprojected_via_nets: BTreeSet<Uuid>,
    inactive_via_intent: bool,
}

fn shares_layer(a: &[Uuid], b: &[Uuid]) -> bool {
    a.iter().any(|l| b.contains(l))
}

fn find_copper_seed(view: BoardView<'_>, copper_id: Uuid, layer: Option<Uuid>) -> Result<CopperSeed, CommandError> {
    if let Ok(index) = view.tracks().binary_search_by_key(&copper_id, |t| t.id) {
        let t = &view.tracks()[index];
        if let Some(req) = layer
            && req != t.layer
        {
            return Err(CommandError::InvalidParams("Requested layer does not match the addressed track.".into()));
        }
        return Ok(CopperSeed::Track { index, layer: t.layer, width_nm: t.width_nm });
    }
    if let Ok(index) = view.arc_tracks().binary_search_by_key(&copper_id, |a| a.id) {
        let a = &view.arc_tracks()[index];
        if let Some(req) = layer
            && req != a.layer
        {
            return Err(CommandError::InvalidParams("Requested layer does not match the addressed arc track.".into()));
        }
        return Ok(CopperSeed::Arc { index, layer: a.layer, width_nm: a.width_nm });
    }
    if let Ok(index) = view.vias().binary_search_by_key(&copper_id, |v| v.id) {
        let v = &view.vias()[index];
        if let Some(req) = layer
            && let Some(span) = &v.span
            && !span.layers().contains(&req)
        {
            return Err(CommandError::InvalidParams("Requested layer is outside the addressed via span.".into()));
        }
        return Ok(CopperSeed::Via { index });
    }
    Err(CommandError::NotFound("Unknown copper object.".into()))
}

/// Resolve pad copper lands and intrinsic membership for one placement index, cached per query.
fn resolve_footprint_pads<'a>(
    view: BoardView<'_>,
    snapshot: &BranchSnapshotIndex,
    fp_cache: &'a mut BTreeMap<usize, Vec<CachedPad>>,
    fp_idx: usize,
) -> &'a [CachedPad] {
    fp_cache.entry(fp_idx).or_insert_with(|| {
        let placements = view.project().board.footprints();
        let Some(fp) = placements.get(fp_idx) else { return Vec::new() };
        let Some(placed) = view.indexed_copper(fp, snapshot.terminals.as_ref()) else { return Vec::new() };
        let mut pads = Vec::with_capacity(placed.pads.len());
        for p in placed.pads {
            let Some(pad) = Pad::parse(&placed.id, &p.number) else { continue };
            let mut lands = Vec::new();
            if snapshot.all_copper_layers.is_empty() {
                if let Some(land) = p.default_copper_land() {
                    let c = land.contour();
                    let b = c.bounds();
                    lands.push((Uuid::nil(), c, b));
                }
            } else {
                for &l in &snapshot.all_copper_layers {
                    if let Some(land) = p.copper_land_on(l) {
                        let c = land.contour();
                        let b = c.bounds();
                        lands.push((l, c, b));
                    }
                }
            }
            pads.push(CachedPad { pad_ref: pad.into(), lands, membership: p.net_membership });
        }
        pads
    })
}

/// Bounded local BFS starting from `seeds`, using the reusable snapshot spatial index so only
/// spatially overlapping copper is inspected. Preserves intrinsic local track/arc/via, pad and
/// active via-address memberships (matching `board/via_nets.rs`) before mapping to persistent IDs.
fn collect_connected_component_from_nodes(
    view: BoardView<'_>,
    snapshot: &BranchSnapshotIndex,
    ready_fill: Option<&Fill>,
    seeds: &[BfsNode],
    fp_cache: &mut BTreeMap<usize, Vec<CachedPad>>,
) -> Result<ComponentTrace, CommandError> {
    let project = view.project();
    let local_nets = &project.board.local_nets;
    let tracks = view.tracks();
    let arcs = view.arc_tracks();
    let vias = view.vias();

    let mut arc_contours: BTreeMap<usize, Contour> = BTreeMap::new();
    let mut visited: BTreeSet<BfsNode> = BTreeSet::new();
    let mut queue: VecDeque<BfsNode> = VecDeque::new();
    let mut component_pads: BTreeSet<PadRef> = BTreeSet::new();
    let mut component_memberships: BTreeSet<usize> = BTreeSet::new();
    let mut unresolved_zone_nets: BTreeSet<Uuid> = BTreeSet::new();
    let mut active_unprojected_via_nets: BTreeSet<Uuid> = BTreeSet::new();
    let mut inactive_via_intent = false;

    // Drain one connected component before taking the next unvisited point hit.
    // Memberships across components diagnose ambiguous nets, never completion.
    let mut remaining = seeds.iter().copied();
    let mut component_count = 0;

    let mut cand_tracks = Vec::new();
    let mut cand_arcs = Vec::new();
    let mut cand_zones = Vec::new();

    while let Some(node) = queue.pop_front().or_else(|| {
        let seed = remaining.find(|&seed| visited.insert(seed))?;
        component_count += 1;
        Some(seed)
    }) {
        let shapes: Vec<(Vec<Uuid>, Contour, [f64; 4])> = match node {
            BfsNode::Track(i) => {
                let t = &tracks[i];
                if let Some(m) = local_nets.copper(t.id) {
                    component_memberships.insert(m);
                }
                let contour = Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.0);
                vec![(vec![t.layer], contour, snapshot.track_bounds[i])]
            }
            BfsNode::Arc(i) => {
                let a = &arcs[i];
                if let Some(m) = local_nets.copper(a.id) {
                    component_memberships.insert(m);
                }
                let contour = match arc_contours.get(&i) {
                    Some(c) => c.clone(),
                    None => {
                        let c = Contour::circular(a)?;
                        arc_contours.insert(i, c.clone());
                        c
                    }
                };
                vec![(vec![a.layer], contour, snapshot.arc_bounds[i])]
            }
            BfsNode::Via(i) => {
                let v = &vias[i];
                if let Some(address) = v.net_assignment {
                    if project.via_net_state(address) == "active" {
                        if let Some(&member) = snapshot.accepted_intent.ids.get(&address.net) {
                            component_memberships.insert(member);
                        } else {
                            active_unprojected_via_nets.insert(address.net);
                        }
                    } else {
                        inactive_via_intent = true;
                    }
                } else if let Some(m) = local_nets.copper(v.id) {
                    component_memberships.insert(m);
                }
                let layers = v.span.as_ref().map_or_else(|| snapshot.all_copper_layers.clone(), |s| s.layers());
                let contour = Contour::capsule(v.at, v.at, v.diameter_nm as f64 / 2.0);
                vec![(layers, contour, snapshot.via_bounds[i])]
            }
            BfsNode::Pad(fp_idx, pad_idx) => {
                let pads = resolve_footprint_pads(view, snapshot, fp_cache, fp_idx);
                if let Some(pad) = pads.get(pad_idx) {
                    component_pads.insert(pad.pad_ref);
                    if let Some(m) = pad.membership {
                        component_memberships.insert(m);
                    }
                    pad.lands.iter().map(|(l, c, b)| (vec![*l], c.clone(), *b)).collect()
                } else {
                    Vec::new()
                }
            }
            BfsNode::ZoneIsland(z_idx, i_idx) => {
                if let Some(fill) = ready_fill {
                    let zone = &fill.zones[z_idx];
                    if let Some(&m) = snapshot.accepted_intent.ids.get(&zone.net).or_else(|| snapshot.net_to_membership.get(&zone.net)) {
                        component_memberships.insert(m);
                    } else {
                        unresolved_zone_nets.insert(zone.net);
                    }
                    let island = &zone.islands[i_idx];
                    if let Some(bounds) = island.region.bounds_nm() {
                        let anchor = crate::schematic::Point { x_nm: bounds[0].round() as i64, y_nm: bounds[1].round() as i64 };
                        let contour = Contour::from_regions(Arc::new(island.region.clone()), anchor);
                        vec![(vec![zone.layer], contour, bounds)]
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            }
        };

        for (layers, contour, bounds) in shapes {
            // 1. Touching tracks on matching layer(s) via layer-scoped spatial index.
            snapshot.track_candidates(bounds, &layers, &mut cand_tracks);
            for &ti in &cand_tracks {
                if visited.contains(&BfsNode::Track(ti)) {
                    continue;
                }
                #[cfg(test)]
                COPPER_QUERY_CANDIDATE_SHAPES.with(|c| c.set(c.get() + 1));
                let t = &tracks[ti];
                let cand = Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.0);
                if contour.touches(&cand) {
                    visited.insert(BfsNode::Track(ti));
                    queue.push_back(BfsNode::Track(ti));
                }
            }

            // 2. Touching arc tracks on matching layer(s), constructing circular contours lazily.
            snapshot.arc_candidates(bounds, &layers, &mut cand_arcs);
            for &ai in &cand_arcs {
                if visited.contains(&BfsNode::Arc(ai)) {
                    continue;
                }
                #[cfg(test)]
                COPPER_QUERY_CANDIDATE_SHAPES.with(|c| c.set(c.get() + 1));
                let cand = match arc_contours.get(&ai) {
                    Some(c) => c.clone(),
                    None => {
                        let c = Contour::circular(&arcs[ai])?;
                        arc_contours.insert(ai, c.clone());
                        c
                    }
                };
                if contour.touches(&cand) {
                    visited.insert(BfsNode::Arc(ai));
                    queue.push_back(BfsNode::Arc(ai));
                }
            }

            // 3. Touching vias via spatial index.
            for vi in snapshot.via_candidates(bounds) {
                if visited.contains(&BfsNode::Via(vi)) {
                    continue;
                }
                #[cfg(test)]
                COPPER_QUERY_CANDIDATE_SHAPES.with(|c| c.set(c.get() + 1));
                let v = &vias[vi];
                let layer_ok = match &v.span {
                    Some(span) => shares_layer(&layers, &span.layers()),
                    None => shares_layer(&layers, &snapshot.all_copper_layers),
                };
                if !layer_ok {
                    continue;
                }
                let cand = Contour::capsule(v.at, v.at, v.diameter_nm as f64 / 2.0);
                if contour.touches(&cand) {
                    visited.insert(BfsNode::Via(vi));
                    queue.push_back(BfsNode::Via(vi));
                }
            }

            // 4. Touching pads strictly within spatially overlapping footprints.
            for fp_idx in snapshot.footprint_candidates(bounds) {
                #[cfg(test)]
                COPPER_QUERY_CANDIDATE_SHAPES.with(|c| c.set(c.get() + 1));
                let pads = resolve_footprint_pads(view, snapshot, fp_cache, fp_idx);
                for (pad_idx, pad) in pads.iter().enumerate() {
                    if visited.contains(&BfsNode::Pad(fp_idx, pad_idx)) {
                        continue;
                    }
                    let touches_pad = pad.lands.iter().any(|(l, c, b)| {
                        layers.contains(l) && !(b[2] < bounds[0] || b[0] > bounds[2] || b[3] < bounds[1] || b[1] > bounds[3]) && contour.touches(c)
                    });
                    if touches_pad {
                        visited.insert(BfsNode::Pad(fp_idx, pad_idx));
                        queue.push_back(BfsNode::Pad(fp_idx, pad_idx));
                    }
                }
            }

            // 5. Touching ready zone fill islands on matching layer(s) via spatial index.
            if let Some(fill) = ready_fill {
                snapshot.zone_candidates(bounds, &layers, &mut cand_zones);
                for &(z_idx, i_idx) in &cand_zones {
                    if visited.contains(&BfsNode::ZoneIsland(z_idx, i_idx)) {
                        continue;
                    }
                    #[cfg(test)]
                    COPPER_QUERY_CANDIDATE_SHAPES.with(|c| c.set(c.get() + 1));
                    let island = &fill.zones[z_idx].islands[i_idx];
                    let Some(ib) = island.region.bounds_nm() else { continue };
                    let anchor = crate::schematic::Point { x_nm: ib[0].round() as i64, y_nm: ib[1].round() as i64 };
                    let ic = Contour::from_regions(Arc::new(island.region.clone()), anchor);
                    if contour.touches(&ic) {
                        visited.insert(BfsNode::ZoneIsland(z_idx, i_idx));
                        queue.push_back(BfsNode::ZoneIsland(z_idx, i_idx));
                    }
                }
            }
        }
    }

    Ok(ComponentTrace {
        component_count,
        pads: component_pads,
        memberships: component_memberships,
        unresolved_zone_nets,
        active_unprojected_via_nets,
        inactive_via_intent,
    })
}

/// Resolve the connected component's board membership indices for one copper object UUID.
/// Used by `pcb.route_rules` to resolve ordinary net/class policy independently of branch storage.
/// Fails closed when inactive or unprojected via/zone intent prevents unambiguous attribution.
pub(crate) fn copper_component_memberships(view: BoardView<'_>, copper_id: Uuid, layer: Option<Uuid>) -> Result<Vec<usize>, CommandError> {
    view.require_no_teardrops().map_err(CommandError::Unavailable)?;
    validate_layer(view, layer)?;
    let seed = find_copper_seed(view, copper_id, layer)?;
    let (snapshot, ready_fill) = snapshot_index_with_fill(view)?;
    let start_node = match seed {
        CopperSeed::Track { index, .. } => BfsNode::Track(index),
        CopperSeed::Arc { index, .. } => BfsNode::Arc(index),
        CopperSeed::Via { index } => BfsNode::Via(index),
    };
    let mut fp_cache = BTreeMap::new();
    let trace = collect_connected_component_from_nodes(view, &snapshot, ready_fill.as_deref(), &[start_node], &mut fp_cache)?;
    let has_unresolved = trace.inactive_via_intent || !trace.active_unprojected_via_nets.is_empty() || !trace.unresolved_zone_nets.is_empty();
    if has_unresolved && trace.memberships.len() <= 1 {
        return Ok(Vec::new());
    }
    Ok(trace.memberships.into_iter().collect())
}

/// Validate unambiguous net identity from a traced component, comparing distinct local/board
/// memberships BEFORE mapping to persistent IDs and failing closed on conflicts or unmapped intent.
enum ComponentNet {
    Unassigned,
    Conflicting { reasons: Vec<Value> },
    Unresolved { reasons: Vec<Value> },
    Resolved(Uuid),
}

fn classify_component_net(snapshot: &BranchSnapshotIndex, trace: &ComponentTrace) -> ComponentNet {
    let distinct_named_sources = trace.memberships.len() + trace.unresolved_zone_nets.len() + trace.active_unprojected_via_nets.len();
    if distinct_named_sources == 0 && !trace.inactive_via_intent {
        return ComponentNet::Unassigned;
    }
    // Two named nets outrank an inactive target: the copper is shorted either way (matches board/track.rs).
    if distinct_named_sources > 1 {
        let mut reasons: Vec<Value> = trace
            .memberships
            .iter()
            .map(|&m| match snapshot.nets.get(&m) {
                Some(&net_id) => json!({"net": net_id, "membership": m}),
                None => json!({"membership": m}),
            })
            .collect();
        for &z_net in &trace.unresolved_zone_nets {
            reasons.push(json!({"net": z_net}));
        }
        for &v_net in &trace.active_unprojected_via_nets {
            reasons.push(json!({"net": v_net, "unresolved_via_intent": true}));
        }
        if trace.inactive_via_intent {
            reasons.push(json!({"inactive_via_intent": true}));
        }
        return ComponentNet::Conflicting { reasons };
    }
    if trace.inactive_via_intent || !trace.active_unprojected_via_nets.is_empty() || !trace.unresolved_zone_nets.is_empty() {
        let mut reasons: Vec<Value> = trace.unresolved_zone_nets.iter().map(|n| json!({"net": n})).collect();
        for &v_net in &trace.active_unprojected_via_nets {
            reasons.push(json!({"net": v_net, "unresolved_via_intent": true}));
        }
        if trace.inactive_via_intent {
            reasons.push(json!({"inactive_via_intent": true}));
        }
        return ComponentNet::Unresolved { reasons };
    }
    let Some(&member) = trace.memberships.iter().next() else {
        return ComponentNet::Unassigned;
    };
    match snapshot.nets.get(&member).copied() {
        Some(net_id) => ComponentNet::Resolved(net_id),
        None => ComponentNet::Unresolved { reasons: vec![json!({"membership": member})] },
    }
}

/// Contact-aware branch selection for a single unambiguous net and connected component.
/// `copper_contacts` lists `(layer, Option<width_nm>)` for each hit copper seed (`None` width = via).
fn select_branches_for_component(
    view: BoardView<'_>,
    snapshot: &BranchSnapshotIndex,
    net_id: Uuid,
    component_pads: &BTreeSet<PadRef>,
    copper_contacts: &[(Option<Uuid>, Option<i64>)],
    query_layer: Option<Uuid>,
) -> BranchQueryResult {
    let project = view.project();
    let mut unfinished_compat = Vec::new();
    let mut completed_compat = Vec::new();
    let mut below_min = Vec::new();
    let mut warnings = Vec::new();

    if let Some(indices) = snapshot.branches_by_net.get(&net_id) {
        for &b_idx in indices {
            let branch = &project.board.net_branches[b_idx];
            let has_on = branch.pads.iter().any(|p| component_pads.contains(p));
            if !has_on {
                continue;
            }
            #[cfg(test)]
            COPPER_QUERY_BRANCHES_CHECKED.with(|c| c.set(c.get() + 1));

            let reasons = indexed_review(view, branch, snapshot);
            if !reasons.is_empty() {
                warnings.push(BranchWarning {
                    code: "needs_review".into(),
                    branch_id: Some(branch.id),
                    branch_name: Some(branch.name.clone()),
                    layer: None,
                    message: format!("Excluded net branch '{}' from automatic selection because it needs review.", branch.name),
                    reasons,
                });
                continue;
            }

            let resolution = resolve_branch_inner(view, branch, Vec::new(), query_layer, Mode::Live, branch.net_splits_seen);
            let (eff_pref, eff_min) = candidate_sort_widths(&resolution, query_layer);
            let has_off = branch.pads.iter().any(|p| !component_pads.contains(p));
            let compatible = copper_contacts.iter().any(|&(c_layer, c_width)| match c_width {
                None => true, // Via or zone contact is width-exempt.
                Some(width_nm) => {
                    let layer_min = c_layer.and_then(|l| resolution.layers.iter().find(|r| r.layer == l).map(|r| r.min_width_nm)).unwrap_or(eff_min);
                    width_nm >= layer_min
                }
            });

            let status = if !compatible {
                CandidateStatus::BelowMinimum
            } else if has_off {
                CandidateStatus::UnfinishedCompatible
            } else {
                CandidateStatus::CompletedCompatible
            };

            let cand = BranchCandidate {
                branch_id: branch.id,
                revision: branch.revision,
                name: branch.name.clone(),
                net: branch.net,
                status,
                effective_preferred_width_nm: eff_pref,
                effective_min_width_nm: eff_min,
                resolution,
            };

            match status {
                CandidateStatus::UnfinishedCompatible => unfinished_compat.push(cand),
                CandidateStatus::CompletedCompatible => completed_compat.push(cand),
                CandidateStatus::BelowMinimum => below_min.push(cand),
                CandidateStatus::PadCandidate => {}
            }
        }
    }

    unfinished_compat.sort_by(compare_candidates);
    completed_compat.sort_by(compare_candidates);
    below_min.sort_by(compare_candidates);

    // Pick the first feasible compatible candidate: unfinished before completed, else Net Default.
    let (selected_source, selected) = if let Some(top) = unfinished_compat.iter().find(|c| c.resolution.feasible) {
        (SelectedSource::Branch { branch_id: top.branch_id, revision: top.revision, name: top.name.clone() }, Some(top.resolution.clone()))
    } else if let Some(top) = completed_compat.iter().find(|c| c.resolution.feasible) {
        (SelectedSource::Branch { branch_id: top.branch_id, revision: top.revision, name: top.name.clone() }, Some(top.resolution.clone()))
    } else {
        (SelectedSource::NetDefault, None)
    };

    if let Some(sel) = &selected {
        warnings.extend(sel.warnings.iter().cloned());
    }

    let mut candidates = unfinished_compat;
    candidates.extend(completed_compat);
    candidates.extend(below_min);

    BranchQueryResult { net: Some(net_id), selected_source, selected, candidates, warnings, fast_path: false }
}

/// Contact-aware branch query for a routed track, arc track, or via UUID.
///
/// Refuses stored teardrops (matching `route_rules_at`), bounds traversal to the contacted
/// net and connected copper component via the snapshot spatial index, compares distinct
/// intrinsic memberships before persistent mapping, and selects the widest feasible
/// unfinished branch before completed branches (never selecting an infeasible branch).
pub fn branches_for_copper(view: BoardView<'_>, copper_id: Uuid, layer: Option<Uuid>) -> Result<BranchQueryResult, CommandError> {
    view.require_no_teardrops().map_err(CommandError::Unavailable)?;
    validate_layer(view, layer)?;
    let seed = find_copper_seed(view, copper_id, layer)?;
    if view.project().board.net_branches.is_empty() {
        return Ok(empty_fast_path());
    }

    let (snapshot, ready_fill) = snapshot_index_with_fill(view)?;
    let start_node = match seed {
        CopperSeed::Track { index, .. } => BfsNode::Track(index),
        CopperSeed::Arc { index, .. } => BfsNode::Arc(index),
        CopperSeed::Via { index } => BfsNode::Via(index),
    };
    let mut fp_cache = BTreeMap::new();
    let trace = collect_connected_component_from_nodes(view, &snapshot, ready_fill.as_deref(), &[start_node], &mut fp_cache)?;

    let net_id = match classify_component_net(&snapshot, &trace) {
        ComponentNet::Unassigned => {
            return Ok(BranchQueryResult {
                net: None,
                selected_source: SelectedSource::NetDefault,
                selected: None,
                candidates: Vec::new(),
                warnings: Vec::new(),
                fast_path: false,
            });
        }
        ComponentNet::Conflicting { reasons } => {
            return Ok(BranchQueryResult {
                net: None,
                selected_source: SelectedSource::NetDefault,
                selected: None,
                candidates: Vec::new(),
                warnings: vec![BranchWarning {
                    code: "conflicting_nets".into(),
                    branch_id: None,
                    branch_name: None,
                    layer,
                    message: "Connected copper joins multiple distinct nets; staying at Net Default.".into(),
                    reasons,
                }],
                fast_path: false,
            });
        }
        ComponentNet::Unresolved { reasons } => {
            return Ok(BranchQueryResult {
                net: None,
                selected_source: SelectedSource::NetDefault,
                selected: None,
                candidates: Vec::new(),
                warnings: vec![BranchWarning {
                    code: "unresolved_net".into(),
                    branch_id: None,
                    branch_name: None,
                    layer,
                    message: "Connected copper has assigned net intent without a resolved persistent net; staying at Net Default.".into(),
                    reasons,
                }],
                fast_path: false,
            });
        }
        ComponentNet::Resolved(net_id) => net_id,
    };

    let (contact_layer, contact_width_nm) = match seed {
        CopperSeed::Track { layer: l, width_nm, .. } | CopperSeed::Arc { layer: l, width_nm, .. } => (Some(l), Some(width_nm)),
        CopperSeed::Via { .. } => (layer, None),
    };

    Ok(select_branches_for_component(view, &snapshot, net_id, &trace.pads, &[(contact_layer, contact_width_nm)], contact_layer))
}

/// Contact-aware branch query at a point `at` (for `pcb.route_rules` `at` queries when the board
/// has branches). Gathers ALL contacts touching `at` on `layer` (or across all copper layers when
/// `layer` is omitted), verifies unambiguous intended net membership across every contacted
/// island, and returns Net Default plus a diagnostic on conflicts.
pub(crate) fn branches_for_point(view: BoardView<'_>, at: crate::schematic::Point, layer: Option<Uuid>) -> Result<BranchQueryResult, CommandError> {
    if view.project().board.net_branches.is_empty() {
        return Ok(empty_fast_path());
    }
    let (snapshot, ready_fill) = snapshot_index_with_fill(view)?;
    let contact = Contour::capsule(at, at, 0.0);
    let bounds = contact.bounds();
    let query_layers: Vec<Uuid> = match layer {
        Some(l) => vec![l],
        None if snapshot.all_copper_layers.is_empty() => vec![Uuid::nil()],
        None => snapshot.all_copper_layers.clone(),
    };

    let mut fp_cache: BTreeMap<usize, Vec<CachedPad>> = BTreeMap::new();
    let mut hit_pads: Vec<PadRef> = Vec::new();
    let mut hit_seeds: Vec<BfsNode> = Vec::new();
    let mut copper_contacts: Vec<(Option<Uuid>, Option<i64>)> = Vec::new();

    // 1. All pads touching `at` on matching layer(s).
    for fp_idx in snapshot.footprint_candidates(bounds) {
        let pads = resolve_footprint_pads(view, &snapshot, &mut fp_cache, fp_idx);
        for (pad_idx, pad) in pads.iter().enumerate() {
            let hits = pad.lands.iter().any(|(l, c, b)| {
                query_layers.contains(l) && !(b[2] < bounds[0] || b[0] > bounds[2] || b[3] < bounds[1] || b[1] > bounds[3]) && c.touches(&contact)
            });
            if hits {
                hit_pads.push(pad.pad_ref);
                hit_seeds.push(BfsNode::Pad(fp_idx, pad_idx));
            }
        }
    }

    // 2. All tracks touching `at` on matching layer(s).
    let tracks = view.tracks();
    let mut cand_tracks = Vec::new();
    snapshot.track_candidates(bounds, &query_layers, &mut cand_tracks);
    for &ti in &cand_tracks {
        let t = &tracks[ti];
        if Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.0).touches(&contact) {
            hit_seeds.push(BfsNode::Track(ti));
            copper_contacts.push((Some(t.layer), Some(t.width_nm)));
        }
    }

    // 3. All arc tracks touching `at` on matching layer(s).
    let arcs = view.arc_tracks();
    let mut cand_arcs = Vec::new();
    snapshot.arc_candidates(bounds, &query_layers, &mut cand_arcs);
    for &ai in &cand_arcs {
        let a = &arcs[ai];
        if Contour::circular(a)?.touches(&contact) {
            hit_seeds.push(BfsNode::Arc(ai));
            copper_contacts.push((Some(a.layer), Some(a.width_nm)));
        }
    }

    // 4. All vias touching `at` on matching layer(s).
    let vias = view.vias();
    for vi in snapshot.via_candidates(bounds) {
        let v = &vias[vi];
        if let Some(l) = layer
            && let Some(span) = &v.span
            && !span.layers().contains(&l)
        {
            continue;
        }
        if Contour::capsule(v.at, v.at, v.diameter_nm as f64 / 2.0).touches(&contact) {
            hit_seeds.push(BfsNode::Via(vi));
            copper_contacts.push((layer, None));
        }
    }

    // 5. All ready zone fill islands touching `at` on matching layer(s).
    if let Some(fill) = ready_fill.as_deref() {
        let mut cand_zones = Vec::new();
        snapshot.zone_candidates(bounds, &query_layers, &mut cand_zones);
        for &(z_idx, i_idx) in &cand_zones {
            let zone = &fill.zones[z_idx];
            let island = &zone.islands[i_idx];
            let Some(ib) = island.region.bounds_nm() else { continue };
            let anchor = crate::schematic::Point { x_nm: ib[0].round() as i64, y_nm: ib[1].round() as i64 };
            let ic = Contour::from_regions(Arc::new(island.region.clone()), anchor);
            if ic.touches(&contact) {
                hit_seeds.push(BfsNode::ZoneIsland(z_idx, i_idx));
                copper_contacts.push((Some(zone.layer), None));
            }
        }
    }

    if hit_seeds.is_empty() {
        return Ok(BranchQueryResult {
            net: None,
            selected_source: SelectedSource::NetDefault,
            selected: None,
            candidates: Vec::new(),
            warnings: Vec::new(),
            fast_path: false,
        });
    }

    // Check for distinct nets even when the hits belong to separate components.
    let trace = collect_connected_component_from_nodes(view, &snapshot, ready_fill.as_deref(), &hit_seeds, &mut fp_cache)?;
    let net_id = match classify_component_net(&snapshot, &trace) {
        ComponentNet::Unassigned => {
            return Ok(BranchQueryResult {
                net: None,
                selected_source: SelectedSource::NetDefault,
                selected: None,
                candidates: Vec::new(),
                warnings: Vec::new(),
                fast_path: false,
            });
        }
        ComponentNet::Conflicting { reasons } => {
            return Ok(BranchQueryResult {
                net: None,
                selected_source: SelectedSource::NetDefault,
                selected: None,
                candidates: Vec::new(),
                warnings: vec![BranchWarning {
                    code: "conflicting_nets".into(),
                    branch_id: None,
                    branch_name: None,
                    layer,
                    message: "Contacts at point join multiple distinct nets; staying at Net Default.".into(),
                    reasons,
                }],
                fast_path: false,
            });
        }
        ComponentNet::Unresolved { reasons } => {
            return Ok(BranchQueryResult {
                net: None,
                selected_source: SelectedSource::NetDefault,
                selected: None,
                candidates: Vec::new(),
                warnings: vec![BranchWarning {
                    code: "unresolved_net".into(),
                    branch_id: None,
                    branch_name: None,
                    layer,
                    message: "Contacts at point have assigned net intent without a resolved persistent net; staying at Net Default.".into(),
                    reasons,
                }],
                fast_path: false,
            });
        }
        ComponentNet::Resolved(net_id) => net_id,
    };

    if trace.component_count > 1 {
        return Ok(BranchQueryResult {
            net: Some(net_id),
            selected_source: SelectedSource::NetDefault,
            selected: None,
            candidates: Vec::new(),
            fast_path: false,
            warnings: vec![BranchWarning {
                code: "ambiguous_contact".into(),
                branch_id: None,
                branch_name: None,
                layer,
                message: "Point touches separate copper components. Specify a layer or copper object.".into(),
                reasons: vec![json!({"components": trace.component_count})],
            }],
        });
    }

    // Unambiguous single net: if a pad is directly contacted at `at`, evaluate pad candidates
    // across all hit pads on that net; otherwise evaluate copper contact candidates.
    if !hit_pads.is_empty() {
        hit_pads.sort_unstable();
        hit_pads.dedup();
        if hit_pads.len() == 1 {
            return branches_for_pad(view, hit_pads[0], layer);
        }
        let project = view.project();
        let mut candidates = Vec::new();
        let mut warnings = Vec::new();
        if let Some(indices) = snapshot.branches_by_net.get(&net_id) {
            for &b_idx in indices {
                let branch = &project.board.net_branches[b_idx];
                if !hit_pads.iter().any(|p| branch.pads.binary_search(p).is_ok()) {
                    continue;
                }
                let reasons = indexed_review(view, branch, &snapshot);
                if !reasons.is_empty() {
                    warnings.push(BranchWarning {
                        code: "needs_review".into(),
                        branch_id: Some(branch.id),
                        branch_name: Some(branch.name.clone()),
                        layer: None,
                        message: format!("Excluded net branch '{}' from automatic selection because it needs review.", branch.name),
                        reasons,
                    });
                    continue;
                }
                let resolution = resolve_branch_inner(view, branch, Vec::new(), layer, Mode::Live, branch.net_splits_seen);
                let (eff_pref, eff_min) = candidate_sort_widths(&resolution, layer);
                candidates.push(BranchCandidate {
                    branch_id: branch.id,
                    revision: branch.revision,
                    name: branch.name.clone(),
                    net: branch.net,
                    status: CandidateStatus::PadCandidate,
                    effective_preferred_width_nm: eff_pref,
                    effective_min_width_nm: eff_min,
                    resolution,
                });
            }
        }
        candidates.sort_by(compare_candidates);
        let (selected_source, selected) = select_first_feasible(&candidates);
        if let Some(sel) = &selected {
            warnings.extend(sel.warnings.iter().cloned());
        }
        return Ok(BranchQueryResult { net: Some(net_id), selected_source, selected, candidates, warnings, fast_path: false });
    }

    let eff_layer = layer.or_else(|| {
        let unique: BTreeSet<Uuid> = copper_contacts.iter().filter_map(|(l, _)| *l).collect();
        if unique.len() == 1 { unique.into_iter().next() } else { None }
    });
    Ok(select_branches_for_component(view, &snapshot, net_id, &trace.pads, &copper_contacts, eff_layer))
}

/// Resolve a `BranchQueryResult` for an explicit `branch_id` query (e.g. `pcb.route_rules` with `branch`).
pub(crate) fn query_for_branch(view: BoardView<'_>, branch_id: Uuid, layer: Option<Uuid>) -> Result<BranchQueryResult, CommandError> {
    let resolution = resolve_branch(view, branch_id, layer)?;
    let warnings = resolution.warnings.clone();
    if resolution.health == BranchHealth::NeedsReview {
        return Ok(BranchQueryResult {
            net: Some(resolution.net),
            selected_source: SelectedSource::NetDefault,
            selected: Some(resolution),
            candidates: Vec::new(),
            warnings,
            fast_path: false,
        });
    }
    let (eff_pref, eff_min) = candidate_sort_widths(&resolution, layer);
    let candidate = BranchCandidate {
        branch_id: resolution.branch_id,
        revision: resolution.revision,
        name: resolution.name.clone(),
        net: resolution.net,
        status: CandidateStatus::PadCandidate,
        effective_preferred_width_nm: eff_pref,
        effective_min_width_nm: eff_min,
        resolution: resolution.clone(),
    };
    let selected_source = if resolution.feasible {
        SelectedSource::Branch { branch_id: resolution.branch_id, revision: resolution.revision, name: resolution.name.clone() }
    } else {
        SelectedSource::NetDefault
    };
    Ok(BranchQueryResult {
        net: Some(resolution.net),
        selected_source,
        selected: Some(resolution),
        candidates: vec![candidate],
        warnings,
        fast_path: false,
    })
}
