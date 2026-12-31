//! Spread existing parallel tracks toward a target edge-to-edge gap where room is available.
//!
//! Tracks on the same copper layer that run parallel at multiples of 45 degrees are ordered across
//! their shared normal using [`super::bundle_route::places_across`] and shifted sideways toward
//! `gap_nm` without moving vias or pads, without breaking component or branch connections, and
//! without narrowing any existing gap below its starting value or below required clearances.
//!
//! Every candidate shift is checked against the same [`ClearanceQuery`] and [`Outline`] rules as
//! routing: copper and hole clearances by net-class pair, board edge clearance, footprint rule
//! areas that forbid tracks, no unintended new contacts on the same net, and zone connectivity
//! when shifted copper reaches a zone. Locked tracks, differential pairs, length-matched nets
//! (including signal paths in matching groups), tracks with conflicting nets, non-45-degree
//! tracks, and tracks pinned to pads, vias, branches or locked neighbours are left alone and
//! reported with their reason.
//!
//! A preview (`dry_run: true`) reports the current revision, every considered track with its old
//! and proposed geometry and gap, each parallel neighbour gap (old, proposed, target and any
//! limiting constraint), the selectable `spread` track IDs, and every exclusion with its reason.
//! Applying requires `tracks` (the reviewed selection, allowing individual exclusions) and
//! `expected_revision`; a stale revision or any listed track that can no longer spread refuses
//! the whole edit and leaves the board and history unchanged. Otherwise the reviewed selection
//! commits as one undo step.
use super::{
    bundle_route::places_across,
    pair_route::geometry,
    straighten::{Accepted, Reserved, Skip, same_islands},
    *,
};
use crate::board::{
    clearance::{ClearanceQuery, Object, ObjectKind},
    drc::Outline,
    footprint_rule_area::Restriction,
    view::BoardTarget,
};
use crate::nets::ClassTarget;
use std::sync::Arc;

/// Preview or apply spreading of existing tracks toward a target edge-to-edge gap.
pub const SPREAD_TRACKS: &str = "pcb.spread_tracks";

/// Added to a zone's clearance when asking whether shifted copper can change its fill.
const FILL_RESERVE_NM: i64 = 1_000;
/// Maximum binary-search halvings when backing off a blocked shift.
const MAX_BACKOFF_STEPS: usize = 16;
/// Maximum settling rounds for mutual/zone limits (capped by track count as well).
const MAX_SETTLE_ROUNDS: usize = 64;

/// Why a track is excluded from spreading. The reason names are stable for command callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Excluded {
    Locked,
    DifferentialPair,
    LengthMatched,
    ConflictingNets,
    UnsupportedAngle,
    ComponentConnection,
    SpacingBelowClearance,
}

impl Excluded {
    const fn reason(self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::DifferentialPair => "differential_pair",
            Self::LengthMatched => "length_matched",
            Self::ConflictingNets => "conflicting_nets",
            Self::UnsupportedAngle => "unsupported_angle",
            Self::ComponentConnection => "component_connection",
            Self::SpacingBelowClearance => "spacing_below_clearance",
        }
    }
}

/// What prevents a track or gap from reaching the target spacing.
#[derive(Clone, Debug)]
enum Limit {
    Clearance { object: String, kind: &'static str, net: Option<String>, gap_nm: i64, required_nm: i64 },
    NewContact { object: String, kind: &'static str },
    RuleArea { area: String },
    BoardEdge { required_nm: i64 },
    ZoneConnectivity,
    NoRoom,
}

impl Limit {
    const fn kind(&self) -> &'static str {
        match self {
            Self::Clearance { .. } => "clearance",
            Self::NewContact { .. } => "new_contact",
            Self::RuleArea { .. } => "rule_area",
            Self::BoardEdge { .. } => "board_edge",
            Self::ZoneConnectivity => "zone_connectivity",
            Self::NoRoom => "no_room",
        }
    }

    fn value(&self) -> Value {
        match self {
            Self::Clearance { object, kind, net, gap_nm, required_nm } => {
                json!({"kind": self.kind(), "object": object, "object_kind": kind, "net": net, "gap_nm": gap_nm, "required_nm": required_nm})
            }
            Self::NewContact { object, kind } => json!({"kind": self.kind(), "object": object, "object_kind": kind}),
            Self::RuleArea { area } => json!({"kind": self.kind(), "area": area}),
            Self::BoardEdge { required_nm } => json!({"kind": self.kind(), "required_nm": required_nm}),
            Self::ZoneConnectivity | Self::NoRoom => json!({"kind": self.kind()}),
        }
    }
}

fn object_kind(object: &Object) -> &'static str {
    if object.mechanical {
        return "hole";
    }
    match object.kind {
        ObjectKind::Pad => "pad",
        ObjectKind::Track => "track",
        ObjectKind::Via => "via",
        ObjectKind::Other => "other",
    }
}

/// Canonical 45-degree step direction `(sx, sy)` with `sx > 0 || (sx == 0 && sy > 0)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Dir {
    sx: i64,
    sy: i64,
}

