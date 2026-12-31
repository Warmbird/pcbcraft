//! Spread existing parallel tracks to a target edge-to-edge gap where the board has room.
//!
//! Two straight tracks on one layer face each other when they run in the same direction, a multiple
//! of 45 degrees, and overlap along it. A facing pair of different nets closer than the target is
//! opened to the full target or left exactly as it is: both tracks move half of the missing
//! distance, or one of them moves all of it. A track in the way is pushed along when it may move,
//! so no facing gap ends up below both the target and its earlier value. A track moves sideways only.
//! At a corner with one other track of its net, that track is lengthened or shortened on its
//! own line to the new corner; the report lists it as reshaped.
//!
//! Every changed track is checked with the query that routing uses: copper and hole clearances
//! by net class, the board edge, and footprint rule areas that forbid tracks. It must keep every
//! contact it had and make no new one. The area it sweeps on the way must be clear of copper that
//! stays, holes, rule areas and the board edge too, so it never jumps over them. When a change
//! can reach a zone, the filled zones must join the same pads and vias as before. Finally the
//! design check must introduce no new findings beyond the baseline (checked on detached snapshots
//! across complete pages, per-kind counts and individual violations), which also covers parallel
//! run limits and matching groups. Changes that fail those last two checks are taken back, and
//! the rest is planned again.
//!
//! Locked tracks, differential pairs, length-matched nets and tracks held by a pad, a via or a
//! branch never move and are reported with the reason. A preview edits nothing. Applying plans the
//! same request again at the preview's revision and keeps only the tracks named in `selection`, on
//! exactly their previewed lines. What remains is checked together once more, and the whole edit
//! is refused if it is unsafe or would change a track that was left out. It is one undo step.
use super::{
    bundle_route::places_across,
    straighten::{Accepted, Reserved, Skip, same_islands},
    *,
};
use crate::board::{
    clearance::{ClearanceQuery, Object, ObjectKind},
    drc::{Kind, Outline, Page, Report},
    fill::Fill,
    footprint_rule_area::Restriction,
    view::BoardTarget,
};
use crate::nets::ClassTarget;
use std::{collections::VecDeque, sync::Arc};

/// Preview or apply the spreading of existing parallel tracks to a target gap.
pub const SPREAD_TRACKS: &str = "pcb.spread_tracks";

/// Added to a zone's clearance when asking whether changed copper can change its fill, as
/// Widen Necked Tracks does.
const FILL_RESERVE_NM: i64 = 1_000;
/// Gaps closer than this are equal; it absorbs floating-point error only.
const EPSILON_NM: f64 = 1e-3;
/// Rounds over the open gaps. A gap that opens can free another, so rounds repeat until one opens none.
const MAX_ROUNDS: usize = 64;
/// Plans that a zone or design check may refuse, taking back the changes it names. After the last
/// one nothing moves.
const MAX_REPLANS: usize = 8;

/// Why a track may not move. The reason names are stable for command callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fixed {
    Locked,
    DifferentialPair,
    LengthMatched,
    /// The track's copper joins more than one net.
    ConflictingNets,
    /// The track does not run at a multiple of 45 degrees.
    UnsupportedAngle,
    /// The net needs a clearance larger than the target gap.
    TargetBelowClearance,
    /// A pad touches the track.
    ComponentConnection,
    ViaConnection,
    /// Another track or an arc joins it other than at a plain corner.
    BranchConnection,
    /// The track beside it at a corner can't follow: it is locked, runs at an unsupported angle, or
    /// continues in the same line.
    HeldCorner,
    /// The request does not address the track.
    NotAddressed,
}

impl Fixed {
    /// The stable reason in the report.
    const fn reason(self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::DifferentialPair => "differential_pair",
            Self::LengthMatched => "length_matched",
            Self::ConflictingNets => "conflicting_nets",
            Self::UnsupportedAngle => "unsupported_angle",
            Self::TargetBelowClearance => "target_below_clearance",
            Self::ComponentConnection => "component_connection",
            Self::ViaConnection => "via_connection",
            Self::BranchConnection => "branch_connection",
            Self::HeldCorner => "held_corner",
            Self::NotAddressed => "not_addressed",
        }
    }
}

/// What keeps a gap below the target.
#[derive(Clone, Debug)]
enum Limit {
    /// A track that would have to move may not.
    FixedTrack {
        track: Uuid,
        reason: Fixed,
    },
    Clearance {
        object: String,
        kind: &'static str,
        net: Option<String>,
        gap_nm: i64,
        required_nm: i64,
    },
    NewContact {
        object: String,
        kind: &'static str,
    },
    LostContact {
        object: String,
        kind: &'static str,
    },
    RuleArea {
        area: String,
    },
    BoardEdge {
        required_nm: i64,
    },
    /// A track or the leg at its corner would vanish or turn around.
    NoCornerRoom {
        track: Uuid,
    },
    /// Another gap below the target would change without reaching it.
    OtherGap {
        track: Uuid,
    },
    ZoneConnectivity,
    /// The design check would introduce a new finding (or could not verify a truncated listing).
    DesignCheck {
        finding: Kind,
    },
    /// The track that would open the gap was left out of the selection.
    NotSelected,
}

impl Limit {
    /// The stable kind in the report.
    const fn kind(&self) -> &'static str {
        match self {
            Self::FixedTrack { .. } => "fixed_track",
            Self::Clearance { .. } => "clearance",
            Self::NewContact { .. } => "new_contact",
            Self::LostContact { .. } => "lost_contact",
            Self::RuleArea { .. } => "rule_area",
            Self::BoardEdge { .. } => "board_edge",
            Self::NoCornerRoom { .. } => "no_corner_room",
            Self::OtherGap { .. } => "other_gap",
            Self::ZoneConnectivity => "zone_connectivity",
            Self::DesignCheck { .. } => "design_check",
            Self::NotSelected => "not_selected",
        }
    }

    fn value(&self) -> Value {
        let mut value = match self {
            Self::FixedTrack { track, reason } => json!({"track": track, "reason": reason.reason()}),
            Self::Clearance { object, kind, net, gap_nm, required_nm } => {
                json!({"object": object, "object_kind": kind, "net": net, "gap_nm": gap_nm, "required_nm": required_nm})
            }
            Self::NewContact { object, kind } | Self::LostContact { object, kind } => json!({"object": object, "object_kind": kind}),
            Self::RuleArea { area } => json!({"area": area}),
            Self::BoardEdge { required_nm } => json!({"required_nm": required_nm}),
            Self::NoCornerRoom { track } | Self::OtherGap { track } => json!({"track": track}),
            Self::DesignCheck { finding } => json!({"finding": finding}),
            Self::ZoneConnectivity | Self::NotSelected => json!({}),
        };
        value["kind"] = json!(self.kind());
        value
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

/// A direction at a multiple of 45 degrees, the same for both ways along a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Dir {
    x: i64,
    y: i64,
}

