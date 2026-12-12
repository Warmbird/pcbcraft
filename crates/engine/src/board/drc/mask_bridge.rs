//! Check whether one solder-mask opening, or merged openings on the same face, exposes copper of
//! two or more different nets.

use super::{BoardView, Contour, Findings, Kind, Point, ShortNet, Violation, midpoint, silkscreen};
use crate::board::{
    arc::geometry::CONTACT_TOLERANCE_NM,
    clearance::{BoardGeometry, ObjectKind, index::Tree},
    fabrication::{OUTLINE_NM, aperture_copper_faces},
    fill::Fill,
    setup::{Layer, LayerPurpose, Side},
    update::TerminalKey,
    view::FootprintView,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Candidate indices scanned per work unit when opening a spatial-tree query.
const CANDIDATES_PER_UNIT: usize = 64;

/// One plotted solder-mask opening contour on a single board face.
struct Opening {
    item: Arc<str>,
    contour: Contour,
    /// Center of the opening's bounding box, used for canonical marker placement.
    center: Point,
}

impl Opening {
    fn new(item: Arc<str>, contour: Contour) -> Self {
        let [x0, y0, x1, y1] = contour.bounds();
        let center = Point { x_nm: ((x0 + x1) * 0.5).round() as i64, y_nm: ((y0 + y1) * 0.5).round() as i64 };
        Self { item, contour, center }
    }
}

/// Front and back faces have independent solder-mask openings and outer copper layers.
fn face(side: Side) -> usize {
    usize::from(side == Side::Back)
}

/// Collect plotted solder-mask openings on both faces during footprint projection.
pub(super) struct Capture {
    layers: Vec<Layer>,
    copper: [Option<Uuid>; 2],
    openings: [Vec<Opening>; 2],
    errors: Vec<Violation>,
}

impl Capture {
    /// Capture outer copper layers matching fabrication export. Boards without initialized setup
    /// have no outer copper layers to expose.
    pub(super) fn new(view: BoardView<'_>) -> Self {
        let layers = view.layers();
        let copper = view.setup().map_or([None; 2], aperture_copper_faces);
        Self { layers, copper, openings: [Vec::new(), Vec::new()], errors: Vec::new() }
    }

    /// Append one placed footprint's pad apertures, explicit mask artwork, and mechanical slot
    /// mask openings.
    pub(super) fn footprint(&mut self, view: BoardView<'_>, footprint: &FootprintView<'_>) {
        if self.copper[0].is_none() && self.copper[1].is_none() {
            return;
        }
        for pad in footprint.pads.iter().filter(|pad| pad.copper.is_some()) {
            if let Some(error) = pad.aperture_error() {
                self.errors.push(unavailable(error, pad.center, vec![format!("{}:{}", footprint.id, pad.number)]));
                continue;
            }
            for side in [Side::Front, Side::Back] {
                let index = face(side);
                if self.copper[index].is_none() {
                    continue;
                }
                if let Some(land) = pad.solder_mask_opening(side, self.copper[index]) {
                    self.openings[index].push(Opening::new(Arc::from(format!("{}:{}", footprint.id, pad.number)), land.contour()));
                }
            }
        }
        for graphic in &footprint.user_graphics {
            let Some(side) =
                self.layers.iter().find(|layer| layer.id == graphic.layer && layer.purpose == LayerPurpose::Mask).and_then(|layer| layer.side)
            else {
                continue;
            };
            let index = face(side);
            if self.copper[index].is_none() {
                continue;
            }
            let mut shapes = Vec::new();
            silkscreen::artwork(&mut shapes, &graphic.points, graphic.closed, !graphic.triangles.is_empty(), Some(graphic.stroke_nm));
            Self::push_openings(&mut self.openings[index], &footprint.id, shapes);
        }
        let board = &view.project().board;
        let raw = view.placement(&footprint.id);
        if let Some((raw, definition)) = raw.and_then(|raw| Some((raw, board.definition_for(raw)?))) {
            for (slot_index, slot) in definition.mechanical_slots.iter().enumerate() {
                let Some(placed) = slot.resolve(raw.point(slot.center), raw.rotation, raw.bottom) else { continue };
                let [a, b] = placed.cap_centres();
                for (side, enabled) in [(usize::from(raw.bottom), slot.mounting_mask), (usize::from(!raw.bottom), slot.opposite_mask)] {
                    if enabled && self.copper[side].is_some() {
                        self.openings[side].push(Opening::new(
                            Arc::from(format!("{}:slot:{}", footprint.id, slot_index + 1)),
                            Contour::capsule(a, b, placed.width_nm() as f64 / 2.),
                        ));
                    }
                }
            }
        }
    }

    fn push_openings(to: &mut Vec<Opening>, item: &str, contours: Vec<Contour>) {
        let item = Arc::from(item);
        to.extend(contours.into_iter().map(|contour| Opening::new(Arc::clone(&item), contour)));
    }

    /// Add open vias and standalone mask drawings, then index each active face's openings,
    /// outer-layer copper and filled zone islands.
    pub(super) fn finish(mut self, view: BoardView<'_>, geometry: &BoardGeometry, fill: Option<&Fill>, found: &mut Findings) -> Check {
        for error in self.errors {
            found.push(error);
        }
        if self.copper[0].is_none() && self.copper[1].is_none() {
            return Check::empty();
        }
        for via in view.vias() {
            let Some(protection) = view.via_protection(via) else { continue };
            for side in [Side::Front, Side::Back] {
                let index = face(side);
                if self.copper[index].is_some() && protection.opens_mask(side == Side::Back) {
                    self.openings[index]
                        .push(Opening::new(Arc::from(via.id.to_string()), Contour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.)));
                }
            }
        }
        for drawing in view.drawings() {
            let Some(layer) = self.layers.iter().find(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Mask) else {
                continue;
            };
            let Some(side) = layer.side.map(face) else { continue };
            if self.copper[side].is_none() {
                continue;
            }
            let mut shapes = Vec::new();
            if drawing.text.is_some() {
                for path in drawing.text_paths() {
                    silkscreen::artwork(&mut shapes, &path, false, false, drawing.stroke_nm);
                }
            } else {
                let stroke = if drawing.filled { drawing.stroke_nm } else { drawing.stroke_nm.or(Some(OUTLINE_NM)) };
                silkscreen::artwork_with_arcs(&mut shapes, &drawing.points, drawing.closed, drawing.filled, stroke, &drawing.arcs);
            }
            if !shapes.is_empty() {
                Self::push_openings(&mut self.openings[side], &drawing.id.to_string(), shapes);
            }
        }
        let has_outer_zones = fill.is_some_and(|fill| fill.zones.iter().any(|zone| self.copper.contains(&Some(zone.layer))));
        let intent = has_outer_zones.then(|| view.project().accepted_net_memberships());
        let [front_openings, back_openings] = self.openings;
        let faces = [
            FaceCheck::new(0, self.copper[0], front_openings, geometry, fill, intent.as_ref()),
            FaceCheck::new(1, self.copper[1], back_openings, geometry, fill, intent.as_ref()),
        ];
        let total = faces.iter().map(FaceCheck::total_work).sum();
        Check { faces, active: 0, total, done: 0, intent }
    }
}