impl Dir {
    fn from_points(a: Point, b: Point) -> Option<Self> {
        let dx = b.x_nm - a.x_nm;
        let dy = b.y_nm - a.y_nm;
        if dx == 0 && dy == 0 {
            return None;
        }
        let (sx, sy) = if dy == 0 {
            (1, 0)
        } else if dx == 0 {
            (0, 1)
        } else if dx.abs() == dy.abs() {
            if dx.signum() == dy.signum() { (1, 1) } else { (1, -1) }
        } else {
            return None;
        };
        Some(Self { sx, sy })
    }

    fn unit(self) -> (f64, f64) {
        let len = ((self.sx * self.sx + self.sy * self.sy) as f64).sqrt();
        (self.sx as f64 / len, self.sy as f64 / len)
    }

    /// Integer offset `(ox, oy)` for a perpendicular shift of `shift_nm` along the left normal.
    fn normal_offset(self, shift_nm: i64) -> (i64, i64) {
        if shift_nm == 0 {
            return (0, 0);
        }
        let (nx, ny) = (self.sy, -self.sx);
        if self.sx == 0 || self.sy == 0 {
            (nx * shift_nm, ny * shift_nm)
        } else {
            let steps = (shift_nm as f64 / std::f64::consts::SQRT_2).round() as i64;
            (nx * steps, ny * steps)
        }
    }

    /// Actual perpendicular distance in nanometres for `normal_offset(shift_nm)`.
    fn actual_shift_nm(self, shift_nm: i64) -> i64 {
        let (ox, oy) = self.normal_offset(shift_nm);
        let (nx, ny) = geometry::left_normal(self.unit());
        (ox as f64 * nx + oy as f64 * ny).round() as i64
    }
}

/// How one endpoint of a candidate track behaves when the track shifts sideways.
#[derive(Clone, Copy, Debug)]
enum EndKind {
    /// Not touching any other track, pad, via or arc.
    Free,
    /// Degree-2 corner with one unlocked non-parallel straight track on the same layer and net.
    Corner { neighbour_index: usize, neighbour_id: Uuid, far_end: Point, neighbour_dir: Dir },
    /// Touches a pad, via, branch, arc or locked/parallel neighbour.
    Pinned,
}

/// Exact intersection of line through `p` with direction `d1` and line through `q` with direction `d2`.
/// Returns `None` if parallel or not an exact integer point.
fn intersect_lines(p: Point, d1: Dir, q: Point, d2: Dir) -> Option<Point> {
    let det = i128::from(d1.sx) * i128::from(d2.sy) - i128::from(d1.sy) * i128::from(d2.sx);
    if det == 0 {
        return None;
    }
    let rx = i128::from(q.x_nm) - i128::from(p.x_nm);
    let ry = i128::from(q.y_nm) - i128::from(p.y_nm);
    let num = rx * i128::from(d2.sy) - ry * i128::from(d2.sx);
    if num % det != 0 {
        return None;
    }
    let t = num / det;
    let x = i128::from(p.x_nm) + t * i128::from(d1.sx);
    let y = i128::from(p.y_nm) + t * i128::from(d1.sy);
    Some(Point { x_nm: i64::try_from(x).ok()?, y_nm: i64::try_from(y).ok()? })
}

/// Whether `new_corner` stays strictly on the same side of `far_end` as `old_corner`.
fn preserves_leg_direction(far_end: Point, old_corner: Point, new_corner: Point) -> bool {
    if new_corner == far_end {
        return false;
    }
    let ox = i128::from(old_corner.x_nm) - i128::from(far_end.x_nm);
    let oy = i128::from(old_corner.y_nm) - i128::from(far_end.y_nm);
    let nx = i128::from(new_corner.x_nm) - i128::from(far_end.x_nm);
    let ny = i128::from(new_corner.y_nm) - i128::from(far_end.y_nm);
    ox * nx + oy * ny > 0 && ox * ny - oy * nx == 0
}

/// Which tracks a request addresses.
enum Scope {
    Board,
    Tracks(BTreeSet<Uuid>),
    Nets(Vec<usize>),
}

impl Scope {
    fn new(project: &Project, view: BoardView<'_>, accepted: &Accepted, params: &Value) -> Result<Self, CommandError> {
        match (params.get("tracks"), params.get("target")) {
            (None, None) => Ok(Self::Board),
            (Some(_), None) => {
                let known = |id: &Uuid| view.tracks().binary_search_by_key(id, |track| track.id).is_ok();
                let listed = ids(params, "tracks", known)?;
                if listed.is_empty() {
                    return Err(CommandError::InvalidParams("name at least one track to spread".into()));
                }
                Ok(Self::Tracks(listed))
            }
            (None, Some(target)) => {
                let target = ClassTarget::parse(target)?;
                let resolved = crate::board::power::resolve_net_membership(project, view, &target);
                let memberships = match &target {
                    ClassTarget::Persistent { project: owner, scope, net } if *owner == project.id && *scope == project.net_scope() => {
                        let accepted = accepted.of(project, view, *net);
                        if accepted.is_empty() { vec![resolved?.0] } else { accepted }
                    }
                    _ => vec![resolved?.0],
                };
                Ok(Self::Nets(memberships))
            }
            (Some(_), Some(_)) => Err(CommandError::InvalidParams("give tracks or target, not both".into())),
        }
    }

    fn includes(&self, id: Uuid, object: &Object) -> bool {
        match self {
            Self::Board => true,
            Self::Tracks(listed) => listed.contains(&id),
            Self::Nets(memberships) => object.intended_nets.iter().any(|net| memberships.contains(net)),
        }
    }
}