impl Dir {
    fn of(track: &Track) -> Option<Self> {
        let (dx, dy) = (track.end.x_nm - track.start.x_nm, track.end.y_nm - track.start.y_nm);
        if (dx, dy) == (0, 0) || (dx != 0 && dy != 0 && dx.abs() != dy.abs()) {
            return None;
        }
        let sign = if dx < 0 || (dx == 0 && dy < 0) { -1 } else { 1 };
        Some(Self { x: sign * dx.signum(), y: sign * dy.signum() })
    }

    /// The distance one step along the normal moves a track.
    fn step_nm(self) -> f64 {
        ((self.x * self.x + self.y * self.y) as f64).sqrt()
    }

    fn unit(self) -> (f64, f64) {
        (self.x as f64 / self.step_nm(), self.y as f64 / self.step_nm())
    }

    /// `at` moved by whole steps along the left normal, the one [`places_across`] measures along.
    fn beside(self, at: Point, steps: i64) -> Option<Point> {
        let x_nm = i64::try_from(i128::from(at.x_nm) + i128::from(self.y) * i128::from(steps)).ok()?;
        let y_nm = i64::try_from(i128::from(at.y_nm) - i128::from(self.x) * i128::from(steps)).ok()?;
        let point = Point { x_nm, y_nm };
        crate::wire::valid_point(&point).then_some(point)
    }

    fn along(self, at: Point) -> i64 {
        at.x_nm * self.x + at.y_nm * self.y
    }
}

/// Where the lines through `p` along `d` and through `q` along `e` cross, when that is a bounded
/// whole-nanometre point. Whole normal steps keep it one for lines that crossed at one.
fn crossing(p: Point, d: Dir, q: Point, e: Dir) -> Option<Point> {
    let det = i128::from(d.x) * i128::from(e.y) - i128::from(d.y) * i128::from(e.x);
    if det == 0 {
        return None;
    }
    let along = (i128::from(q.x_nm) - i128::from(p.x_nm)) * i128::from(e.y) - (i128::from(q.y_nm) - i128::from(p.y_nm)) * i128::from(e.x);
    if along % det != 0 {
        return None;
    }
    let t = along / det;
    let x_nm = i64::try_from(i128::from(p.x_nm) + t * i128::from(d.x)).ok()?;
    let y_nm = i64::try_from(i128::from(p.y_nm) + t * i128::from(d.y)).ok()?;
    let point = Point { x_nm, y_nm };
    crate::wire::valid_point(&point).then_some(point)
}