/// One outer-layer single-net copper item from [`BoardGeometry`].
struct CopperEntry {
    geom_index: usize,
    net: usize,
    /// Valid placed net-tie group owning this pad, when applicable.
    tie_group: Option<usize>,
}

/// One outer-layer filled zone island belonging to a resolved net.
struct ZoneEntry {
    zone_index: usize,
    island_index: usize,
    net: usize,
    item: Arc<str>,
}

/// Disjoint-set union over openings on one face.
struct Dsu {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl Dsu {
    fn new(len: usize) -> Self {
        Self { parent: (0..len).collect(), rank: vec![0; len] }
    }

    fn find(&mut self, mut node: usize) -> usize {
        while self.parent[node] != node {
            self.parent[node] = self.parent[self.parent[node]];
            node = self.parent[node];
        }
        node
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        match self.rank[ra].cmp(&self.rank[rb]) {
            std::cmp::Ordering::Less => self.parent[ra] = rb,
            std::cmp::Ordering::Greater => self.parent[rb] = ra,
            std::cmp::Ordering::Equal => {
                self.parent[rb] = ra;
                self.rank[ra] = self.rank[ra].saturating_add(1);
            }
        }
    }
}

/// One spatial candidate list being walked across bounded steps.
struct CandidateCursor {
    candidates: Vec<usize>,
    offset: usize,
}

/// Net exposure recorded for one merged opening component.
#[derive(Default)]
struct NetExposure {
    /// Canonical representative opening `(item, x, y)` exposing this net, for deterministic markers.
    anchor: Option<(Arc<str>, i64, i64)>,
    /// Exposed pad item names belonging to this net, resolved to terminals only when reporting.
    pads: BTreeSet<String>,
    /// Valid placed net-tie groups with an exposed pad of this net in this component.
    tie_groups: BTreeSet<usize>,
}

impl NetExposure {
    fn record(&mut self, opening: &Opening, pad_name: Option<&str>, tie_group: Option<usize>) {
        let key = (Arc::clone(&opening.item), opening.center.x_nm, opening.center.y_nm);
        if self.anchor.as_ref().is_none_or(|current| key < *current) {
            self.anchor = Some(key);
        }
        if let Some(name) = pad_name {
            self.pads.insert(name.to_owned());
        }
        if let Some(group) = tie_group {
            self.tie_groups.insert(group);
        }
    }
}

/// Accumulated exposure across one merged solder-mask opening component.
#[derive(Default)]
struct Component {
    nets: BTreeMap<usize, NetExposure>,
    items: BTreeSet<Arc<str>>,
}

impl Component {
    /// Two or more nets are exempt only when one valid placed net-tie group owns an exposed pad
    /// for every exposed net in this opening.
    fn is_authorized_net_tie(&self) -> bool {
        let mut iter = self.nets.values();
        let Some(first) = iter.next() else { return false };
        first.tie_groups.iter().any(|group| iter.clone().all(|exposure| exposure.tie_groups.contains(group)))
    }
}

enum Stage {
    MergeOpenings { index: usize, cursor: Option<CandidateCursor> },
    ExposeCopper { index: usize, cursor: Option<CandidateCursor> },
    ExposeZones { index: usize, cursor: Option<CandidateCursor> },
    AttachOpenings { index: usize, roots: Vec<usize> },
    Emit { roots: Vec<usize>, offset: usize },
    Done,
}

struct FaceCheck {
    side: usize,
    openings: Vec<Opening>,
    opening_tree: Tree,
    copper: Vec<CopperEntry>,
    copper_tree: Tree,
    zones: Vec<ZoneEntry>,
    zone_tree: Tree,
    dsu: Dsu,
    components: BTreeMap<usize, Component>,
    reported_unmeasurable: BTreeSet<usize>,
    stage: Stage,
}

impl FaceCheck {
    fn empty(side: usize) -> Self {
        Self {
            side,
            openings: Vec::new(),
            opening_tree: Tree::new(Vec::new()),
            copper: Vec::new(),
            copper_tree: Tree::new(Vec::new()),
            zones: Vec::new(),
            zone_tree: Tree::new(Vec::new()),
            dsu: Dsu::new(0),
            components: BTreeMap::new(),
            reported_unmeasurable: BTreeSet::new(),
            stage: Stage::Done,
        }
    }