/// One neighbour leg reshaped when a parallel track shifts sideways.
#[derive(Clone, Copy, Debug)]
struct ReshapedLeg {
    index: usize,
    id: Uuid,
    start: Point,
    end: Point,
}

/// Proposed geometry for a shifted track and its reshaped neighbour legs.
struct ShiftGeometry {
    start: Point,
    end: Point,
    reshaped: Vec<ReshapedLeg>,
}

/// An already-placed moved track used for mutual clearance checks.
struct PlacedTrack {
    index: usize,
    id: Uuid,
    nets: Vec<usize>,
    net: Option<String>,
    before: PadContour,
    after: PadContour,
}

/// One candidate straight track being considered for spreading.
struct Candidate {
    index: usize,
    track: Track,
    net: Option<String>,
    nets: Vec<usize>,
    dir: Dir,
    start_kind: EndKind,
    end_kind: EndKind,
    /// Proposed perpendicular shift along `dir`'s left normal in nanometres.
    shift_nm: i64,
    proposed_start: Point,
    proposed_end: Point,
    reshaped_neighbours: Vec<ReshapedLeg>,
    old_gap_nm: Option<i64>,
    proposed_gap_nm: Option<i64>,
    limit: Option<Limit>,
}

impl Candidate {
    fn moves(&self) -> bool {
        self.shift_nm != 0 && self.limit.is_none()
    }

    fn proposed_contour(&self) -> PadContour {
        PadContour::capsule(self.proposed_start, self.proposed_end, self.track.width_nm as f64 / 2.)
    }

    fn value(&self) -> Value {
        json!({
            "track": self.track.id,
            "net": self.net,
            "layer": self.track.layer,
            "start": self.track.start,
            "end": self.track.end,
            "proposed_start": self.proposed_start,
            "proposed_end": self.proposed_end,
            "shift_nm": self.shift_nm,
            "old_gap_nm": self.old_gap_nm,
            "proposed_gap_nm": self.proposed_gap_nm,
            "moves": self.moves(),
            "limit": self.limit.as_ref().map(Limit::value),
        })
    }
}

/// One reported parallel gap between two neighbouring tracks on the same layer.
struct GapRow {
    tracks: [Uuid; 2],
    nets: [Option<String>; 2],
    layer: Uuid,
    old_gap_nm: i64,
    proposed_gap_nm: i64,
    target_gap_nm: i64,
    limit: Option<Limit>,
}

impl GapRow {
    fn value(&self) -> Value {
        json!({
            "tracks": self.tracks,
            "nets": self.nets,
            "layer": self.layer,
            "old_gap_nm": self.old_gap_nm,
            "proposed_gap_nm": self.proposed_gap_nm,
            "target_gap_nm": self.target_gap_nm,
            "reached_target": self.proposed_gap_nm >= self.target_gap_nm,
            "limit": self.limit.as_ref().map(Limit::value),
        })
    }
}

/// Classify whether `point` on `track` is free, a degree-2 corner, or pinned.
fn classify_endpoint(
    view: BoardView<'_>,
    query: &ClearanceQuery,
    objects: &BTreeMap<Uuid, usize>,
    track: &Track,
    track_dir: Dir,
    point: Point,
    own_nets: &[usize],
) -> EndKind {
    // Check pads, vias and arc tracks on this layer touching `point`.
    let pin_contour = PadContour::capsule(point, point, track.width_nm as f64 / 2.);
    for object in query.objects() {
        if !object.layers.contains(&track.layer) {
            continue;
        }
        if object.kind == ObjectKind::Track {
            continue;
        }
        if object.contour.gap(&pin_contour) <= 0. {
            return EndKind::Pinned;
        }
    }
    if view.arc_tracks().iter().any(|arc| arc.layer == track.layer && (arc.start == point || arc.end == point)) {
        return EndKind::Pinned;
    }
    let mut neighbours: Vec<&Track> = Vec::new();
    for other in view.tracks() {
        if other.id == track.id || other.layer != track.layer {
            continue;
        }
        if other.start == point || other.end == point {
            neighbours.push(other);
        }
    }
    match neighbours.as_slice() {
        [] => EndKind::Free,
        [nb] => {
            if nb.locked {
                return EndKind::Pinned;
            }
            let Some(&nb_idx) = objects.get(&nb.id) else { return EndKind::Pinned };
            if query.objects()[nb_idx].intended_nets != own_nets {
                return EndKind::Pinned;
            }
            let Some(nb_dir) = Dir::from_points(nb.start, nb.end) else { return EndKind::Pinned };
            if nb_dir == track_dir {
                return EndKind::Pinned;
            }
            let far_end = if nb.start == point { nb.end } else { nb.start };
            EndKind::Corner { neighbour_index: nb_idx, neighbour_id: nb.id, far_end, neighbour_dir: nb_dir }
        }
        _ => EndKind::Pinned,
    }
}

