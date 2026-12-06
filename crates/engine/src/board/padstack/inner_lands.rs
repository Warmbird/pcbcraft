//! Dynamic per-inner-layer copper land resolution for vias and plated through-hole pads.
//!
//! Resolved purely from an immutable [`BoardView`] snapshot — never cached across edits,
//! undo/redo, or zone fill changes. Connected inner layers always retain their normal copper
//! land; unconnected inner layers resolve according to `unconnected_inner` (`same`, `none`, or
//! a custom shape). Outer copper layers are unaffected by `unconnected_inner`.

use super::{UnconnectedInner, ViaUnconnectedInner};
use crate::board::{
    arc::geometry::ArcGeometry,
    fill,
    geometry::Contour as PadContour,
    track::{CopperItems, IslandBuilder, Land, Via, lands_from_footprints},
    view::{BoardView, CopperLayers, PadLand},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Per-via conductive layer groups `(diameter_nm, layers)` matching `Via::conductive_layer_groups`.
pub(crate) type ViaConductiveGroups = Vec<(i64, Vec<Uuid>)>;

type ZoneLayerMap<'a> = BTreeMap<Uuid, Vec<(Uuid, &'a fill::Island, [f64; 4])>>;
type PadLayerMap = BTreeMap<Uuid, Vec<(usize, (String, String), PadContour, [f64; 4])>>;
type ViaLayerMap = BTreeMap<Uuid, Vec<(usize, Uuid, PadContour, [f64; 4])>>;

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
            "land": match &self.land {
                Some(land) => json!(land),
                None => json!("none"),
            },
        })
    }
}

/// Per-board snapshot resolution of inner-layer connectivity and dynamic copper lands.
///
/// Computed on demand from an immutable `BoardView` and discarded with the call.
pub(crate) struct InnerLandResolution {
    vias: BTreeMap<Uuid, Vec<ResolvedViaLayer>>,
    pads: BTreeMap<(String, String), Vec<ResolvedPadLayer>>,
}

impl InnerLandResolution {
    /// Compute dynamic inner-layer lands for one board snapshot. Returns empty maps in O(1) when
    /// no via or placed pad carries a dynamic `unconnected_inner` policy (`none` or custom shape).
    pub(crate) fn for_board(view: BoardView<'_>) -> Self {
        if !view.has_dynamic_unconnected_inner() {
            return Self { vias: BTreeMap::new(), pads: BTreeMap::new() };
        }
        Self::compute(view)
    }

    /// Compute full per-layer connectivity and resolved lands for board inspection (vias and pads),
    /// including boards whose pads/vias do not carry `unconnected_inner`.
    pub(crate) fn for_inspection(view: BoardView<'_>) -> Self {
        let order = view.copper_order();
        if order.is_empty() || (view.vias().is_empty() && view.project().board.footprints().is_empty()) {
            return Self { vias: BTreeMap::new(), pads: BTreeMap::new() };
        }
        Self::compute(view)
    }