/// The rounded convex hull of a track's linear motion from `from` to `to`.
fn swept_hull(from: Ends, to: Ends, radius: f64) -> PadContour {
    let mut points = [from[0], from[1], to[0], to[1]];
    points.sort_unstable_by_key(|p| (p.x_nm, p.y_nm));
    let mut core = Vec::with_capacity(6);
    let turn = |a: Point, b: Point, c: Point| {
        i128::from(b.x_nm - a.x_nm) * i128::from(c.y_nm - a.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(c.x_nm - a.x_nm)
    };
    for reverse in [false, true] {
        let lower = core.len();
        for j in 0..points.len() {
            let p = points[if reverse { points.len() - 1 - j } else { j }];
            while core.len() >= lower + 2 && turn(core[core.len() - 2], core[core.len() - 1], p) <= 0 {
                core.pop();
            }
            core.push(p);
        }
        core.pop();
    }
    match core.as_slice() {
        [a, b, c, d] => {
            let mut contour = PadContour::quadrilateral([*a, *b, *c, *d]);
            contour.radius = radius;
            contour
        }
        [a, b, c] => {
            let mut contour = PadContour::quadrilateral([*a, *b, *c, *c]);
            contour.radius = radius;
            contour
        }
        _ => PadContour::capsule(points[0], points[3], radius),
    }
}

/// Which tracks a request addresses.
enum Scope {
    Board,
    Tracks(BTreeSet<Uuid>),
    /// Every accepted net of the target; see [`Accepted`].
    Nets(Vec<usize>),
}

impl Scope {
    fn new(project: &Project, view: BoardView<'_>, accepted: &Accepted, params: &Value) -> Result<Self, CommandError> {
        match (params.get("tracks"), params.get("target")) {
            (None, None) => Ok(Self::Board),
            (Some(_), None) => Ok(Self::Tracks(named(view, params, "tracks")?)),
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

/// The non-empty list of existing tracks in the parameter `name`.
fn named(view: BoardView<'_>, params: &Value, name: &str) -> Result<BTreeSet<Uuid>, CommandError> {
    let listed = ids(params, name, |id| view.tracks().binary_search_by_key(id, |track| track.id).is_ok())?;
    if listed.is_empty() {
        return Err(CommandError::InvalidParams(format!("{name} must name at least one track")));
    }
    Ok(listed)
}

/// Tracks by their position in the board's sorted list.
type Ends = [Point; 2];
/// Normal steps of each moved track.
type Shifts = BTreeMap<usize, i64>;
/// The new ends of every moved or reshaped track.
type Placed = BTreeMap<usize, Ends>;

/// One arrangement of the board's tracks.
#[derive(Clone, Default)]
struct Layout {
    shifts: Shifts,
    placed: Placed,
}

impl Layout {
    fn steps(&self, track: usize) -> i64 {
        self.shifts.get(&track).copied().unwrap_or(0)
    }
}

/// A facing pair below the target; the second track lies to the left of the first.
#[derive(Clone, Copy, Debug)]
struct Tight {
    pair: [usize; 2],
    gap_nm: f64,
}

/// The captured board and what may move on it.
struct Scene<'a> {
    project: &'a Project,
    view: BoardView<'a>,
    target: BoardTarget,
    query: &'a ClearanceQuery,
    outline: Outline,
    target_gap_nm: i64,
    tracks: &'a [Track],
    /// Each track's object in `query`.
    objects: Vec<usize>,
    dirs: Vec<Option<Dir>>,
    addressed: Vec<bool>,
    /// Why a track may not move; `None` for one that may.
    fixed: Vec<Option<Fixed>>,
    /// The other track at an end that is a plain corner, by track and end (0 start, 1 end).
    corners: BTreeMap<(usize, usize), usize>,
    /// Tracks on one layer in one direction, and how far each lies across it.
    groups: BTreeMap<(Uuid, Dir), Vec<usize>>,
    across: Vec<f64>,
    widest_nm: i64,
}

impl<'a> Scene<'a> {
    fn new(project: &'a Project, view: BoardView<'a>, target: BoardTarget, query: &'a ClearanceQuery, params: &Value) -> Result<Self, CommandError> {
        let target_gap_nm: i64 = param(params, "gap_nm")?;
        let accepted = Accepted::new(project)?;
        let scope = Scope::new(project, view, &accepted, params)?;
        let reserved = Reserved::new(project, view, query, &accepted)?;
        let tracks = view.tracks();
        let named: BTreeMap<&str, usize> = query
            .objects()
            .iter()
            .enumerate()
            .filter(|(_, object)| object.kind == ObjectKind::Track)
            .map(|(index, object)| (object.name.as_str(), index))
            .collect();
        let objects = tracks
            .iter()
            .map(|track| named.get(track.id.to_string().as_str()).copied())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| CommandError::Unavailable("a track has no copper to check".into()))?;
        let dirs: Vec<_> = tracks.iter().map(Dir::of).collect();
        let mut groups: BTreeMap<(Uuid, Dir), Vec<usize>> = BTreeMap::new();
        for (at, track) in tracks.iter().enumerate() {
            if let Some(dir) = dirs[at] {
                groups.entry((track.layer, dir)).or_default().push(at);
            }
        }
        let mut across = vec![0.; tracks.len()];
        for ((_, dir), members) in &groups {
            let starts: Vec<Point> = members.iter().map(|&at| tracks[at].start).collect();
            for (&at, place) in members.iter().zip(places_across(&starts, dir.unit())) {
                across[at] = place;
            }
        }
        let addressed = tracks.iter().zip(&objects).map(|(track, &object)| scope.includes(track.id, &query.objects()[object])).collect();
        let widest_nm = tracks.iter().map(|track| track.width_nm).max().unwrap_or(0);
        let mut scene = Self {
            project,
            view,
            target,
            query,
            outline: view.outline_edges(),
            target_gap_nm,
            tracks,
            objects,
            dirs,
            addressed,
            fixed: Vec::new(),
            corners: BTreeMap::new(),
            groups,
            across,
            widest_nm,
        };
        let by_object: BTreeMap<usize, usize> = scene.objects.iter().enumerate().map(|(track, &object)| (object, track)).collect();
        for at in 0..tracks.len() {
            let fixed = if scene.addressed[at] { scene.held(at, &reserved, &by_object)? } else { Some(Fixed::NotAddressed) };
            scene.fixed.push(fixed);
        }
        Ok(scene)
    }

    /// Why the track may not move, noting its corners when it may.
    fn held(&mut self, at: usize, reserved: &Reserved, by_object: &BTreeMap<usize, usize>) -> Result<Option<Fixed>, CommandError> {
        let tracks = self.tracks;
        let (track, object) = (&tracks[at], self.object(at));
        if track.locked {
            return Ok(Some(Fixed::Locked));
        }
        if object.intended_nets.len() > 1 {
            return Ok(Some(Fixed::ConflictingNets));
        }
        match reserved.skip(object) {
            Some(Skip::DifferentialPair) => return Ok(Some(Fixed::DifferentialPair)),
            Some(_) => return Ok(Some(Fixed::LengthMatched)),
            None => {}
        }
        let Some(dir) = self.dirs[at] else { return Ok(Some(Fixed::UnsupportedAngle)) };
        let rules = self.query.authority().rules().values;
        let own = self.query.probe_policy(&object.intended_nets)?.map_or(rules, |applied| applied.hard_values(rules));
        if self.target_gap_nm < own.clearance_nm {
            return Ok(Some(Fixed::TargetBelowClearance));
        }
        let mut held = None;
        let mut corners: [Option<usize>; 2] = [None; 2];
        for contact in self.contacts(at)? {
            let other = &self.query.objects()[contact];
            let shared = by_object.get(&contact).and_then(|&other| {
                let shares = |end: Point| [self.tracks[other].start, self.tracks[other].end].contains(&end);
                match [shares(track.start), shares(track.end)] {
                    [true, false] => Some((other, 0)),
                    [false, true] => Some((other, 1)),
                    _ => None,
                }
            });
            let reason = match (other.kind, shared) {
                (ObjectKind::Pad, _) => Fixed::ComponentConnection,
                (ObjectKind::Via, _) => Fixed::ViaConnection,
                (_, Some((other, end))) if corners[end].is_none() => {
                    let follows = !self.tracks[other].locked
                        && self.dirs[other].is_some_and(|leg| leg != dir)
                        && self.object(other).intended_nets == object.intended_nets;
                    if follows {
                        corners[end] = Some(other);
                        continue;
                    }
                    Fixed::HeldCorner
                }
                _ => Fixed::BranchConnection,
            };
            held = Some(held.map_or(reason, |held: Fixed| held.min(reason)));
        }
        if held.is_none() {
            for (end, other) in corners.into_iter().enumerate().filter_map(|(end, other)| Some((end, other?))) {
                let corner = [track.start, track.end][end];
                let far = usize::from(self.tracks[other].start != corner);
                self.corners.insert((at, end), other);
                self.corners.insert((other, far), at);
            }
        }
        Ok(held)
    }

    fn object(&self, track: usize) -> &Object {
        &self.query.objects()[self.objects[track]]
    }

    /// The objects that touch a track as it is on the board.
    fn contacts(&self, track: usize) -> Result<BTreeSet<usize>, CommandError> {
        let (own, index) = (self.object(track), self.objects[track]);
        let near = self.query.candidates_within(&own.contour, &[self.tracks[track].layer], 0.)?;
        Ok(near.into_iter().filter(|&other| other != index && self.query.objects()[other].contour.gap(&own.contour) <= 0.).collect())
    }

    fn ends(&self, layout: &Layout, track: usize) -> Ends {
        layout.placed.get(&track).copied().unwrap_or([self.tracks[track].start, self.tracks[track].end])
    }

    fn contour(&self, track: usize, [start, end]: Ends) -> PadContour {
        PadContour::capsule(start, end, self.tracks[track].width_nm as f64 / 2.)
    }

    /// Whether both tracks belong to one known net, so no spacing rule applies between them.
    fn same_net(&self, a: usize, b: usize) -> bool {
        let (a, b) = (&self.object(a).intended_nets, &self.object(b).intended_nets);
        a.len() == 1 && a == b
    }

    /// The distance a step moves this track; only called for tracks with a direction.
    fn step_nm(&self, track: usize) -> f64 {
        self.dirs[track].map_or(1., Dir::step_nm)
    }

    fn place(&self, layout: &Layout, track: usize) -> f64 {
        self.across[track] + layout.steps(track) as f64 * self.step_nm(track)
    }

    /// The edge gap across two parallel tracks.
    fn gap(&self, layout: &Layout, a: usize, b: usize) -> f64 {
        (self.place(layout, a) - self.place(layout, b)).abs() - (self.tracks[a].width_nm + self.tracks[b].width_nm) as f64 / 2.
    }

    /// Whether two parallel tracks of different nets overlap along their direction, on the board
    /// or in `layout`.
    fn faces(&self, layout: &Layout, a: usize, b: usize) -> bool {
        let Some(dir) = self.dirs[a] else { return false };
        let overlap = |a: Ends, b: Ends| {
            let ([a0, a1], [b0, b1]) = (a.map(|end| dir.along(end)), b.map(|end| dir.along(end)));
            a0.min(a1).max(b0.min(b1)) < a0.max(a1).min(b0.max(b1))
        };
        let original = Layout::default();
        !self.same_net(a, b) && (overlap(self.ends(layout, a), self.ends(layout, b)) || overlap(self.ends(&original, a), self.ends(&original, b)))
    }

    /// Every direction group in order across it.
    fn rows(&self, layout: &Layout) -> BTreeMap<(Uuid, Dir), Vec<usize>> {
        let mut rows = self.groups.clone();
        for row in rows.values_mut() {
            self.sort(layout, row);
        }
        rows
    }

    fn sort(&self, layout: &Layout, row: &mut [usize]) {
        row.sort_by(|&a, &b| self.place(layout, a).total_cmp(&self.place(layout, b)).then(a.cmp(&b)));
    }

    /// The facing tracks within `reach_nm` of a track's edge on one side (1 left, -1 right).
    fn neighbours(&self, layout: &Layout, row: &[usize], track: usize, side: i64, reach_nm: f64) -> Vec<usize> {
        let from = self.place(layout, track);
        let within = reach_nm + (self.tracks[track].width_nm + self.widest_nm) as f64 / 2.;
        let distance = |other: usize| (self.place(layout, other) - from) * side as f64;
        let (low, high) = if side > 0 { (from, from + within) } else { (from - within, from) };
        let first = row.partition_point(|&other| self.place(layout, other) < low);
        row[first..]
            .iter()
            .copied()
            .take_while(|&other| self.place(layout, other) <= high)
            .filter(|&other| other != track && distance(other) > 0. && self.gap(layout, track, other) <= reach_nm && self.faces(layout, track, other))
            .collect()
    }

    /// The facing pairs below the target with at least one addressed track, in a stable order.
    fn tight(&self, layout: &Layout, rows: &BTreeMap<(Uuid, Dir), Vec<usize>>) -> Vec<Tight> {
        let target = self.target_gap_nm as f64;
        let mut found = Vec::new();
        for row in rows.values() {
            for &a in row {
                for b in self.neighbours(layout, row, a, 1, target) {
                    let gap_nm = self.gap(layout, a, b);
                    if gap_nm < target - EPSILON_NM && (self.addressed[a] || self.addressed[b]) {
                        found.push(Tight { pair: [a, b], gap_nm });
                    }
                }
            }
        }
        found
    }

    /// The moves that open `tight` by the given steps to its right and left, with every track they push.
    fn push(&self, layout: &Layout, row: &[usize], tight: Tight, steps: [i64; 2], frozen: &BTreeMap<usize, Limit>) -> Result<Shifts, Limit> {
        let target = self.target_gap_nm as f64;
        let [right, left] = tight.pair;
        let mut moves = Shifts::new();
        let mut queue = VecDeque::new();
        for (track, steps) in [(right, -steps[0]), (left, steps[1])] {
            if steps != 0 {
                moves.insert(track, steps);
                queue.push_back(track);
            }
        }
        while let Some(track) = queue.pop_front() {
            if let Some(reason) = self.fixed[track] {
                return Err(Limit::FixedTrack { track: self.tracks[track].id, reason });
            }
            if let Some(limit) = frozen.get(&track) {
                return Err(limit.clone());
            }
            let (own, step) = (moves[&track], self.step_nm(track));
            let side = own.signum();
            for other in self.neighbours(layout, row, track, side, target + own.abs() as f64 * step) {
                let theirs = moves.get(&other).copied().unwrap_or(0);
                if theirs * side < 0 {
                    return Err(Limit::OtherGap { track: self.tracks[other].id });
                }
                let gap = self.gap(layout, track, other);
                let missing = gap.min(target) - (gap + ((theirs - own) * side) as f64 * step);
                if missing > EPSILON_NM {
                    moves.insert(other, theirs + side * ((missing - EPSILON_NM) / step).ceil() as i64);
                    queue.push_back(other);
                }
            }
        }
        // A gap this does not open to the target stays as it is.
        for (&track, &own) in &moves {
            let step = self.step_nm(track);
            for side in [-1, 1] {
                for other in self.neighbours(layout, row, track, side, target) {
                    let gap = self.gap(layout, track, other);
                    let after = gap + ((moves.get(&other).copied().unwrap_or(0) - own) * side) as f64 * step;
                    if gap < target - EPSILON_NM && after < target - EPSILON_NM && (after - gap).abs() > EPSILON_NM {
                        return Err(Limit::OtherGap { track: self.tracks[other].id });
                    }
                }
            }
        }
        Ok(moves)
    }

    /// The new ends of every moved track and of the legs at its corners.
    fn placed(&self, shifts: &Shifts) -> Result<Placed, Limit> {
        let steps = |track: usize| shifts.get(&track).copied().unwrap_or(0);
        let legs = shifts.keys().flat_map(|&track| [0, 1].into_iter().filter_map(move |end| self.corners.get(&(track, end)).copied()));
        let affected: BTreeSet<usize> = shifts.keys().copied().chain(legs).collect();
        let mut placed = Placed::new();
        for at in affected {
            let track = &self.tracks[at];
            let refused = || Limit::NoCornerRoom { track: track.id };
            let dir = self.dirs[at].ok_or_else(refused)?;
            let mut ends = [track.start, track.end];
            for (end, point) in ends.iter_mut().enumerate() {
                let beside = dir.beside(*point, steps(at)).ok_or_else(refused)?;
                *point = match self.corners.get(&(at, end)) {
                    Some(&other) if steps(at) != 0 || steps(other) != 0 => {
                        let leg = self.dirs[other].ok_or_else(refused)?;
                        let other_beside = leg.beside(*point, steps(other)).ok_or_else(refused)?;
                        crossing(beside, dir, other_beside, leg).ok_or_else(refused)?
                    }
                    _ => beside,
                };
            }
            let length = |[start, end]: Ends| (dir.along(end) - dir.along(start)).signum();
            if length(ends) != length([track.start, track.end]) {
                return Err(refused());
            }
            placed.insert(at, ends);
        }
        Ok(placed)
    }

    /// The first rule that `changed` tracks would break in the arrangement `placed`, or on the way
    /// there from their places on the board. The way is checked against everything that stays;
    /// other changed tracks are checked at their new places only.
    fn blocked(&self, placed: &Placed, changed: impl Iterator<Item = usize>) -> Result<Option<Limit>, CommandError> {
        let objects = self.query.objects();
        let moved: BTreeMap<usize, usize> = placed.keys().map(|&track| (self.objects[track], track)).collect();
        for at in changed {
            let (own, layers) = (self.object(at), [self.tracks[at].layer]);
            let contour = self.contour(at, placed[&at]);
            if let Some(area) = self.query.authority().restricted_area(&contour, &layers, Restriction::Tracks, &own.intended_nets)? {
                return Ok(Some(Limit::RuleArea { area }));
            }
            let probe = self.query.probe_membership_excluding(&contour, &layers, &own.intended_nets, |index| moved.contains_key(&index))?;
            let rules = self.query.authority().rules().values;
            let required_nm = probe.probe_rules.as_ref().map_or(rules, |applied| applied.hard_values(rules)).edge_clearance_nm;
            if !self.outline.allows_copper(&contour, required_nm) {
                return Ok(Some(Limit::BoardEdge { required_nm }));
            }
            let original_contacts = self.contacts(at)?;
            let mut contacts = original_contacts.clone();
            // Every obstacle with its new gap, required gap, and whether the pair breaks a rule.
            let mut pairs: Vec<(usize, f64, i64, bool)> =
                probe.decisions.iter().map(|d| (d.second, d.gap_nm, d.clearance_nm, d.clearance_violation || d.conflicting_nets)).collect();
            for (&index, &other) in moved.iter().filter(|(_, other)| **other != at && self.tracks[**other].layer == layers[0]) {
                let gap = contour.gap(&self.contour(other, placed[&other]));
                let required = self.query.membership_clearance(&own.intended_nets, &objects[index].intended_nets);
                pairs.push((index, gap, required, !self.same_net(at, other) && (gap <= 0. || gap < required as f64)));
            }
            pairs.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
            for (index, gap, required_nm, broken) in pairs {
                let object = &objects[index];
                let (name, kind) = (|| object.name.clone(), object_kind(object));
                if gap <= 0. && contacts.remove(&index) {
                    continue;
                }
                // Copper that is already too close may not come closer.
                if broken && gap < own.contour.gap(&object.contour) - EPSILON_NM {
                    let gap_nm = gap.round() as i64;
                    return Ok(Some(Limit::Clearance { object: name(), kind, net: object.net.clone(), gap_nm, required_nm }));
                }
                if gap <= 0. {
                    return Ok(Some(Limit::NewContact { object: name(), kind }));
                }
            }
            if let Some(object) = contacts.first().map(|&index| &objects[index]) {
                return Ok(Some(Limit::LostContact { object: object.name.clone(), kind: object_kind(object) }));
            }
            let original = [self.tracks[at].start, self.tracks[at].end];
            if placed[&at] != original {
                let sweep = swept_hull(original, placed[&at], self.tracks[at].width_nm as f64 / 2.);
                if let Some(area) = self.query.authority().restricted_area(&sweep, &layers, Restriction::Tracks, &own.intended_nets)? {
                    return Ok(Some(Limit::RuleArea { area }));
                }
                if !self.outline.allows_copper(&sweep, required_nm) {
                    return Ok(Some(Limit::BoardEdge { required_nm }));
                }
                let sweep_probe = self.query.probe_membership_excluding(&sweep, &layers, &own.intended_nets, |index| moved.contains_key(&index))?;
                let mut swept: Vec<_> = sweep_probe.decisions.iter().collect();
                swept.sort_by(|a, b| a.gap_nm.total_cmp(&b.gap_nm).then(a.second.cmp(&b.second)));
                for d in swept {
                    if original_contacts.contains(&d.second) {
                        continue;
                    }
                    let object = &objects[d.second];
                    if (d.clearance_violation || d.conflicting_nets) && d.gap_nm < own.contour.gap(&object.contour) - EPSILON_NM {
                        return Ok(Some(Limit::Clearance {
                            object: object.name.clone(),
                            kind: object_kind(object),
                            net: object.net.clone(),
                            gap_nm: d.gap_nm.round() as i64,
                            required_nm: d.clearance_nm,
                        }));
                    }
                    if d.gap_nm <= 0. {
                        return Ok(Some(Limit::NewContact { object: object.name.clone(), kind: object_kind(object) }));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Open one gap to the target, or say why it stays.
    fn open(&self, layout: &Layout, row: &[usize], tight: Tight, frozen: &BTreeMap<usize, Limit>) -> Result<Result<Layout, Limit>, CommandError> {
        let missing = ((self.target_gap_nm as f64 - tight.gap_nm - EPSILON_NM) / self.step_nm(tight.pair[0])).ceil() as i64;
        let half = missing / 2;
        let mut kept: Option<Limit> = None;
        for steps in [[half, missing - half], [missing, 0], [0, missing]] {
            let limit = match self.push(layout, row, tight, steps, frozen) {
                Err(limit) => limit,
                Ok(moves) => {
                    let mut shifts = layout.shifts.clone();
                    for (track, steps) in moves {
                        *shifts.entry(track).or_insert(0) += steps;
                    }
                    shifts.retain(|_, steps| *steps != 0);
                    match self.placed(&shifts) {
                        Err(limit) => limit,
                        Ok(placed) => {
                            // A track that returns to its place on the board is checked there too.
                            let mut checked = placed.clone();
                            for &track in layout.placed.keys() {
                                checked.entry(track).or_insert([self.tracks[track].start, self.tracks[track].end]);
                            }
                            let changed: Vec<usize> =
                                checked.iter().filter(|(track, ends)| self.ends(layout, **track) != **ends).map(|(&track, _)| track).collect();
                            match self.blocked(&checked, changed.into_iter())? {
                                Some(limit) => limit,
                                None => return Ok(Ok(Layout { shifts, placed })),
                            }
                        }
                    }
                }
            };
            // What blocks the side that may move says more than that the other side may not.
            let own = |limit: &Limit| matches!(limit, Limit::FixedTrack { track, .. } if tight.pair.iter().any(|&at| self.tracks[at].id == *track));
            if kept.as_ref().is_none_or(|kept| own(kept) && !own(&limit)) {
                kept = Some(limit);
            }
        }
        Ok(Err(kept.unwrap_or(Limit::NotSelected)))
    }

    /// Open every gap that can be opened with the `frozen` tracks in place. Returns the
    /// arrangement and why each remaining gap stays.
    fn arrange(&self, frozen: &BTreeMap<usize, Limit>) -> Result<(Layout, BTreeMap<[usize; 2], Limit>), CommandError> {
        let mut layout = Layout::default();
        let mut limits = BTreeMap::new();
        for _ in 0..MAX_ROUNDS {
            let mut rows = self.rows(&layout);
            let mut opened = false;
            limits.clear();
            for Tight { pair, .. } in self.tight(&layout, &rows) {
                // An earlier gap of this round may have opened this one too.
                let gap_nm = self.gap(&layout, pair[0], pair[1]);
                let Some(dir) = self.dirs[pair[0]].filter(|_| gap_nm < self.target_gap_nm as f64 - EPSILON_NM) else { continue };
                let Some(row) = rows.get_mut(&(self.tracks[pair[0]].layer, dir)) else { continue };
                match self.open(&layout, row, Tight { pair, gap_nm }, frozen)? {
                    Ok(next) => {
                        layout = next;
                        // Only tracks of this row move; legs at their corners keep their lines.
                        self.sort(&layout, row);
                        opened = true;
                    }
                    Err(limit) => {
                        limits.insert(pair, limit);
                    }
                }
            }
            if !opened {
                break;
            }
        }
        Ok((layout, limits))
    }

    /// The project with `placed` applied, checked as a saved board is.
    ///
    /// # Errors
    /// `InvalidParams` when the board validation refuses the tracks, and the lock check's error if a
    /// locked track would change.
    fn applied(&self, placed: &Placed) -> Result<Project, CommandError> {
        let ends: BTreeMap<Uuid, Ends> = placed.iter().map(|(&track, &ends)| (self.tracks[track].id, ends)).collect();
        let mut tracks = self.project.board.tracks.clone();
        for track in &mut tracks {
            if let Some(&[start, end]) = ends.get(&track.id) {
                (track.start, track.end) = (start, end);
            }
        }
        let mut vias = self.project.board.vias.clone();
        validate(self.project, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
        let mut next = self.project.clone();
        let board = Arc::make_mut(&mut next.board);
        board.tracks = tracks;
        board.vias = vias;
        protect_locked(self.project, &next)?;
        Ok(next)
    }

    /// The moved tracks behind a changed track: itself, or the ones at its corners.
    fn movers(&self, shifts: &Shifts, track: usize) -> Vec<usize> {
        let corners = [0, 1].into_iter().filter_map(|end| self.corners.get(&(track, end)).copied());
        std::iter::once(track).chain(corners).filter(|track| shifts.contains_key(track)).collect()
    }

    fn reaches_zone(&self, track: usize, ends: Ends) -> bool {
        let clearance_nm = self.query.authority().clearance_nm();
        let contour = self.contour(track, ends);
        self.view.zones().iter().filter(|zone| zone.layers.contains(&self.tracks[track].layer)).any(|zone| {
            let margin = (zone.options.clearance_nm.unwrap_or_default().max(clearance_nm) + FILL_RESERVE_NM) as f64;
            ends.iter().any(|&end| zone.contains(end))
                || std::iter::once(&zone.points)
                    .chain(&zone.holes)
                    .any(|ring| ring.iter().zip(ring.iter().cycle().skip(1)).any(|(a, b)| PadContour::capsule(*a, *b, 0.).gap(&contour) <= margin))
        })
    }

    /// What the whole board says against an arrangement, and the moved tracks to take back.
    fn board_limit(&self, layout: &Layout, before: &mut Option<Report>) -> Result<Option<(Limit, Vec<usize>)>, CommandError> {
        // Speculative checks run on detached snapshots so preview and refused applies never
        // mutate or evict the live session's fill, graphics, or via-contact caches.
        let next = self.applied(&layout.placed)?.routing_snapshot();
        let after = next.board_view(self.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let original = Layout::default();
        let reaching: BTreeSet<usize> = layout
            .placed
            .iter()
            .filter(|(track, ends)| self.reaches_zone(**track, **ends) || self.reaches_zone(**track, self.ends(&original, **track)))
            .flat_map(|(&track, _)| self.movers(&layout.shifts, track))
            .collect();
        if !reaching.is_empty() {
            fn fill(view: BoardView<'_>) -> Option<Arc<Fill>> {
                crate::board::fill::compute_cancellable(view, None, &mut |_| {}).ok()
            }
            let current = match self.view.filled_zones() {
                Some(Ok(current)) => Some(current),
                _ => {
                    let baseline = self.project.routing_snapshot();
                    baseline.board_view(self.target).and_then(fill)
                }
            };
            if !current.zip(fill(after)).is_some_and(|(before, after)| same_islands(&before.copper, &after.copper)) {
                return Ok(Some((Limit::ZoneConnectivity, reaching.into_iter().collect())));
            }
        }
        let before = match before {
            Some(report) => report,
            None => {
                let baseline = self.project.routing_snapshot();
                let view = baseline.board_view(self.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                before.insert(view.check_design_resolved(view.effective_rules(), Page::default()))
            }
        };
        let report = after.check_design_resolved(after.effective_rules(), Page::default());
        let Some((finding, items)) = drc_regression(before, &report) else { return Ok(None) };
        let mut named: BTreeSet<usize> = layout
            .placed
            .keys()
            .filter(|&&track| items.contains(&self.tracks[track].id.to_string()))
            .flat_map(|&track| self.movers(&layout.shifts, track))
            .collect();
        if named.is_empty() {
            named.extend(layout.shifts.keys());
        }
        Ok(Some((Limit::DesignCheck { finding }, named.into_iter().collect())))
    }

    /// Plan the whole request, then reduce it to `selection` when one is given.
    ///
    /// # Errors
    /// `InvalidParams` when `selection` names a track that does not move, or can't be applied alone.
    fn plan(&self, selection: Option<&BTreeSet<Uuid>>) -> Result<Plan, CommandError> {
        let mut frozen = BTreeMap::new();
        let mut before = None;
        let mut replans = 0;
        let (whole, mut limits) = loop {
            let (layout, limits) = self.arrange(&frozen)?;
            if layout.shifts.is_empty() {
                break (layout, limits);
            }
            let Some((limit, tracks)) = self.board_limit(&layout, &mut before)? else { break (layout, limits) };
            replans += 1;
            let tracks = if replans < MAX_REPLANS { tracks } else { (0..self.tracks.len()).collect() };
            frozen.extend(tracks.into_iter().map(|track| (track, limit.clone())));
        };
        let id = |track: &usize| self.tracks[*track].id;
        let spread: Vec<Uuid> = whole.shifts.keys().map(id).collect();
        // With nothing left to spread, repeating an applied selection changes nothing.
        let Some(selection) = selection.filter(|_| !spread.is_empty()) else { return Ok(Plan { layout: whole, spread, limits }) };
        let refuse = |reason: String| CommandError::InvalidParams(format!("The selection can't be applied, so nothing was changed. {reason}"));
        let unknown: Vec<String> = selection.iter().filter(|id| !spread.contains(id)).map(Uuid::to_string).collect();
        if !unknown.is_empty() {
            return Err(refuse(format!("These tracks do not move in this preview: {}.", unknown.join(", "))));
        }
        let kept: Shifts = whole.shifts.iter().filter(|(track, _)| selection.contains(&id(track))).map(|(&track, &steps)| (track, steps)).collect();
        if kept.len() == whole.shifts.len() {
            return Ok(Plan { layout: whole, spread, limits });
        }
        let explain = |limit: &Limit| refuse(format!("The remaining changes are not safe together: {}.", limit.value()));
        let placed = self.placed(&kept).map_err(|limit| explain(&limit))?;
        if let Some(track) = placed.keys().find(|track| whole.shifts.contains_key(*track) && !kept.contains_key(*track)) {
            return Err(refuse(format!("Track {} was left out but shares a corner with a selected track.", id(track))));
        }
        let layout = Layout { shifts: kept, placed };
        if let Some(limit) = self.blocked(&layout.placed, layout.placed.keys().copied())? {
            return Err(explain(&limit));
        }
        let (original, target) = (Layout::default(), self.target_gap_nm as f64);
        let rows = self.rows(&layout);
        for &track in layout.shifts.keys() {
            let Some(dir) = self.dirs[track] else { continue };
            let row = &rows[&(self.tracks[track].layer, dir)];
            for other in [-1, 1].into_iter().flat_map(|side| self.neighbours(&layout, row, track, side, target)) {
                if self.gap(&layout, track, other) < self.gap(&original, track, other).min(target) - EPSILON_NM {
                    return Err(refuse(format!("The gap between {} and {} would become smaller.", id(&track), id(&other))));
                }
            }
        }
        if let Some((limit, _)) = self.board_limit(&layout, &mut before)? {
            return Err(explain(&limit));
        }
        for tight in self.tight(&layout, &rows) {
            limits.entry(tight.pair).or_insert(Limit::NotSelected);
        }
        Ok(Plan { layout, spread, limits })
    }
}

/// Returns the first regressed finding kind and any item names implicated in newly introduced
/// violations, or `None` when `after` proves no new DRC findings beyond `before`.
///
/// Matches `ProposalDrcReport::introduces_no_new_findings`: a clean candidate (`total == 0`) always
/// passes; otherwise both listings must be complete (`next.is_none()`), no per-kind count may
/// grow, and `diff_new_violations` must find zero added violations.
fn drc_regression(before: &Report, after: &Report) -> Option<(Kind, BTreeSet<String>)> {
    if after.total == 0 {
        return None;
    }
    let new_violations = crate::board::routing_proposal::diff_new_violations(&before.violations, &after.violations);
    if !new_violations.is_empty() {
        let finding = new_violations[0].kind;
        let items = new_violations.iter().filter(|v| v.kind == finding).flat_map(|v| v.items.iter().cloned()).collect();
        return Some((finding, items));
    }
    if let Some((&finding, _)) = after.counts.iter().find(|&(kind, count)| *count > before.counts.get(kind).copied().unwrap_or(0)) {
        return Some((finding, BTreeSet::new()));
    }
    if before.next.is_some() || after.next.is_some() {
        let finding = after.counts.keys().next().or_else(|| before.counts.keys().next()).copied().unwrap_or(Kind::UnsupportedGeometry);
        return Some((finding, BTreeSet::new()));
    }
    None
}

/// The planned changes of one request.
struct Plan {
    /// The arrangement to apply, reduced to the selection when one is given.
    layout: Layout,
    /// Every track that moves when nothing is left out.
    spread: Vec<Uuid>,
    limits: BTreeMap<[usize; 2], Limit>,
}

impl Plan {
    fn report(&self, scene: &Scene<'_>, dry_run: bool) -> Value {
        let (original, layout) = (Layout::default(), &self.layout);
        let id = |track: usize| scene.tracks[track].id;
        let changes: Vec<Value> = layout
            .placed
            .iter()
            .map(|(&at, &[start, end])| {
                let track = &scene.tracks[at];
                json!({
                    "track": track.id,
                    "net": scene.object(at).net,
                    "layer": track.layer,
                    "change": if layout.shifts.contains_key(&at) { "moved" } else { "reshaped" },
                    "shift_nm": (layout.steps(at).abs() as f64 * scene.step_nm(at)).round() as i64,
                    "start": track.start,
                    "end": track.end,
                    "proposed_start": start,
                    "proposed_end": end,
                })
            })
            .collect();
        let gaps: Vec<Value> = scene
            .tight(&original, &scene.rows(&original))
            .iter()
            .map(|tight| {
                let [a, b] = tight.pair;
                let proposed = scene.gap(layout, a, b);
                let reached = proposed >= scene.target_gap_nm as f64 - EPSILON_NM;
                let limit = self.limits.get(&[a, b]).filter(|_| !reached);
                json!({
                    "tracks": [id(a), id(b)],
                    "nets": [scene.object(a).net, scene.object(b).net],
                    "layer": scene.tracks[a].layer,
                    "old_gap_nm": tight.gap_nm.round() as i64,
                    "proposed_gap_nm": proposed.round() as i64,
                    "reached_target": reached,
                    "limit": limit.map(Limit::value),
                })
            })
            .collect();
        let mut skipped: BTreeMap<Fixed, Vec<Uuid>> = BTreeMap::new();
        for (at, reason) in scene.fixed.iter().enumerate().filter_map(|(at, fixed)| Some((at, (*fixed)?))) {
            if scene.addressed[at] {
                skipped.entry(reason).or_default().push(id(at));
            }
        }
        let retained: Vec<Uuid> = (0..scene.tracks.len()).filter(|at| scene.addressed[*at] && !layout.placed.contains_key(at)).map(id).collect();
        json!({
            "board": scene.target.board,
            "dry_run": dry_run,
            "changed": !layout.placed.is_empty(),
            "target_gap_nm": scene.target_gap_nm,
            "spread": self.spread,
            "selected": layout.shifts.keys().map(|&at| id(at)).collect::<Vec<_>>(),
            "changes": changes,
            "retained": retained,
            "gaps": gaps,
            "skipped": skipped.iter().map(|(reason, tracks)| json!({"reason": reason.reason(), "tracks": tracks})).collect::<Vec<_>>(),
        })
    }
}

impl Session {
    /// Preview or apply the spreading of parallel tracks to a target gap; see the module
    /// documentation.
    ///
    /// # Errors
    /// `StaleRevision` when `expected_revision` is not the current revision, `InvalidParams` for an
    /// apply without `selection`, bad addressing or a selection that can't be applied exactly,
    /// `Unavailable` without an open project or when the board can't be checked, and `CapExceeded`
    /// when the report would be too large for a reply.
    pub(crate) fn spread_tracks(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let dry_run = params.get("dry_run").and_then(Value::as_bool) == Some(true);
        if !dry_run && params.get("selection").is_none() {
            return Err(CommandError::InvalidParams(
                "Applying needs `selection`: the tracks to move, from `spread` in a preview with `dry_run: true`.".into(),
            ));
        }
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let selection = params.get("selection").map(|_| named(view, params, "selection")).transpose()?;
        let query = self.clearance_query_with_rules(target, &json!({}))?;
        let scene = Scene::new(&project, view, target, &query, params)?;
        let plan = scene.plan(selection.as_ref())?;
        let report = plan.report(&scene, dry_run);
        if !super::merge::report_fits(&report, MERGE_REPORT_MAX_BYTES) {
            return Err(CommandError::CapExceeded(format!("the report would exceed {MERGE_REPORT_MAX_BYTES} bytes; spread fewer tracks at a time")));
        }
        if !dry_run && !plan.layout.placed.is_empty() {
            let next = scene.applied(&plan.layout.placed)?;
            self.change(next)?;
        }
        Ok(json!({"revision": self.revision(), "spread_tracks": report}))
    }
}

#[cfg(test)]
mod tests;