/// Whether any pad, via, or other track touches the interior of `track` away from its endpoints.
fn has_interior_contact(view: BoardView<'_>, query: &ClearanceQuery, track: &Track, own_index: usize) -> bool {
    let own = &query.objects()[own_index];
    for (idx, object) in query.objects().iter().enumerate() {
        if idx == own_index || !object.layers.contains(&track.layer) {
            continue;
        }
        if object.contour.gap(&own.contour) <= 0. {
            // Allow track-track contact only at exact endpoints.
            if object.kind == ObjectKind::Track
                && let Ok(other_id) = Uuid::parse_str(&object.name)
                && let Ok(pos) = view.tracks().binary_search_by_key(&other_id, |t| t.id)
            {
                let other = &view.tracks()[pos];
                if other.start == track.start || other.start == track.end || other.end == track.start || other.end == track.end {
                    continue;
                }
            }
            return true;
        }
    }
    false
}

/// Compute shifted endpoints and reshaped neighbour legs for a perpendicular shift `shift_nm`.
fn compute_shift(
    view: BoardView<'_>,
    track: &Track,
    dir: Dir,
    start_kind: EndKind,
    end_kind: EndKind,
    shift_nm: i64,
) -> Option<ShiftGeometry> {
    let (ox, oy) = dir.normal_offset(shift_nm);
    let shifted_start_ref = Point { x_nm: track.start.x_nm.checked_add(ox)?, y_nm: track.start.y_nm.checked_add(oy)? };
    let shifted_end_ref = Point { x_nm: track.end.x_nm.checked_add(ox)?, y_nm: track.end.y_nm.checked_add(oy)? };
    let mut reshaped = Vec::new();
    let new_start = match start_kind {
        EndKind::Free => shifted_start_ref,
        EndKind::Corner { neighbour_index, neighbour_id, far_end, neighbour_dir } => {
            let corner = intersect_lines(shifted_start_ref, dir, far_end, neighbour_dir)?;
            if !preserves_leg_direction(far_end, track.start, corner) {
                return None;
            }
            let pos = view.tracks().binary_search_by_key(&neighbour_id, |t| t.id).ok()?;
            let nb = &view.tracks()[pos];
            let (ns, ne) = if nb.start == track.start { (corner, nb.end) } else { (nb.start, corner) };
            reshaped.push(ReshapedLeg { index: neighbour_index, id: neighbour_id, start: ns, end: ne });
            corner
        }
        EndKind::Pinned => return None,
    };
    let new_end = match end_kind {
        EndKind::Free => shifted_end_ref,
        EndKind::Corner { neighbour_index, neighbour_id, far_end, neighbour_dir } => {
            let corner = intersect_lines(shifted_end_ref, dir, far_end, neighbour_dir)?;
            if !preserves_leg_direction(far_end, track.end, corner) {
                return None;
            }
            let pos = view.tracks().binary_search_by_key(&neighbour_id, |t| t.id).ok()?;
            let nb = &view.tracks()[pos];
            let (ns, ne) = if nb.start == track.end { (corner, nb.end) } else { (nb.start, corner) };
            reshaped.push(ReshapedLeg { index: neighbour_index, id: neighbour_id, start: ns, end: ne });
            corner
        }
        EndKind::Pinned => return None,
    };
    if new_start == new_end {
        return None;
    }
    Some(ShiftGeometry { start: new_start, end: new_end, reshaped })
}

/// Probe one moved contour against stationary copper, rule areas, and board edge.
/// `excluded_indices` are query object indices of tracks that are moving together in this edit.
fn probe_contour(
    query: &ClearanceQuery,
    outline: &Outline,
    layer: Uuid,
    contour: &PadContour,
    own_index: usize,
    excluded_indices: &BTreeSet<usize>,
) -> Result<Option<Limit>, CommandError> {
    let layers = [layer];
    let own = &query.objects()[own_index];
    if let Some(area) = query.authority().restricted_area(contour, &layers, Restriction::Tracks, &own.intended_nets)? {
        return Ok(Some(Limit::RuleArea { area }));
    }
    let probe = query.probe_membership_excluding(contour, &layers, &own.intended_nets, |idx| excluded_indices.contains(&idx))?;
    let rules = query.authority().rules().values;
    let edge = probe.probe_rules.as_ref().map_or(rules, |applied| applied.hard_values(rules)).edge_clearance_nm;
    if !outline.allows_copper(contour, edge) {
        return Ok(Some(Limit::BoardEdge { required_nm: edge }));
    }
    let mut closest: Option<(f64, Limit)> = None;
    for decision in &probe.decisions {
        let object = &query.objects()[decision.second];
        let kind = object_kind(object);
        let limit = if decision.conflicting_nets || decision.clearance_violation {
            Limit::Clearance {
                object: object.name.clone(),
                kind,
                net: object.net.clone(),
                gap_nm: decision.gap_nm.round() as i64,
                required_nm: decision.clearance_nm,
            }
        } else if decision.touches && own.contour.gap(&object.contour) > 0. {
            Limit::NewContact { object: object.name.clone(), kind }
        } else {
            continue;
        };
        if closest.as_ref().is_none_or(|(gap, _)| decision.gap_nm < *gap) {
            closest = Some((decision.gap_nm, limit));
        }
    }
    Ok(closest.map(|(_, limit)| limit))
}

/// Longitudinal projection `[min, max]` of `track` along `dir.unit()`.
fn longitudinal_span(track: &Track, dir: Dir) -> (f64, f64) {
    let u = dir.unit();
    let p0 = track.start.x_nm as f64 * u.0 + track.start.y_nm as f64 * u.1;
    let p1 = track.end.x_nm as f64 * u.0 + track.end.y_nm as f64 * u.1;
    (p0.min(p1), p0.max(p1))
}