    fn new(
        side: usize,
        copper_layer: Option<Uuid>,
        openings: Vec<Opening>,
        geometry: &BoardGeometry,
        fill: Option<&Fill>,
        intent: Option<&crate::board::via_nets::Memberships>,
    ) -> Self {
        let Some(layer) = copper_layer else { return Self::empty(side) };
        if openings.is_empty() {
            return Self::empty(side);
        }
        let mut distinct_nets = BTreeSet::new();
        let mut copper = Vec::new();
        let mut copper_bounds = Vec::new();
        for (geom_index, item) in geometry.items.iter().enumerate() {
            if item.mechanical || !matches!(item.kind, ObjectKind::Pad | ObjectKind::Track | ObjectKind::Via) || !item.layers.contains(&layer) {
                continue;
            }
            // Only single-net copper identifies which net an opening exposes; already-shorted
            // multi-net tracks do not falsely implicate unrelated pad openings.
            let [net] = item.intended_nets.as_slice() else { continue };
            distinct_nets.insert(*net);
            let tie_group = if item.kind == ObjectKind::Pad {
                geometry.net_tie_group(&item.name).and_then(|(group, tie_net)| (tie_net == *net).then_some(group))
            } else {
                None
            };
            copper.push(CopperEntry { geom_index, net: *net, tie_group });
            copper_bounds.push(item.contour.bounds());
        }
        let mut zones = Vec::new();
        let mut zone_bounds = Vec::new();
        if let (Some(fill), Some(intent)) = (fill, intent) {
            for (zone_index, zone) in fill.zones.iter().enumerate() {
                if zone.layer != layer {
                    continue;
                }
                let Some(&net) = intent.ids.get(&zone.net) else { continue };
                let item = Arc::<str>::from(zone.id.to_string());
                for (island_index, island) in zone.islands.iter().enumerate() {
                    let Some(bounds) = island.region.bounds_nm() else { continue };
                    distinct_nets.insert(net);
                    zones.push(ZoneEntry { zone_index, island_index, net, item: Arc::clone(&item) });
                    zone_bounds.push(bounds);
                }
            }
        }
        if distinct_nets.len() < 2 {
            return Self::empty(side);
        }
        let opening_bounds = openings.iter().map(|opening| opening.contour.bounds()).collect();
        let dsu = Dsu::new(openings.len());
        Self {
            side,
            openings,
            opening_tree: Tree::new(opening_bounds),
            copper,
            copper_tree: Tree::new(copper_bounds),
            zones,
            zone_tree: Tree::new(zone_bounds),
            dsu,
            components: BTreeMap::new(),
            reported_unmeasurable: BTreeSet::new(),
            stage: Stage::MergeOpenings { index: 0, cursor: None },
        }
    }