    /// Resolved layers for `via`, falling back to static copper lands when not in the map.
    pub(crate) fn via_layers(&self, via: &Via, order: &[Uuid]) -> Vec<ResolvedViaLayer> {
        if let Some(resolved) = self.vias.get(&via.id) {
            return resolved.clone();
        }
        order
            .iter()
            .copied()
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

    /// Single-pass per-layer connectivity & inner-land resolution over `view`.
    fn compute(view: BoardView<'_>) -> Self {
        let project = view.project();
        let order = view.copper_order();
        if order.is_empty() {
            return Self { vias: BTreeMap::new(), pads: BTreeMap::new() };
        }
        let inner_set: BTreeSet<Uuid> = if order.len() > 2 { order[1..order.len() - 1].iter().copied().collect() } else { BTreeSet::new() };
        let tracks = view.tracks();
        let vias = view.vias();
        let all_arcs = view.arc_tracks();

        // Keep only geometrically valid arcs so malformed arcs never panic inspection.
        let mut valid_arcs = Vec::with_capacity(all_arcs.len());
        let mut arc_geoms = Vec::with_capacity(all_arcs.len());
        for arc in all_arcs {
            if let Ok(geom) = ArcGeometry::from_track(arc) {
                valid_arcs.push(arc.clone());
                arc_geoms.push(geom);
            }
        }

        // Capture raw (static, non-recursive) footprints once, plus each pad's authored
        // `unconnected_inner` policy and placed fallback land (if `Shape`).
        let raw_footprints: Vec<_> = view.raw_footprints().collect();
        let mut pad_policies: BTreeMap<(String, String), UnconnectedInnerPolicy> = BTreeMap::new();
        for footprint in project.board.footprints() {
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
                pad_policies.insert((fp_id.clone(), pad_num.as_str().to_owned()), resolved_policy);
            }
        }

        // Build baseline footprints where unconnected-inner pads take their unconnected fallback
        // (barrel for `None`, fallback land for `Shape`) on inner layers so opposite-net tracks
        // passing near a removed inner land do not cause a false baseline short.
        let baseline_footprints: Vec<_> = raw_footprints
            .iter()
            .map(|fp| {
                if inner_set.is_empty() || pad_policies.is_empty() {
                    return fp.clone();
                }
                let mut cloned = fp.clone();
                for pad in &mut cloned.pads {
                    let Some(policy) = pad_policies.get(&(cloned.id.clone(), pad.number.clone())) else { continue };
                    if matches!(policy, UnconnectedInnerPolicy::Same) {
                        continue;
                    }
                    let Some(CopperLayers::Resolved { layers, .. }) = &pad.copper_layers else { continue };
                    let inner_pad_layers: Vec<Uuid> = layers.iter().copied().filter(|l| inner_set.contains(l)).collect();
                    if inner_pad_layers.is_empty() {
                        continue;
                    }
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
                cloned
            })
            .collect();

        let baseline_lands: Vec<Land> = lands_from_footprints(baseline_footprints.into_iter());

        // Baseline via conductive groups: use unconnected fallback on inner layers for dynamic vias.
        let baseline_via_groups: Vec<ViaConductiveGroups> = vias
            .iter()
            .map(|via| {
                let mut groups: BTreeMap<i64, Vec<Uuid>> = BTreeMap::new();
                let policy = via.pad_stack.as_deref().and_then(|s| s.unconnected_inner);
                for &layer in &order {
                    let static_diam = via.copper_diameter_on(&order, layer);
                    let diam = match (inner_set.contains(&layer), static_diam) {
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

        let baseline_items =
            CopperItems { lands: &baseline_lands, tracks, vias, arcs: &valid_arcs, copper_order: &order, via_groups: Some(&baseline_via_groups) };
        let mut builder = IslandBuilder::with_arc_geometries(baseline_items, &arc_geoms);
        while !builder.step(usize::MAX) {}
        let (_copper, members) = builder.finish_with_arcs(baseline_items);

        let land_count = baseline_lands.len();
        let track_start = land_count;
        let via_start = track_start + tracks.len();
        let arc_start = via_start + vias.len();
        let total_nodes = arc_start + valid_arcs.len();

        let intent = project.board_intent_memberships();
        let intrinsic = crate::board::via_nets::node_membership_with_arcs(project, baseline_items, &intent);
        let persistent_map = fill::persistent_memberships(view).unwrap_or_default();

        // Map every node to its baseline island, resolved single net index, conflict state,
        // and persistent net UUID (for zone matching).
        let mut node_island = vec![0usize; total_nodes];
        let mut island_net = vec![None::<usize>; members.len()];
        let mut island_conflict = vec![false; members.len()];
        let mut island_persistent = vec![None::<Uuid>; members.len()];
        for (island_idx, nodes) in members.iter().enumerate() {
            let unresolved = nodes
                .iter()
                .filter_map(|n| n.checked_sub(via_start).and_then(|i| vias.get(i)))
                .any(|v| v.net_assignment.is_some_and(|a| project.via_net_state(a) != "active"));
            let ids: BTreeSet<usize> = nodes.iter().filter_map(|&n| intrinsic.get(n).copied().flatten()).collect();
            let conflict = ids.len() > 1;
            island_conflict[island_idx] = conflict;
            let single = if !unresolved && ids.len() == 1 { ids.first().copied() } else { None };
            island_net[island_idx] = single;
            island_persistent[island_idx] = single.and_then(|m| persistent_map.get(&m).copied().flatten());
            for &n in nodes {
                if n < total_nodes {
                    node_island[n] = island_idx;
                }
            }
        }

        // Map each pad key to its first baseline land node index (every group of a pad is joined
        // in the same baseline island by `join_plated_lands`).
        let mut pad_node_by_key: BTreeMap<(String, String), usize> = BTreeMap::new();
        for (idx, land) in baseline_lands.iter().enumerate() {
            pad_node_by_key.entry(land.key.clone()).or_insert(idx);
        }

        let same_net_compatible = |a: usize, b: usize| -> bool {
            let ia = node_island[a];
            let ib = node_island[b];
            match (island_net[ia], island_net[ib]) {
                (Some(na), Some(nb)) => na == nb,
                _ => ia == ib && !island_conflict[ia],
            }
        };

        // Group copper features by layer with precomputed bounding boxes for fast pruning.
        let mut tracks_by_layer: BTreeMap<Uuid, Vec<(usize, PadContour, [f64; 4])>> = BTreeMap::new();
        for (idx, track) in tracks.iter().enumerate() {
            let contour = PadContour::capsule(track.start, track.end, track.width_nm as f64 / 2.0);
            let bounds = contour.bounds();
            tracks_by_layer.entry(track.layer).or_default().push((track_start + idx, contour, bounds));
        }

        let mut arcs_by_layer: BTreeMap<Uuid, Vec<(usize, ArcGeometry, [f64; 4])>> = BTreeMap::new();
        for (idx, (arc, geom)) in valid_arcs.iter().zip(&arc_geoms).enumerate() {
            arcs_by_layer.entry(arc.layer).or_default().push((arc_start + idx, *geom, geom.bounds()));
        }

        let filled = view.filled_zones().and_then(Result::ok);
        let mut zones_by_layer: ZoneLayerMap<'_> = BTreeMap::new();
        if let Some(fill) = &filled {
            for zone in &fill.zones {
                for island in &zone.islands {
                    if let Some(bounds) = island.region.bounds_nm() {
                        zones_by_layer.entry(zone.layer).or_default().push((zone.net, island, bounds));
                    }
                }
            }
        }

        let mut pads_by_layer: PadLayerMap = BTreeMap::new();
        for (idx, land) in baseline_lands.iter().enumerate() {
            let contour = land.contour();
            let bounds = contour.bounds();
            for &layer in &land.layers {
                pads_by_layer.entry(layer).or_default().push((idx, land.key.clone(), contour.clone(), bounds));
            }
        }

        let mut vias_by_layer: ViaLayerMap = BTreeMap::new();
        for (idx, (via, groups)) in vias.iter().zip(&baseline_via_groups).enumerate() {
            let node = via_start + idx;
            for (diam, layers) in groups {
                let contour = PadContour::capsule(via.at, via.at, *diam as f64 / 2.0);
                let bounds = contour.bounds();
                for &layer in layers {
                    vias_by_layer.entry(layer).or_default().push((node, via.id, contour.clone(), bounds));
                }
            }
        }

        let feature_touches_layer = |self_node: usize,
                                     self_persistent: Option<Uuid>,
                                     self_pad_key: Option<&(String, String)>,
                                     self_via_id: Option<Uuid>,
                                     layer: Uuid,
                                     contour: &PadContour,
                                     bounds: [f64; 4]|
         -> bool {
            if let Some(layer_tracks) = tracks_by_layer.get(&layer)
                && layer_tracks.iter().any(|(node, track_contour, track_bounds)| {
                    bounds_overlap(bounds, *track_bounds) && same_net_compatible(self_node, *node) && contour.touches(track_contour)
                })
            {
                return true;
            }
            if let Some(layer_arcs) = arcs_by_layer.get(&layer)
                && layer_arcs.iter().any(|(node, arc_geom, arc_bounds)| {
                    bounds_overlap(bounds, *arc_bounds)
                        && same_net_compatible(self_node, *node)
                        && if contour.resolved_regions().is_some() {
                            PadContour::from_arc(*arc_geom).touches(contour)
                        } else {
                            arc_geom.touches_contour(contour)
                        }
                })
            {
                return true;
            }
            if let Some(persistent) = self_persistent
                && let Some(layer_zones) = zones_by_layer.get(&layer)
                && layer_zones.iter().any(|(zone_net, island, zone_bounds)| {
                    *zone_net == persistent
                        && bounds_overlap(bounds, *zone_bounds)
                        && fill::intersects_copper(&island.region, contour, 0).unwrap_or(false)
                })
            {
                return true;
            }
            if let Some(layer_pads) = pads_by_layer.get(&layer)
                && layer_pads.iter().any(|(node, pad_key, pad_contour, pad_bounds)| {
                    self_pad_key.is_none_or(|own| own != pad_key)
                        && bounds_overlap(bounds, *pad_bounds)
                        && same_net_compatible(self_node, *node)
                        && contour.touches(pad_contour)
                })
            {
                return true;
            }
            // For a pad, a same-net via touching it on this layer also connects the pad on this layer.
            if self_via_id.is_none()
                && let Some(layer_vias) = vias_by_layer.get(&layer)
                && layer_vias.iter().any(|(node, _via_id, via_contour, via_bounds)| {
                    bounds_overlap(bounds, *via_bounds) && same_net_compatible(self_node, *node) && contour.touches(via_contour)
                })
            {
                return true;
            }
            false
        };

        // Resolve every via across all copper layers in front-to-back order.
        let mut resolved_vias = BTreeMap::new();
        for (idx, via) in vias.iter().enumerate() {
            let node = via_start + idx;
            let island = node_island[node];
            let explicit_persistent = via.net_assignment.filter(|a| project.via_net_state(*a) == "active").map(|a| a.net);
            let persistent = island_persistent[island].or(explicit_persistent);
            let policy = via.pad_stack.as_deref().and_then(|s| s.unconnected_inner);
            let layers = order
                .iter()
                .copied()
                .map(|layer| {
                    let static_diam = via.copper_diameter_on(&order, layer);
                    let test_diam = static_diam.unwrap_or(via.drill_nm);
                    let test_contour = PadContour::capsule(via.at, via.at, test_diam as f64 / 2.0);
                    let test_bounds = test_contour.bounds();
                    let connected = feature_touches_layer(node, persistent, None, Some(via.id), layer, &test_contour, test_bounds);
                    let land_diameter_nm = if !inner_set.contains(&layer) || connected || static_diam.is_none() {
                        static_diam
                    } else {
                        match policy {
                            None | Some(ViaUnconnectedInner::Same) => static_diam,
                            Some(ViaUnconnectedInner::None) => None,
                            Some(ViaUnconnectedInner::Circle { diameter_nm }) => Some(diameter_nm),
                        }
                    };
                    ResolvedViaLayer { layer, connected, land_diameter_nm }
                })
                .collect();
            resolved_vias.insert(via.id, layers);
        }

        // Resolve every placed physical pad across its copper layers.
        let mut resolved_pads = BTreeMap::new();
        for fp in &raw_footprints {
            for pad in &fp.pads {
                let Some(CopperLayers::Resolved { layers, .. }) = &pad.copper_layers else { continue };
                let key = (fp.id.clone(), pad.number.clone());
                let pad_node = pad_node_by_key.get(&key).copied();
                let persistent = pad_node
                    .and_then(|n| island_persistent[node_island[n]])
                    .or_else(|| pad.net_membership.and_then(|m| persistent_map.get(&m).copied().flatten()));
                let policy = pad_policies.get(&key);
                let resolved = layers
                    .iter()
                    .copied()
                    .map(|layer| {
                        let static_land = pad.copper_land_on(layer);
                        let test_contour = static_land
                            .as_ref()
                            .map(PadLand::contour)
                            .or_else(|| pad.drill_nm.map(|d| PadContour::capsule(pad.center, pad.center, d as f64 / 2.0)));
                        let connected = match (pad_node, test_contour.as_ref()) {
                            (Some(node), Some(contour)) => {
                                feature_touches_layer(node, persistent, Some(&key), None, layer, contour, contour.bounds())
                            }
                            _ => false,
                        };
                        let land = if !inner_set.contains(&layer) || connected || static_land.is_none() {
                            static_land
                        } else {
                            match policy {
                                None | Some(UnconnectedInnerPolicy::Same) => static_land,
                                Some(UnconnectedInnerPolicy::None) => None,
                                Some(UnconnectedInnerPolicy::Shape(fallback)) => Some(fallback.clone()),
                            }
                        };
                        ResolvedPadLayer { layer, connected, land }
                    })
                    .collect();
                resolved_pads.insert(key, resolved);
            }
        }

        Self { vias: resolved_vias, pads: resolved_pads }
    }
}

enum UnconnectedInnerPolicy {
    Same,
    None,
    Shape(PadLand),
}

fn bounds_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

impl<'a> BoardView<'a> {
    /// Whether any via on this board carries a dynamic `unconnected_inner` policy (`none` or `circle`).
    pub(crate) fn has_dynamic_via_unconnected_inner(self) -> bool {
        self.vias().iter().any(Via::has_dynamic_unconnected_inner)
    }

    /// Whether any placed pad on this board carries a dynamic `unconnected_inner` policy (`none` or `shape`).
    pub(crate) fn has_dynamic_pad_unconnected_inner(self) -> bool {
        let board = &self.project().board;
        let defs_with_dynamic: bool =
            board.definitions.values().any(|def| def.pads.iter().any(crate::board::definition::RectPad::has_dynamic_unconnected_inner));
        if defs_with_dynamic
            && board.footprints().iter().any(|fp| {
                board.definition_for(fp).is_some_and(|def| def.pads.iter().any(crate::board::definition::RectPad::has_dynamic_unconnected_inner))
            })
        {
            return true;
        }
        board.footprints().iter().any(|fp| fp.pad_overrides.values().any(crate::board::definition::RectPad::has_dynamic_unconnected_inner))
    }

    /// Whether any via or placed pad on this board carries a dynamic `unconnected_inner` policy.
    pub(crate) fn has_dynamic_unconnected_inner(self) -> bool {
        self.has_dynamic_via_unconnected_inner() || self.has_dynamic_pad_unconnected_inner()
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