/// Midpoint of a straight track.
fn midpoint(track: &Track) -> Point {
    Point { x_nm: (track.start.x_nm + track.end.x_nm) / 2, y_nm: (track.start.y_nm + track.end.y_nm) / 2 }
}

/// Whether two parallel tracks overlap longitudinally.
fn overlaps_longitudinally(a: &Track, b: &Track, dir: Dir) -> bool {
    let (a0, a1) = longitudinal_span(a, dir);
    let (b0, b1) = longitudinal_span(b, dir);
    a0.max(b0) < a1.min(b1)
}

/// Check if a candidate shift is clear of stationary copper, rule areas, board edge, and
/// already-placed moved tracks.
fn check_candidate_shift(
    view: BoardView<'_>,
    query: &ClearanceQuery,
    outline: &Outline,
    cand: &Candidate,
    shift_nm: i64,
    all_moving: &BTreeSet<usize>,
    other_placed: &[PlacedTrack],
) -> Result<Result<ShiftGeometry, Limit>, CommandError> {
    let Some(geom) = compute_shift(view, &cand.track, cand.dir, cand.start_kind, cand.end_kind, shift_nm) else {
        return Ok(Err(Limit::NoRoom));
    };
    let moved_contour = PadContour::capsule(geom.start, geom.end, cand.track.width_nm as f64 / 2.);
    if let Some(limit) = probe_contour(query, outline, cand.track.layer, &moved_contour, cand.index, all_moving)? {
        return Ok(Err(limit));
    }
    for nb in &geom.reshaped {
        let Ok(pos) = view.tracks().binary_search_by_key(&nb.id, |t| t.id) else {
            return Ok(Err(Limit::NoRoom));
        };
        let nb_track = &view.tracks()[pos];
        let nb_contour = PadContour::capsule(nb.start, nb.end, nb_track.width_nm as f64 / 2.);
        if let Some(limit) = probe_contour(query, outline, cand.track.layer, &nb_contour, nb.index, all_moving)? {
            return Ok(Err(limit));
        }
    }
    // Check against other already-placed moved tracks on the same layer.
    for other in other_placed {
        if other.index == cand.index {
            continue;
        }
        let gap = moved_contour.gap(&other.after);
        if cand.nets == other.nets && !cand.nets.is_empty() {
            let before = query.objects()[cand.index].contour.gap(&other.before);
            if gap <= 0. && before > 0. {
                return Ok(Err(Limit::NewContact { object: other.id.to_string(), kind: "track" }));
            }
        } else {
            let required_nm = query.membership_clearance(&cand.nets, &other.nets);
            if gap < required_nm as f64 || gap <= 0. {
                return Ok(Err(Limit::Clearance {
                    object: other.id.to_string(),
                    kind: "track",
                    net: other.net.clone(),
                    gap_nm: gap.round() as i64,
                    required_nm,
                }));
            }
        }
    }
    Ok(Ok(geom))
}