    fn total_work(&self) -> usize {
        if matches!(self.stage, Stage::Done) {
            return 0;
        }
        let passes = if self.zones.is_empty() { 3 } else { 4 };
        self.openings.len().saturating_mul(passes)
    }

    fn record_unmeasurable(reported: &mut BTreeSet<usize>, openings: &[Opening], opening_index: usize, found: &mut Findings) {
        if reported.insert(opening_index) {
            let opening = &openings[opening_index];
            found.push(unavailable("could not measure a solder-mask opening", opening.center, vec![opening.item.to_string()]));
        }
    }
}

/// Resumable solder-mask bridge check shared by synchronous DRC and [`super::CheckJob`].
pub(super) struct Check {
    faces: [FaceCheck; 2],
    active: usize,
    total: usize,
    done: usize,
    intent: Option<crate::board::via_nets::Memberships>,
}

impl Check {
    fn empty() -> Self {
        Self { faces: [FaceCheck::empty(0), FaceCheck::empty(1)], active: 2, total: 0, done: 0, intent: None }
    }

    /// Progress denominator for [`super::CheckJob::progress`].
    pub(super) fn len(&self) -> usize {
        self.total
    }

    /// Progress numerator for [`super::CheckJob::progress`].
    pub(super) fn done(&self) -> usize {
        self.done.min(self.total)
    }

    /// Spend up to `budget` work units, returning `true` when both faces are complete.
    /// A zero budget does no work.
    pub(super) fn step(&mut self, view: BoardView<'_>, geometry: &BoardGeometry, fill: Option<&Fill>, budget: usize, found: &mut Findings) -> bool {
        if budget == 0 {
            return false;
        }
        let mut remaining = budget;
        while self.active < self.faces.len() && remaining > 0 {
            let face = &mut self.faces[self.active];
            match &mut face.stage {
                Stage::MergeOpenings { index, cursor } => {
                    if *index >= face.openings.len() {
                        face.stage = Stage::ExposeCopper { index: 0, cursor: None };
                        continue;
                    }
                    let current = *index;
                    let active_cursor = match cursor.as_mut() {
                        Some(active) => active,
                        None => {
                            let candidates = face.opening_tree.candidates(face.openings[current].contour.bounds(), CONTACT_TOLERANCE_NM);
                            let cost = candidates.len().div_ceil(CANDIDATES_PER_UNIT).max(1);
                            remaining = remaining.saturating_sub(cost);
                            cursor.insert(CandidateCursor { candidates, offset: 0 })
                        }
                    };
                    let take = remaining.min(active_cursor.candidates.len() - active_cursor.offset);
                    let slice = active_cursor.offset..active_cursor.offset + take;
                    active_cursor.offset += take;
                    remaining -= take;
                    let mut unmeasurable = false;
                    for pos in slice {
                        let other = active_cursor.candidates[pos];
                        if other <= current || face.dsu.find(current) == face.dsu.find(other) {
                            continue;
                        }
                        match contours_touch(&face.openings[current].contour, &face.openings[other].contour) {
                            Ok(true) => face.dsu.union(current, other),
                            Ok(false) => {}
                            Err(()) => unmeasurable = true,
                        }
                    }
                    let finished = active_cursor.offset >= active_cursor.candidates.len();
                    if unmeasurable {
                        FaceCheck::record_unmeasurable(&mut face.reported_unmeasurable, &face.openings, current, found);
                    }
                    if finished {
                        *cursor = None;
                        *index += 1;
                        self.done = self.done.saturating_add(1);
                    }
                }
                Stage::ExposeCopper { index, cursor } => {
                    if *index >= face.openings.len() {
                        face.stage = if face.zones.is_empty() {
                            Stage::AttachOpenings { index: 0, roots: Vec::new() }
                        } else {
                            Stage::ExposeZones { index: 0, cursor: None }
                        };
                        continue;
                    }
                    let current = *index;
                    let active_cursor = match cursor.as_mut() {
                        Some(active) => active,
                        None => {
                            let candidates = face.copper_tree.candidates(face.openings[current].contour.bounds(), CONTACT_TOLERANCE_NM);
                            let cost = candidates.len().div_ceil(CANDIDATES_PER_UNIT).max(1);
                            remaining = remaining.saturating_sub(cost);
                            cursor.insert(CandidateCursor { candidates, offset: 0 })
                        }
                    };
                    let take = remaining.min(active_cursor.candidates.len() - active_cursor.offset);
                    let slice = active_cursor.offset..active_cursor.offset + take;
                    active_cursor.offset += take;
                    remaining -= take;
                    let root = face.dsu.find(current);
                    let mut unmeasurable = false;
                    for pos in slice {
                        let entry = &face.copper[active_cursor.candidates[pos]];
                        let item = &geometry.items[entry.geom_index];
                        match contours_touch(&face.openings[current].contour, &item.contour) {
                            Ok(true) => {
                                let component = face.components.entry(root).or_default();
                                component.items.insert(Arc::from(item.name.as_str()));
                                let pad_name = (item.kind == ObjectKind::Pad).then_some(item.name.as_str());
                                component.nets.entry(entry.net).or_default().record(&face.openings[current], pad_name, entry.tie_group);
                            }
                            Ok(false) => {}
                            Err(()) => unmeasurable = true,
                        }
                    }
                    let finished = active_cursor.offset >= active_cursor.candidates.len();
                    if unmeasurable {
                        FaceCheck::record_unmeasurable(&mut face.reported_unmeasurable, &face.openings, current, found);
                    }
                    if finished {
                        *cursor = None;
                        *index += 1;
                        self.done = self.done.saturating_add(1);
                    }
                }
                Stage::ExposeZones { index, cursor } => {
                    let Some(fill) = fill else {
                        face.stage = Stage::AttachOpenings { index: 0, roots: Vec::new() };
                        continue;
                    };
                    if *index >= face.openings.len() {
                        face.stage = Stage::AttachOpenings { index: 0, roots: Vec::new() };
                        continue;
                    }
                    let current = *index;
                    let active_cursor = match cursor.as_mut() {
                        Some(active) => active,
                        None => {
                            let candidates = face.zone_tree.candidates(face.openings[current].contour.bounds(), CONTACT_TOLERANCE_NM);
                            let cost = candidates.len().div_ceil(CANDIDATES_PER_UNIT).max(1);
                            remaining = remaining.saturating_sub(cost);
                            cursor.insert(CandidateCursor { candidates, offset: 0 })
                        }
                    };
                    let take = remaining.min(active_cursor.candidates.len() - active_cursor.offset);
                    let slice = active_cursor.offset..active_cursor.offset + take;
                    active_cursor.offset += take;
                    remaining -= take;
                    let root = face.dsu.find(current);
                    let mut unmeasurable = false;
                    for pos in slice {
                        let entry = &face.zones[active_cursor.candidates[pos]];
                        let island = &fill.zones[entry.zone_index].islands[entry.island_index];
                        match face.openings[current].contour.gap_to_region(&island.region) {
                            Ok(gap) if gap <= CONTACT_TOLERANCE_NM => {
                                let component = face.components.entry(root).or_default();
                                component.items.insert(Arc::clone(&entry.item));
                                component.nets.entry(entry.net).or_default().record(&face.openings[current], None, None);
                            }
                            Ok(_) => {}
                            Err(_) => unmeasurable = true,
                        }
                    }
                    let finished = active_cursor.offset >= active_cursor.candidates.len();
                    if unmeasurable {
                        FaceCheck::record_unmeasurable(&mut face.reported_unmeasurable, &face.openings, current, found);
                    }
                    if finished {
                        *cursor = None;
                        *index += 1;
                        self.done = self.done.saturating_add(1);
                    }
                }
                Stage::AttachOpenings { index, roots } => {
                    let take = remaining.min(face.openings.len() - *index);
                    for current in *index..*index + take {
                        let root = face.dsu.find(current);
                        if let Some(component) = face.components.get_mut(&root)
                            && component.nets.len() >= 2
                        {
                            component.items.insert(Arc::clone(&face.openings[current].item));
                            if root == current {
                                roots.push(current);
                            }
                        }
                    }
                    *index += take;
                    remaining -= take;
                    self.done = self.done.saturating_add(take);
                    if *index >= face.openings.len() {
                        let roots = std::mem::take(roots);
                        face.stage = Stage::Emit { roots, offset: 0 };
                    }
                }
                Stage::Emit { roots, offset } => {
                    let take = remaining.min(roots.len() - *offset);
                    let end = *offset + take;
                    let side = face.side;
                    for &root in &roots[*offset..end] {
                        let Some(component) = face.components.remove(&root) else { continue };
                        if component.nets.len() < 2 || component.is_authorized_net_tie() {
                            continue;
                        }
                        let intent = self.intent.get_or_insert_with(|| view.project().board_intent_memberships());
                        found.push(bridge_violation(view, intent, side, component));
                    }
                    *offset = end;
                    remaining -= take;
                    if *offset >= roots.len() {
                        face.stage = Stage::Done;
                    }
                }
                Stage::Done => {
                    self.active += 1;
                }
            }
        }
        while self.active < self.faces.len() && matches!(self.faces[self.active].stage, Stage::Done) {
            self.active += 1;
        }
        self.active >= self.faces.len()
    }
}

/// Test closed contact between two contours, distinguishing an unmeasurable geometry error.
fn contours_touch(a: &Contour, b: &Contour) -> Result<bool, ()> {
    let raw = a.gap(b);
    if raw == f64::MIN_POSITIVE {
        return Err(());
    }
    Ok(a.clearance_gap(b, raw, 0.0) <= 0.0)
}

/// Format one canonical solder-mask bridge finding from a merged opening component.
fn bridge_violation(view: BoardView<'_>, intent: &crate::board::via_nets::Memberships, side: usize, component: Component) -> Violation {
    let project = view.project();
    let baseline = project.board.baseline.as_ref();
    let mut graph = None;
    let mut anchors = Vec::with_capacity(2);
    let mut nets = Vec::with_capacity(component.nets.len());
    for (net, exposure) in component.nets {
        if anchors.len() < 2
            && let Some((_, x_nm, y_nm)) = exposure.anchor
        {
            anchors.push(Point { x_nm, y_nm });
        }
        let mut terminals: Vec<_> = exposure
            .pads
            .iter()
            .filter_map(|name| {
                let (footprint, pad_number) = name.split_once(':')?;
                let pad = crate::board::Pad::parse(footprint, pad_number)?;
                let (component_id, terminal) = project.board.component_pin_for(pad)?;
                Some(TerminalKey { component: component_id, terminal: terminal.to_owned() })
            })
            .collect();
        terminals.sort();
        terminals.dedup();
        let name = intent.names.get(&net).cloned().or_else(|| baseline.and_then(|b| b.net_name(net))).or_else(|| {
            baseline.is_none().then(|| {
                let connectivity = graph.get_or_insert_with(|| project.borrowed_electrical_connectivity());
                connectivity.nets.get(net).map(|_| connectivity.net_name(net))
            })?
        });
        nets.push(ShortNet { net, name: name.unwrap_or_default(), terminals });
    }
    let at = match anchors.as_slice() {
        [first, second, ..] => midpoint(*first, *second),
        [first] => *first,
        [] => Point { x_nm: 0, y_nm: 0 },
    };
    let face = if side == 0 { "Front" } else { "Back" };
    let labels: Vec<_> = nets
        .iter()
        .map(|net| if net.name.is_empty() { format!("net {}", net.net + 1) } else { format!("{} (net {})", net.name, net.net + 1) })
        .collect();
    let items = component.items.into_iter().map(|item| item.to_string()).collect();
    Violation {
        kind: Kind::SolderMaskBridge,
        message: format!("{face} solder-mask opening exposes copper of different nets {}", labels.join(", ")),
        at,
        items,
        nets,
    }
}

fn unavailable(reason: &str, at: Point, items: Vec<String>) -> Violation {
    Violation { kind: Kind::UnsupportedGeometry, message: format!("Solder-mask bridge could not be checked: {reason}"), at, items, nets: Vec::new() }
}