/// Build the candidate `Project` with all accepted shifts applied; `None` if nothing moves.
fn applied_project(project: &Project, candidates: &[Candidate]) -> Result<Option<Project>, CommandError> {
    let mut updates: BTreeMap<Uuid, (Point, Point)> = BTreeMap::new();
    for cand in candidates {
        if cand.moves() {
            updates.insert(cand.track.id, (cand.proposed_start, cand.proposed_end));
            for nb in &cand.reshaped_neighbours {
                updates.insert(nb.id, (nb.start, nb.end));
            }
        }
    }
    if updates.is_empty() {
        return Ok(None);
    }
    let mut tracks = project.board.tracks.clone();
    for track in &mut tracks {
        if let Some(&(start, end)) = updates.get(&track.id) {
            track.start = start;
            track.end = end;
        }
    }
    let mut vias = project.board.vias.clone();
    validate(project, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    let mut next = project.clone();
    let board = Arc::make_mut(&mut next.board);
    board.tracks = tracks;
    board.vias = vias;
    protect_locked(project, &next)?;
    Ok(Some(next))
}

fn reaches_zone(view: BoardView<'_>, cand: &Candidate, clearance_nm: i64) -> bool {
    let contour = cand.proposed_contour();
    let track = &cand.track;
    view.zones().iter().filter(|zone| zone.layers.contains(&track.layer)).any(|zone| {
        let margin = (zone.options.clearance_nm.unwrap_or_default().max(clearance_nm) + FILL_RESERVE_NM) as f64;
        zone.contains(cand.proposed_start)
            || zone.contains(cand.proposed_end)
            || std::iter::once(&zone.points)
                .chain(&zone.holes)
                .any(|ring| ring.iter().zip(ring.iter().cycle().skip(1)).any(|(a, b)| PadContour::capsule(*a, *b, 0.).gap(&contour) <= margin))
    })
}

fn zone_limits(
    project: &Project,
    view: BoardView<'_>,
    target: BoardTarget,
    query: &ClearanceQuery,
    candidates: &mut [Candidate],
) -> Result<(), CommandError> {
    let clearance_nm = query.authority().clearance_nm();
    let reaching: Vec<usize> =
        (0..candidates.len()).filter(|&at| candidates[at].moves() && reaches_zone(view, &candidates[at], clearance_nm)).collect();
    if reaching.is_empty() {
        return Ok(());
    }
    let Some(next) = applied_project(project, candidates)? else { return Ok(()) };
    fn fill(view: BoardView<'_>) -> Option<Arc<crate::board::fill::Fill>> {
        crate::board::fill::compute_cancellable(view, None, &mut |_| {}).ok()
    }
    let before = match view.filled_zones() {
        Some(Ok(current)) => Some(current),
        _ => fill(view),
    };
    let after = next.board_view(target).and_then(fill);
    let joined = matches!((&before, &after), (Some(before), Some(after)) if same_islands(&before.copper, &after.copper));
    if !joined {
        for at in reaching {
            candidates[at].limit = Some(Limit::ZoneConnectivity);
            candidates[at].shift_nm = 0;
            candidates[at].proposed_start = candidates[at].track.start;
            candidates[at].proposed_end = candidates[at].track.end;
            candidates[at].reshaped_neighbours.clear();
        }
    }
    Ok(())
}

/// The planned spread for one request.
struct Plan {
    target_gap_nm: i64,
    candidates: Vec<Candidate>,
    gaps: Vec<GapRow>,
    skipped: BTreeMap<Excluded, Vec<Uuid>>,
}

/// Plan spreading of addressed tracks toward `gap_nm` on one board snapshot.
fn plan(project: &Project, view: BoardView<'_>, target: BoardTarget, query: &ClearanceQuery, params: &Value) -> Result<Plan, CommandError> {
    let target_gap_nm: i64 = param(params, "gap_nm")?;
    let accepted = Accepted::new(project)?;
    let scope = Scope::new(project, view, &accepted, params)?;
    let reserved = Reserved::new(project, view, query, &accepted)?;
    let objects: BTreeMap<Uuid, usize> = query
        .objects()
        .iter()
        .enumerate()
        .filter(|(_, object)| object.kind == ObjectKind::Track)
        .filter_map(|(at, object)| Uuid::parse_str(&object.name).ok().map(|id| (id, at)))
        .collect();

    let mut skipped: BTreeMap<Excluded, Vec<Uuid>> = BTreeMap::new();
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut all_parallel_tracks: BTreeMap<(Uuid, Dir), Vec<Uuid>> = BTreeMap::new();

    for track in view.tracks() {
        let Some(&index) = objects.get(&track.id) else { continue };
        let object = &query.objects()[index];
        if let Some(dir) = Dir::from_points(track.start, track.end) {
            all_parallel_tracks.entry((track.layer, dir)).or_default().push(track.id);
        }
        if !scope.includes(track.id, object) {
            continue;
        }
        let nets = object.intended_nets.clone();
        if nets.len() > 1 {
            skipped.entry(Excluded::ConflictingNets).or_default().push(track.id);
            continue;
        }
        if track.locked {
            skipped.entry(Excluded::Locked).or_default().push(track.id);
            continue;
        }
        match reserved.skip(object) {
            Some(Skip::DifferentialPair) => {
                skipped.entry(Excluded::DifferentialPair).or_default().push(track.id);
                continue;
            }
            Some(_) => {
                skipped.entry(Excluded::LengthMatched).or_default().push(track.id);
                continue;
            }
            None => {}
        }
        let Some(dir) = Dir::from_points(track.start, track.end) else {
            skipped.entry(Excluded::UnsupportedAngle).or_default().push(track.id);
            continue;
        };
        let rules = query.authority().rules().values;
        let required_clearance = query
            .probe_policy(&nets)?
            .map_or(rules.clearance_nm, |applied| applied.hard_values(rules).clearance_nm);
        if target_gap_nm < required_clearance {
            skipped.entry(Excluded::SpacingBelowClearance).or_default().push(track.id);
            continue;
        }
        let start_kind = classify_endpoint(view, query, &objects, track, dir, track.start, &nets);
        let end_kind = classify_endpoint(view, query, &objects, track, dir, track.end, &nets);
        if matches!(start_kind, EndKind::Pinned) || matches!(end_kind, EndKind::Pinned) || has_interior_contact(view, query, track, index) {
            skipped.entry(Excluded::ComponentConnection).or_default().push(track.id);
            continue;
        }
        candidates.push(Candidate {
            index,
            track: track.clone(),
            net: object.net.clone(),
            nets,
            dir,
            start_kind,
            end_kind,
            shift_nm: 0,
            proposed_start: track.start,
            proposed_end: track.end,
            reshaped_neighbours: Vec::new(),
            old_gap_nm: None,
            proposed_gap_nm: None,
            limit: None,
        });
    }

    let cand_by_id: BTreeMap<Uuid, usize> = candidates.iter().enumerate().map(|(i, c)| (c.track.id, i)).collect();
    let outline = view.outline_edges();
    let mut all_moving: BTreeSet<usize> = candidates.iter().map(|c| c.index).collect();
    for c in &candidates {
        for kind in [c.start_kind, c.end_kind] {
            if let EndKind::Corner { neighbour_index, .. } = kind {
                all_moving.insert(neighbour_index);
            }
        }
    }

    // Group parallel tracks by (layer, dir), order across normal using bundle_route::places_across,
    // and compute target shifts for adjacent parallel tracks closer than target_gap_nm.
    let mut gaps: Vec<GapRow> = Vec::new();
    for ((layer, dir), group) in &all_parallel_tracks {
        if group.len() < 2 {
            continue;
        }
        // Only consider groups where at least one track is a movable candidate.
        if !group.iter().any(|id| cand_by_id.contains_key(id)) {
            continue;
        }
        let tracks_in_group: Vec<&Track> =
            group.iter().filter_map(|id| view.tracks().binary_search_by_key(id, |t| t.id).ok().map(|pos| &view.tracks()[pos])).collect();
        let mids: Vec<Point> = tracks_in_group.iter().map(|t| midpoint(t)).collect();
        let across = places_across(&mids, dir.unit());
        let mut order: Vec<usize> = (0..tracks_in_group.len()).collect();
        order.sort_by(|&a, &b| across[a].total_cmp(&across[b]).then_with(|| tracks_in_group[a].id.cmp(&tracks_in_group[b].id)));

        // Build contiguous runs of longitudinally overlapping parallel tracks within target reach.
        let n = order.len();
        let mut ideal_shifts: Vec<i64> = vec![0; n];
        let mut pair_edges: Vec<(usize, usize, i64)> = Vec::new();
        for w in 0..n.saturating_sub(1) {
            let a = tracks_in_group[order[w]];
            let b = tracks_in_group[order[w + 1]];
            if !overlaps_longitudinally(a, b, *dir) {
                continue;
            }
            let ca = PadContour::capsule(a.start, a.end, a.width_nm as f64 / 2.);
            let cb = PadContour::capsule(b.start, b.end, b.width_nm as f64 / 2.);
            let old_gap = ca.gap(&cb).round() as i64;
            if old_gap < target_gap_nm {
                pair_edges.push((w, w + 1, old_gap));
            }
        }
        if pair_edges.is_empty() {
            continue;
        }

        // Compute ideal shifts along the across-normal axis so each tight adjacent pair expands
        // to target_gap_nm, anchored around any immovable track or symmetrically around the middle.
        let movable: Vec<bool> = order.iter().map(|&idx| cand_by_id.contains_key(&tracks_in_group[idx].id)).collect();
        // Required extra spacing between slot w and w+1.
        let mut deficits: Vec<i64> = vec![0; n.saturating_sub(1)];
        for &(w, _, old_gap) in &pair_edges {
            deficits[w] = (target_gap_nm - old_gap).max(0);
        }
        // Cumulative expansion from slot 0.
        let mut cum: Vec<i64> = vec![0; n];
        for w in 0..n.saturating_sub(1) {
            cum[w + 1] = cum[w] + deficits[w];
        }
        // Choose anchor offset: if any track in the run is immovable, anchor at the first immovable
        // track so it stays at 0; otherwise center symmetrically so outer tracks move equally.
        let anchor_offset = if let Some(fixed_slot) = movable.iter().position(|&m| !m) {
            cum[fixed_slot]
        } else {
            cum[n - 1] / 2
        };
        for w in 0..n {
            if movable[w] {
                ideal_shifts[w] = cum[w] - anchor_offset;
            }
        }

        // Validate each movable track's shift, backing off if blocked by an obstacle.
        // Process outer tracks first (largest |ideal_shift|) so inner tracks see freed space.
        let mut eval_order: Vec<usize> = (0..n).filter(|&w| movable[w] && ideal_shifts[w] != 0).collect();
        eval_order.sort_by(|&a, &b| ideal_shifts[b].abs().cmp(&ideal_shifts[a].abs()).then_with(|| a.cmp(&b)));

        let mut placed: Vec<PlacedTrack> = Vec::new();
        for &w in &eval_order {
            let track_id = tracks_in_group[order[w]].id;
            let ci = cand_by_id[&track_id];
            let desired = ideal_shifts[w];
            let mut accepted_move: Option<(i64, ShiftGeometry)> = None;
            let mut last_limit: Option<Limit> = None;
            let mut try_shift = desired;
            for _ in 0..MAX_BACKOFF_STEPS {
                let actual = candidates[ci].dir.actual_shift_nm(try_shift);
                if actual == 0 {
                    break;
                }
                match check_candidate_shift(view, query, &outline, &candidates[ci], try_shift, &all_moving, &placed)? {
                    Ok(geom) => {
                        accepted_move = Some((actual, geom));
                        break;
                    }
                    Err(limit) => {
                        if last_limit.is_none() {
                            last_limit = Some(limit);
                        }
                        try_shift /= 2;
                    }
                }
            }
            if let Some((actual, geom)) = accepted_move {
                candidates[ci].shift_nm = actual;
                candidates[ci].proposed_start = geom.start;
                candidates[ci].proposed_end = geom.end;
                candidates[ci].reshaped_neighbours = geom.reshaped;
                let before = query.objects()[candidates[ci].index].contour.clone();
                let after = candidates[ci].proposed_contour();
                placed.push(PlacedTrack {
                    index: candidates[ci].index,
                    id: candidates[ci].track.id,
                    nets: candidates[ci].nets.clone(),
                    net: candidates[ci].net.clone(),
                    before,
                    after,
                });
            } else {
                candidates[ci].limit = last_limit.or(Some(Limit::NoRoom));
                let before = query.objects()[candidates[ci].index].contour.clone();
                placed.push(PlacedTrack {
                    index: candidates[ci].index,
                    id: candidates[ci].track.id,
                    nets: candidates[ci].nets.clone(),
                    net: candidates[ci].net.clone(),
                    before: before.clone(),
                    after: before,
                });
            }
        }

        // Record gap rows and per-candidate old/proposed min gaps.
        for &(w, w_next, old_gap) in &pair_edges {
            let a = tracks_in_group[order[w]];
            let b = tracks_in_group[order[w_next]];
            let contour_for = |t: &Track| -> PadContour {
                if let Some(&ci) = cand_by_id.get(&t.id) {
                    candidates[ci].proposed_contour()
                } else {
                    PadContour::capsule(t.start, t.end, t.width_nm as f64 / 2.)
                }
            };
            let proposed_gap = contour_for(a).gap(&contour_for(b)).round() as i64;
            let limit = if proposed_gap < target_gap_nm {
                cand_by_id
                    .get(&a.id)
                    .and_then(|&ci| candidates[ci].limit.clone())
                    .or_else(|| cand_by_id.get(&b.id).and_then(|&ci| candidates[ci].limit.clone()))
                    .or(Some(Limit::NoRoom))
            } else {
                None
            };
            let net_of = |t: &Track| objects.get(&t.id).and_then(|&idx| query.objects()[idx].net.clone());
            for t in [a, b] {
                if let Some(&ci) = cand_by_id.get(&t.id) {
                    candidates[ci].old_gap_nm = Some(candidates[ci].old_gap_nm.map_or(old_gap, |g| g.min(old_gap)));
                    candidates[ci].proposed_gap_nm = Some(candidates[ci].proposed_gap_nm.map_or(proposed_gap, |g| g.min(proposed_gap)));
                }
            }
            gaps.push(GapRow {
                tracks: [a.id, b.id],
                nets: [net_of(a), net_of(b)],
                layer: *layer,
                old_gap_nm: old_gap,
                proposed_gap_nm: proposed_gap,
                target_gap_nm,
                limit,
            });
        }
    }

    // Zone connectivity check (bounded).
    for _ in 0..MAX_SETTLE_ROUNDS {
        let before_moving = candidates.iter().filter(|c| c.moves()).count();
        zone_limits(project, view, target, query, &mut candidates)?;
        let after_moving = candidates.iter().filter(|c| c.moves()).count();
        if after_moving == before_moving {
            break;
        }
    }

    Ok(Plan { target_gap_nm, candidates, gaps, skipped })
}

impl Plan {
    fn refusals(&self) -> Vec<String> {
        let limited = self
            .candidates
            .iter()
            .filter_map(|c| c.limit.as_ref().map(|limit| format!("{} ({})", c.track.id, limit.kind())));
        let skipped = self.skipped.iter().flat_map(|(excluded, tracks)| tracks.iter().map(move |id| format!("{id} ({})", excluded.reason())));
        limited.chain(skipped).collect()
    }

    fn report(&self, target: BoardTarget, dry_run: bool, changed: bool) -> Value {
        let spread: Vec<Uuid> = self.candidates.iter().filter(|c| c.moves()).map(|c| c.track.id).collect();
        let skipped: Vec<Value> = self.skipped.iter().map(|(excluded, tracks)| json!({"reason": excluded.reason(), "tracks": tracks})).collect();
        json!({
            "board": target.board,
            "dry_run": dry_run,
            "changed": changed,
            "target_gap_nm": self.target_gap_nm,
            "spread": spread,
            "tracks": self.candidates.iter().map(Candidate::value).collect::<Vec<_>>(),
            "gaps": self.gaps.iter().map(GapRow::value).collect::<Vec<_>>(),
            "skipped": skipped,
        })
    }
}

impl Session {
    /// Preview or apply spreading of existing tracks toward a target gap; see module documentation.
    ///
    /// # Errors
    /// `StaleRevision` when `expected_revision` is not the current revision, `InvalidParams` for an
    /// apply without `tracks`, bad addressing or listed tracks that can no longer spread,
    /// `Unavailable` without an open project or when the board can't be queried, and `CapExceeded`
    /// when the report would be too large for a reply.
    pub(crate) fn spread_tracks(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let dry_run = params.get("dry_run").and_then(Value::as_bool) == Some(true);
        if !dry_run && params.get("tracks").is_none() {
            return Err(CommandError::InvalidParams("Applying needs `tracks`: the tracks reviewed in a preview with `dry_run: true`.".into()));
        }
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let query = self.clearance_query_with_rules(target, &json!({}))?;
        let plan = plan(&project, view, target, &query, params)?;
        if !dry_run {
            let refused = plan.refusals();
            if !refused.is_empty() {
                return Err(CommandError::InvalidParams(format!(
                    "These tracks can no longer spread toward the target gap, so nothing was changed; preview again: {}",
                    refused.join(", ")
                )));
            }
        }
        let next = applied_project(&project, &plan.candidates)?;
        let report = plan.report(target, dry_run, next.is_some());
        if !super::merge::report_fits(&report, MERGE_REPORT_MAX_BYTES) {
            return Err(CommandError::CapExceeded(format!("the report would exceed {MERGE_REPORT_MAX_BYTES} bytes; spread fewer tracks at a time")));
        }
        if !dry_run && let Some(next) = next {
            self.change(next)?;
        }
        Ok(json!({"revision": self.revision(), "spread_tracks": report}))
    }
}

#[cfg(test)]
mod tests;