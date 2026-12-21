//! Shortest surface path on one board face between the copper of two declared net-class groups.
//!
//! The path runs over the surface of one outer copper face inside the closed Board Outline.
//! Copper of either group is reduced to capsules: a core segment and a round expansion. Straight
//! edges keep their exact radius; circular copper and curved region edges become chords whose
//! radius grows by the chord's sagitta (plus 1 nm), so every capsule covers the copper it stands
//! for. A board-outline arc becomes a chord polyline whose sagitta is at most
//! [`OUTLINE_TOLERANCE_NM`]. Points within that tolerance of the outline count as on the board.
//!
//! In a simple polygon a shortest path bends only at reflex corners of the outline, so the
//! distance is the smaller of a direct straight segment between the two groups and a
//! visibility-graph route through reflex corners. The direct case takes, per pair of capsules,
//! their closest pair of core points when the segment between them stays on the board. A
//! shortest straight path that grazes a reflex corner is found by the corner route instead.
//! Expansion radii are subtracted at both ends and the result never goes below zero, and the
//! reported whole nanometres are rounded down, so the reported distance never exceeds the true
//! surface path over the modelled copper.
//!
//! Only outer closed contours bound the surface. Cut-outs, slots and non-plated holes are not
//! obstacles yet, so the reported distance can be shorter than the true surface path; it is a
//! distance finding against a caller-supplied creepage distance, not a compliance verdict.
//! Outline nesting, surface clipping checks, filled-copper containment, visibility tests,
//! capsule pair distances, sorting and the corner search share one [`STEP_BUDGET`]. The direct
//! search retains at most `2 * DIRECT_BATCH` (8,192) candidate pairs at a time and returns
//! `cap_exceeded` if the budget runs out.

use super::{
    arc::{Direction, geometry::ArcGeometry},
    class_rules::NetRules,
    clearance::BoardGeometry,
    drc::ContourEdge,
    geometry::Contour,
    setup::{LayerPurpose, Side},
    view::BoardView,
};
use crate::{CommandError, Project, Session, creepage::canonical_pair, schematic::Point};
use pcbcraft_geometry::{
    planar::{Edge, Operation, Regions},
    substrate::{BoardPoint, OutlinePath, planar_outline},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Largest sagitta of a chord standing for a Board Outline arc, in nanometres.
pub const OUTLINE_TOLERANCE_NM: f64 = 100.0;
/// Largest sagitta of a chord standing for curved copper, in nanometres; the chord's capsule
/// radius grows by its actual sagitta so the capsule still covers the copper.
pub const COPPER_TOLERANCE_NM: f64 = 100.0;
/// Upper bound on elementary geometric steps (edge tests, distance evaluations) per request.
pub const STEP_BUDGET: u64 = 200_000_000;
/// Most capsule pairs the direct stage keeps and tests per pass; it holds at most twice this many.
pub(crate) const DIRECT_BATCH: usize = 4096;
/// Largest accepted required creepage distance, in nanometres (1 m).
pub const MAX_REQUIRED_CREEPAGE_NM: i64 = 1_000_000_000;

/// How the measurement treats the board, stated in every report.
pub const COVERAGE: &str = "Shortest path along one outer copper face inside the outer Board Outline. Cut-outs, slots and non-plated holes are not obstacles yet, so a measured distance can be shorter than the true surface path. Curved copper and outline arcs are approximated conservatively.";

type Xy = (f64, f64);

/// One copper capsule: a core segment and its round expansion, in board nanometres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Atom {
    pub(crate) a: Xy,
    pub(crate) b: Xy,
    pub(crate) radius: f64,
}

/// A request's validated pair and optional derived creepage distance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PairRequest {
    class_a: Uuid,
    class_b: Uuid,
    required_nm: Option<i64>,
}

/// Parameters of `creepage.measure_surface_paths`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    board: Option<String>,
    #[serde(default)]
    class_a: Option<Uuid>,
    #[serde(default)]
    class_b: Option<Uuid>,
    #[serde(default)]
    layer: Option<Uuid>,
    #[serde(default)]
    limits: Vec<Limit>,
}

/// One caller-supplied required creepage distance for a declared pair.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limit {
    class_a: Uuid,
    class_b: Uuid,
    required_creepage_nm: i64,
}

/// JSON schema of the `limits` parameter.
pub(crate) fn limits_schema() -> Value {
    json!({
        "type": "array",
        "maxItems": crate::creepage::MAX_REQUIREMENTS,
        "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["class_a", "class_b", "required_creepage_nm"],
            "properties": {
                "class_a": {"type": "string", "format": "uuid"},
                "class_b": {"type": "string", "format": "uuid"},
                "required_creepage_nm": {"type": "integer", "minimum": 1, "maximum": MAX_REQUIRED_CREEPAGE_NM},
            },
        },
    })
}

/// Shape check of the `limits` parameter; pair existence is checked against the project.
pub(crate) fn validate_limits(value: &Value) -> Result<(), &'static str> {
    let message = "must be a list of {class_a, class_b, required_creepage_nm} with distinct non-nil classes and 1..=1000000000 nm";
    let limits: Vec<Limit> = serde_json::from_value(value.clone()).map_err(|_| message)?;
    if limits.len() > crate::creepage::MAX_REQUIREMENTS {
        return Err(message);
    }
    let mut seen = BTreeSet::new();
    for limit in &limits {
        let pair = canonical_pair(limit.class_a, limit.class_b).map_err(|_| message)?;
        if !(1..=MAX_REQUIRED_CREEPAGE_NM).contains(&limit.required_creepage_nm) || !seen.insert(pair) {
            return Err(message);
        }
    }
    Ok(())
}

/// Counts elementary steps and refuses a measurement that would exceed [`STEP_BUDGET`].
pub(crate) struct Budget {
    left: u64,
}

impl Budget {
    pub(crate) fn new(limit: u64) -> Self {
        Self { left: limit }
    }

    pub(crate) fn spend(&mut self, steps: u64) -> Result<(), CommandError> {
        self.left = self.left.checked_sub(steps).ok_or_else(|| {
            CommandError::CapExceeded(format!(
                "Surface path measurement needs more than {STEP_BUDGET} geometric steps; measure one pair on one layer, or simplify the outline."
            ))
        })?;
        Ok(())
    }

    /// Charge sorting `count` items: `count * (floor(log2 count) + 1)` steps.
    fn spend_sort(&mut self, count: usize) -> Result<(), CommandError> {
        let count = count as u64;
        self.spend(count.saturating_mul(u64::from(count.max(1).ilog2()) + 1))
    }
}

fn sub(a: Xy, b: Xy) -> Xy {
    (a.0 - b.0, a.1 - b.1)
}

fn cross(a: Xy, b: Xy) -> f64 {
    a.0 * b.1 - a.1 * b.0
}

fn dot(a: Xy, b: Xy) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

fn norm(a: Xy) -> f64 {
    a.0.hypot(a.1)
}

fn xy(point: Point) -> Xy {
    (point.x_nm as f64, point.y_nm as f64)
}

/// Closest point of segment `ab` to `p`.
fn nearest_on_segment(p: Xy, a: Xy, b: Xy) -> Xy {
    let d = sub(b, a);
    let length = dot(d, d);
    if length == 0.0 {
        return a;
    }
    let t = (dot(sub(p, a), d) / length).clamp(0.0, 1.0);
    (a.0 + t * d.0, a.1 + t * d.1)
}

/// Closest pair of points of the closed segments `p1q1` and `p2q2`, and their distance.
fn closest_points(p1: Xy, q1: Xy, p2: Xy, q2: Xy) -> (f64, Xy, Xy) {
    let (d1, d2, r) = (sub(q1, p1), sub(q2, p2), sub(p1, p2));
    let (a, e, f) = (dot(d1, d1), dot(d2, d2), dot(d2, r));
    let (s, t) = if a == 0.0 && e == 0.0 {
        (0.0, 0.0)
    } else if a == 0.0 {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = dot(d1, r);
        if e == 0.0 {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = dot(d1, d2);
            let denominator = a * e - b * b;
            let mut s = if denominator > 0.0 { ((b * f - c * e) / denominator).clamp(0.0, 1.0) } else { 0.0 };
            let mut t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s, t)
        }
    };
    let c1 = (p1.0 + d1.0 * s, p1.1 + d1.1 * s);
    let c2 = (p2.0 + d2.0 * t, p2.1 + d2.1 * t);
    // Crossing segments meet; the clamped parametric solution already finds the crossing.
    (norm(sub(c1, c2)), c1, c2)
}

/// Distance from `p` to the closed segment `ab`.
fn point_segment_distance(p: Xy, a: Xy, b: Xy) -> f64 {
    norm(sub(p, nearest_on_segment(p, a, b)))
}

/// One closed outer contour of the board surface as a polyline, with its reflex corners.
#[derive(Clone, Debug)]
pub(crate) struct Surface {
    points: Vec<Xy>,
    bounds: [f64; 4],
    reflex: Vec<usize>,
}

/// Tolerance for treating a point as on the outline.
const ON_OUTLINE_NM: f64 = OUTLINE_TOLERANCE_NM + 2.0;

impl Surface {
    /// Close a polyline, dropping repeated points; `None` for fewer than three corners.
    pub(crate) fn new(mut points: Vec<Xy>) -> Option<Self> {
        points.dedup();
        while points.len() > 1 && points.first() == points.last() {
            points.pop();
        }
        if points.len() < 3 {
            return None;
        }
        let area: f64 = points.iter().zip(points.iter().cycle().skip(1)).map(|(a, b)| cross(*a, *b)).sum();
        if area == 0.0 {
            return None;
        }
        let count = points.len();
        let reflex = (0..count)
            .filter(|&i| {
                let (previous, here, next) = (points[(i + count - 1) % count], points[i], points[(i + 1) % count]);
                cross(sub(here, previous), sub(next, here)) * area.signum() < 0.0
            })
            .collect();
        let bounds = points.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, p| {
            [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]
        });
        Some(Self { points, bounds, reflex })
    }

    fn edges(&self) -> impl Iterator<Item = (Xy, Xy)> + '_ {
        self.points.iter().copied().zip(self.points.iter().copied().cycle().skip(1))
    }

    /// Resolve this outer contour polyline as planar material for exact copper clipping.
    fn to_region(&self) -> Result<Regions, CommandError> {
        let mut points: Vec<BoardPoint> = self.points.iter().map(|&(x, y)| BoardPoint([x.round() as i64, y.round() as i64])).collect();
        points.dedup();
        while points.len() > 1 && points.first() == points.last() {
            points.pop();
        }
        planar_outline(&[OutlinePath { points, closed: true }])
            .map_err(|error| CommandError::Unavailable(format!("Board outline could not be resolved for clipping: {error}")))
    }

    /// Whether the closed capsule `atom` lies strictly inside `self` with at least
    /// [`ON_OUTLINE_NM`] clearance from every outline edge.
    fn encloses_atom(&self, atom: Atom, budget: &mut Budget) -> Result<bool, CommandError> {
        let margin = atom.radius + ON_OUTLINE_NM;
        let [left, top, right, bottom] = self.bounds;
        if atom.a.0.min(atom.b.0) < left + margin
            || atom.a.0.max(atom.b.0) > right - margin
            || atom.a.1.min(atom.b.1) < top + margin
            || atom.a.1.max(atom.b.1) > bottom - margin
        {
            return Ok(false);
        }
        budget.spend(self.points.len() as u64)?;
        let mut inside = false;
        for (e0, e1) in self.edges() {
            if closest_points(atom.a, atom.b, e0, e1).0 <= margin {
                return Ok(false);
            }
            if (e0.1 > atom.a.1) != (e1.1 > atom.a.1) && atom.a.0 < e0.0 + (atom.a.1 - e0.1) * (e1.0 - e0.0) / (e1.1 - e0.1) {
                inside = !inside;
            }
        }
        Ok(inside)
    }

    /// Whether `p` lies inside the contour or within [`ON_OUTLINE_NM`] of it.
    fn contains(&self, p: Xy, budget: &mut Budget) -> Result<bool, CommandError> {
        let [left, top, right, bottom] = self.bounds;
        if p.0 < left - ON_OUTLINE_NM || p.0 > right + ON_OUTLINE_NM || p.1 < top - ON_OUTLINE_NM || p.1 > bottom + ON_OUTLINE_NM {
            return Ok(false);
        }
        budget.spend(self.points.len() as u64)?;
        let mut inside = false;
        for (a, b) in self.edges() {
            if point_segment_distance(p, a, b) <= ON_OUTLINE_NM {
                return Ok(true);
            }
            if (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1) {
                inside = !inside;
            }
        }
        Ok(inside)
    }

    /// Whether the straight segment `pq` stays on the surface (inside or along the outline).
    fn sees(&self, p: Xy, q: Xy, budget: &mut Budget) -> Result<bool, CommandError> {
        let d = sub(q, p);
        let length = norm(d);
        if length <= ON_OUTLINE_NM {
            return self.contains(p, budget);
        }
        budget.spend(self.points.len() as u64)?;
        let mut stops = vec![0.0, 1.0];
        for (a, b) in self.edges() {
            let edge = sub(b, a);
            let edge_length = norm(edge);
            let (side_a, side_b) = (cross(d, sub(a, p)) / length, cross(d, sub(b, p)) / length);
            if edge_length > 0.0 {
                let (side_p, side_q) = (cross(edge, sub(p, a)) / edge_length, cross(edge, sub(q, a)) / edge_length);
                let apart = |x: f64, y: f64| (x > ON_OUTLINE_NM && y < -ON_OUTLINE_NM) || (x < -ON_OUTLINE_NM && y > ON_OUTLINE_NM);
                if apart(side_a, side_b) && apart(side_p, side_q) {
                    return Ok(false);
                }
            }
            for corner in [a, b] {
                if point_segment_distance(corner, p, q) <= ON_OUTLINE_NM {
                    stops.push((dot(sub(corner, p), d) / (length * length)).clamp(0.0, 1.0));
                }
            }
        }
        budget.spend_sort(stops.len())?;
        stops.sort_by(f64::total_cmp);
        stops.dedup();
        for pair in stops.windows(2) {
            if (pair[1] - pair[0]) * length <= f64::EPSILON * length.max(1.0) {
                continue;
            }
            let t = (pair[0] + pair[1]) / 2.0;
            if !self.contains((p.0 + d.0 * t, p.1 + d.1 * t), budget)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// How the shortest path between two groups runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// One straight segment.
    Direct,
    /// Bends at one or more reflex corners of the board outline.
    AroundBoardEdge,
}

impl Route {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::AroundBoardEdge => "around_board_edge",
        }
    }
}

/// The shortest measured surface distance between two capsule sets, in nanometres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Measured {
    pub(crate) distance_nm: f64,
    pub(crate) route: Route,
}

/// Distances from a capsule set to `target`, ascending, with the nearest core point.
fn ordered_legs(atoms: &[Atom], target: Xy, budget: &mut Budget) -> Result<Vec<(f64, Xy)>, CommandError> {
    budget.spend(atoms.len() as u64)?;
    budget.spend_sort(atoms.len())?;
    let mut legs: Vec<_> = atoms
        .iter()
        .map(|atom| {
            let at = nearest_on_segment(target, atom.a, atom.b);
            (norm(sub(target, at)) - atom.radius, at)
        })
        .collect();
    legs.sort_by(|x, y| x.0.total_cmp(&y.0));
    Ok(legs)
}

/// The shortest visible leg from a capsule set to a reflex corner, never below zero.
fn leg(surface: &Surface, atoms: &[Atom], corner: Xy, budget: &mut Budget) -> Result<Option<f64>, CommandError> {
    for (distance, at) in ordered_legs(atoms, corner, budget)? {
        if distance <= 0.0 || surface.sees(at, corner, budget)? {
            return Ok(Some(distance.max(0.0)));
        }
    }
    Ok(None)
}

/// One direct-stage candidate: the gap between two capsules, their indices and the closest pair
/// of their core points.
#[derive(Clone, Copy, Debug)]
struct Candidate {
    gap: f64,
    first: usize,
    second: usize,
    from: Xy,
    to: Xy,
}

impl Candidate {
    /// Ascending gap, ties in capsule order; no two candidates of one measurement are equal.
    fn order(&self, other: &Self) -> std::cmp::Ordering {
        self.gap.total_cmp(&other.gap).then(self.first.cmp(&other.first)).then(self.second.cmp(&other.second))
    }
}

/// The nearest capsule pair whose straight segment between closest core points stays on the
/// surface, as a direct route.
///
/// Candidates are tested in ascending [`Candidate::order`] without building the whole cross
/// product: each pass streams every pair once (charged `|A| * |B|`) and keeps only the pairs after
/// the last one tested, cutting back to the [`DIRECT_BATCH`] smallest whenever `2 * DIRECT_BATCH`
/// are held. The kept pairs are exactly the next ones in order, so the first visible pair is the
/// same one a full sort would give.
fn direct(surface: &Surface, group_a: &[Atom], group_b: &[Atom], budget: &mut Budget) -> Result<Option<Measured>, CommandError> {
    let pairs = (group_a.len() as u64).saturating_mul(group_b.len() as u64);
    let mut after: Option<Candidate> = None;
    let mut batch: Vec<Candidate> = Vec::with_capacity(2 * DIRECT_BATCH);
    loop {
        budget.spend(pairs)?;
        batch.clear();
        let mut cut: Option<Candidate> = None;
        for (first, atom_a) in group_a.iter().enumerate() {
            for (second, atom_b) in group_b.iter().enumerate() {
                let (distance, from, to) = closest_points(atom_a.a, atom_a.b, atom_b.a, atom_b.b);
                let candidate = Candidate { gap: distance - atom_a.radius - atom_b.radius, first, second, from, to };
                if after.is_some_and(|after| candidate.order(&after).is_le()) || cut.is_some_and(|cut| candidate.order(&cut).is_ge()) {
                    continue;
                }
                batch.push(candidate);
                if batch.len() == 2 * DIRECT_BATCH {
                    budget.spend(batch.len() as u64)?;
                    batch.select_nth_unstable_by(DIRECT_BATCH - 1, Candidate::order);
                    batch.truncate(DIRECT_BATCH);
                    cut = Some(batch[DIRECT_BATCH - 1]);
                }
            }
        }
        budget.spend_sort(batch.len())?;
        batch.sort_unstable_by(Candidate::order);
        for candidate in &batch {
            if candidate.gap <= 0.0 || surface.sees(candidate.from, candidate.to, budget)? {
                return Ok(Some(Measured { distance_nm: candidate.gap.max(0.0), route: Route::Direct }));
            }
        }
        // Without a cut the pass held every remaining pair, and none is visible.
        if cut.is_none() {
            return Ok(None);
        }
        after = batch.last().copied();
    }
}

/// Tolerance for boundary membership in polygon containment checks.
const BOUNDARY_EPSILON_NM: f64 = 1e-6;

/// Point-in-ring test. When `include_boundary` is true, points on an edge count as inside; when
/// false (used for voids/holes), points on the hole boundary count as outside the void (in copper).
fn ring_contains(ring: &[Xy], p: Xy, include_boundary: bool) -> bool {
    let mut inside = false;
    for (a, b) in ring.iter().copied().zip(ring.iter().copied().cycle().skip(1)) {
        if point_segment_distance(p, a, b) <= BOUNDARY_EPSILON_NM {
            return include_boundary;
        }
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1) {
            inside = !inside;
        }
    }
    inside
}

/// Filled copper interior on the board face, respecting any voids/holes.
#[derive(Clone, Debug)]
pub(crate) enum Filled {
    /// A simple polygon interior (optionally with holes), tested by ray-casting.
    Polygon { outer: Vec<Xy>, holes: Vec<Vec<Xy>>, bounds: [f64; 4] },
    /// Exact planar material (including curved boundaries and voids), tested via the kernel.
    Region { region: Regions, bounds: [f64; 4], edge_count: u64 },
}

impl Filled {
    /// Build a filled polygon from an outer ring and optional holes; `None` if degenerate.
    pub(crate) fn from_polygon(mut outer: Vec<Xy>, holes: Vec<Vec<Xy>>) -> Option<Self> {
        outer.dedup();
        while outer.len() > 1 && outer.first() == outer.last() {
            outer.pop();
        }
        if outer.len() < 3 {
            return None;
        }
        let area: f64 = outer.iter().zip(outer.iter().cycle().skip(1)).map(|(a, b)| cross(*a, *b)).sum();
        if area == 0.0 {
            return None;
        }
        let bounds = outer.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, p| {
            [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]
        });
        let holes = holes
            .into_iter()
            .filter_map(|mut hole| {
                hole.dedup();
                while hole.len() > 1 && hole.first() == hole.last() {
                    hole.pop();
                }
                (hole.len() >= 3).then_some(hole)
            })
            .collect();
        Some(Self::Polygon { outer, holes, bounds })
    }

    /// Wrap nonempty resolved planar material for interior containment queries.
    pub(crate) fn from_region(region: Regions) -> Result<Option<Self>, CommandError> {
        if region.is_empty() {
            return Ok(None);
        }
        let Some(bounds) = region.bounds_nm() else {
            return Ok(None);
        };
        let edge_count = region
            .boundary_edge_count()
            .map_err(|error| CommandError::Unavailable(format!("Copper outline could not be read: {error}")))? as u64;
        Ok(Some(Self::Region { region, bounds, edge_count: edge_count.max(1) }))
    }

    /// Whether `p` lies in or on the filled copper material (excluding any interior voids).
    fn contains(&self, p: Xy, budget: &mut Budget) -> Result<bool, CommandError> {
        let [left, top, right, bottom] = match self {
            Self::Polygon { bounds, .. } | Self::Region { bounds, .. } => *bounds,
        };
        if p.0 < left - BOUNDARY_EPSILON_NM
            || p.0 > right + BOUNDARY_EPSILON_NM
            || p.1 < top - BOUNDARY_EPSILON_NM
            || p.1 > bottom + BOUNDARY_EPSILON_NM
        {
            return Ok(false);
        }
        match self {
            Self::Polygon { outer, holes, .. } => {
                let steps = outer.len() as u64 + holes.iter().map(|hole| hole.len() as u64).sum::<u64>();
                budget.spend(steps)?;
                Ok(ring_contains(outer, p, true) && !holes.iter().any(|hole| ring_contains(hole, p, false)))
            }
            Self::Region { region, edge_count, .. } => {
                budget.spend(*edge_count)?;
                let margin = region
                    .signed_point_margin_nm([p.0, p.1])
                    .map_err(|error| CommandError::Unavailable(format!("Copper interior could not be tested: {error}")))?;
                Ok(margin.is_some_and(|margin| margin <= 0.0))
            }
        }
    }
}

/// Copper of one declared class after clipping to one outer board surface.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClippedGroup {
    pub(crate) atoms: Vec<Atom>,
    pub(crate) filled: Vec<Filled>,
}

/// One placed copper contour or poured island on a face, before clipping to a surface.
#[derive(Clone, Debug)]
pub(crate) enum CopperItem {
    Contour(Contour),
    Region(Regions),
}

impl CopperItem {
    fn bounds(&self) -> Option<[f64; 4]> {
        match self {
            Self::Contour(contour) => {
                let bounds = contour.bounds();
                bounds.iter().all(|value| value.is_finite()).then_some(bounds)
            }
            Self::Region(region) => region.bounds_nm(),
        }
    }

    fn to_region(&self) -> Result<Regions, CommandError> {
        match self {
            Self::Region(region) => Ok(region.clone()),
            Self::Contour(contour) => contour_to_region(contour),
        }
    }
}

fn bounds_overlap(a: [f64; 4], b: [f64; 4], margin: f64) -> bool {
    a[2] >= b[0] - margin && a[0] <= b[2] + margin && a[3] >= b[1] - margin && a[1] <= b[3] + margin
}

/// Resolve any supported copper contour to exact planar material for surface clipping.
fn contour_to_region(contour: &Contour) -> Result<Regions, CommandError> {
    if let Some(regions) = contour.resolved_regions() {
        return Ok(regions.clone());
    }
    if let Some(arc) = contour.arc_geometry() {
        let (x, y) = arc.center();
        let sweep = if arc.direction() == Direction::Clockwise { arc.sweep() } else { -arc.sweep() };
        let mut stroke = Regions::circular_stroke([x.round() as i64, y.round() as i64], arc.radius(), arc.start_angle(), sweep, arc.half_width())
            .map_err(|error| CommandError::Unavailable(format!("Copper arc could not be resolved for clipping: {error}")))?;
        if arc.has_off_circle_end() {
            let end = arc.end_point();
            let cap = Regions::rounded_core(&[[end.x_nm, end.y_nm]], arc.half_width())
                .map_err(|error| CommandError::Unavailable(format!("Copper arc end could not be resolved for clipping: {error}")))?;
            stroke = stroke
                .boolean(&cap, Operation::Union)
                .map_err(|error| CommandError::Unavailable(format!("Copper arc end could not be united for clipping: {error}")))?;
        }
        return Ok(stroke);
    }
    contour
        .planar_region(|p| [p.x_nm, p.y_nm], 0)
        .map_err(|error| CommandError::Unavailable(format!("Copper contour could not be resolved for clipping: {error}")))
}

/// Intersect a class's copper items with one outer board surface. Items strictly inside the
/// outline keep their fast capsule + filled representation; items crossing or touching the outline
/// are clipped to exact planar material inside the surface so off-board portions cannot supply
/// shortcuts and crossing tracks/expansions are retained accurately.
pub(crate) fn clip_to_surface(
    surface: &Surface,
    surface_region: &mut Option<Regions>,
    items: &[Arc<CopperItem>],
    budget: &mut Budget,
) -> Result<ClippedGroup, CommandError> {
    budget.spend(items.len() as u64)?;
    let mut group = ClippedGroup::default();
    for item in items {
        let Some(bounds) = item.bounds() else {
            continue;
        };
        if !bounds_overlap(bounds, surface.bounds, ON_OUTLINE_NM) {
            continue;
        }
        let mut raw_atoms = Vec::new();
        match item.as_ref() {
            CopperItem::Contour(contour) => contour_atoms(contour, &mut raw_atoms)?,
            CopperItem::Region(region) => region_atoms(region, &mut raw_atoms)?,
        }
        if raw_atoms.is_empty() {
            continue;
        }
        let mut strictly_inside = true;
        for &atom in &raw_atoms {
            if !surface.encloses_atom(atom, budget)? {
                strictly_inside = false;
                break;
            }
        }
        if strictly_inside {
            group.atoms.extend(raw_atoms);
            match item.as_ref() {
                CopperItem::Region(region) => {
                    if let Some(filled) = Filled::from_region(region.clone())? {
                        group.filled.push(filled);
                    }
                }
                CopperItem::Contour(contour) => {
                    if let Some(region) = contour.resolved_regions() {
                        if let Some(filled) = Filled::from_region(region.clone())? {
                            group.filled.push(filled);
                        }
                    } else if contour.arc_geometry().is_none() {
                        let pts: Vec<Xy> = contour.vertices().iter().copied().map(xy).collect();
                        if let Some(filled) = Filled::from_polygon(pts, Vec::new()) {
                            group.filled.push(filled);
                        }
                    }
                }
            }
            continue;
        }
        let board_region = match surface_region {
            Some(region) => region,
            None => surface_region.insert(surface.to_region()?),
        };
        budget.spend(surface.points.len() as u64 + raw_atoms.len() as u64)?;
        let copper_region = item.to_region()?;
        if copper_region.is_empty() {
            continue;
        }
        let clipped = copper_region
            .boolean(board_region, Operation::Intersection)
            .map_err(|error| CommandError::Unavailable(format!("Copper could not be clipped to the board surface: {error}")))?;
        if clipped.is_empty() {
            continue;
        }
        region_atoms(&clipped, &mut group.atoms)?;
        if let Some(filled) = Filled::from_region(clipped)? {
            group.filled.push(filled);
        }
    }
    Ok(group)
}

/// Whether either clipped group has a boundary/core point inside the other's filled copper
/// (respecting any voids in filled regions).
fn overlaps_filled(group_a: &ClippedGroup, group_b: &ClippedGroup, budget: &mut Budget) -> Result<bool, CommandError> {
    let checks = (group_a.atoms.len() as u64)
        .saturating_mul(group_b.filled.len() as u64)
        .saturating_add((group_b.atoms.len() as u64).saturating_mul(group_a.filled.len() as u64));
    budget.spend(checks)?;
    for atom in &group_a.atoms {
        for shape in &group_b.filled {
            if shape.contains(atom.a, budget)? {
                return Ok(true);
            }
        }
    }
    for atom in &group_b.atoms {
        for shape in &group_a.filled {
            if shape.contains(atom.a, budget)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Shortest surface distance between two clipped copper groups on one contour, checking filled
/// interior containment (respecting voids) before positive boundary distances.
pub(crate) fn measure_clipped(
    surface: &Surface,
    group_a: &ClippedGroup,
    group_b: &ClippedGroup,
    budget: &mut Budget,
) -> Result<Option<Measured>, CommandError> {
    if group_a.atoms.is_empty() || group_b.atoms.is_empty() {
        return Ok(None);
    }
    if overlaps_filled(group_a, group_b, budget)? {
        return Ok(Some(Measured { distance_nm: 0.0, route: Route::Direct }));
    }
    measure(surface, &group_a.atoms, &group_b.atoms, budget)
}

/// Shortest surface distance between two capsule sets on one contour, or `None` when no path
/// joins them on that contour.
pub(crate) fn measure(surface: &Surface, group_a: &[Atom], group_b: &[Atom], budget: &mut Budget) -> Result<Option<Measured>, CommandError> {
    if group_a.is_empty() || group_b.is_empty() {
        return Ok(None);
    }
    let best = direct(surface, group_a, group_b, budget)?;
    if surface.reflex.is_empty() || best.is_some_and(|best| best.distance_nm == 0.0) {
        return Ok(best);
    }
    let count = surface.reflex.len();
    budget.spend(count as u64)?;
    let corners: Vec<Xy> = surface.reflex.iter().map(|&i| surface.points[i]).collect();
    let bound = best.map_or(f64::INFINITY, |best| best.distance_nm);
    let mut reach = vec![f64::INFINITY; count];
    for (i, &corner) in corners.iter().enumerate() {
        if let Some(distance) = leg(surface, group_a, corner, budget)?
            && distance < bound
        {
            reach[i] = distance;
        }
    }
    // Dijkstra over corners. A corner pair's visibility is tested at most once: when the first of
    // the two is settled, the other is still open; once both are settled neither looks again.
    let mut done = vec![false; count];
    let mut result = bound;
    loop {
        budget.spend(count as u64)?;
        let Some(here) = (0..count).filter(|&i| !done[i] && reach[i].is_finite()).min_by(|&x, &y| reach[x].total_cmp(&reach[y])) else {
            break;
        };
        if reach[here] >= result {
            break;
        }
        done[here] = true;
        if let Some(out) = leg(surface, group_b, corners[here], budget)? {
            result = result.min(reach[here] + out);
        }
        budget.spend(count as u64)?;
        for next in 0..count {
            if done[next] {
                continue;
            }
            let step = norm(sub(corners[next], corners[here]));
            if reach[here] + step < reach[next].min(result) && surface.sees(corners[here], corners[next], budget)? {
                reach[next] = reach[here] + step;
            }
        }
    }
    Ok(if result < bound { Some(Measured { distance_nm: result.max(0.0), route: Route::AroundBoardEdge }) } else { best })
}

/// Chord capsules covering a circular stroke of `half_width` from `points`, where every chord
/// has the sagitta `sagitta`.
fn chords(points: &[Xy], half_width: f64, sagitta: f64, out: &mut Vec<Atom>) {
    let radius = half_width + sagitta + 1.0;
    out.extend(points.windows(2).map(|pair| Atom { a: pair[0], b: pair[1], radius }));
}

/// Pieces and sagitta for approximating a sweep of `sweep` radians on radius `radius`.
fn pieces(radius: f64, sweep: f64, tolerance: f64) -> (usize, f64) {
    let step = if radius > tolerance { 2.0 * (1.0 - tolerance / radius).acos() } else { std::f64::consts::PI / 2.0 };
    let pieces = (sweep.abs() / step.max(1e-6)).ceil().clamp(1.0, 4096.0) as usize;
    (pieces, radius * (1.0 - (sweep.abs() / (2.0 * pieces as f64)).cos()))
}

/// Capsules covering resolved planar material: every boundary edge, with zero expansion.
fn region_atoms(regions: &Regions, out: &mut Vec<Atom>) -> Result<(), CommandError> {
    let boundaries = regions.boundaries().map_err(|error| CommandError::Unavailable(format!("Copper outline could not be read: {error}")))?;
    for boundary in &boundaries {
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            for (index, edge) in edges.iter().enumerate() {
                let next = match &edges[(index + 1) % edges.len()] {
                    Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => (start_nm[0], start_nm[1]),
                };
                match *edge {
                    Edge::Line { start_nm } => out.push(Atom { a: (start_nm[0], start_nm[1]), b: next, radius: 0.0 }),
                    Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                        let (count, sagitta) = pieces(radius_nm, sweep_rad, COPPER_TOLERANCE_NM);
                        let start = (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]);
                        let mut points: Vec<Xy> = (0..count)
                            .map(|i| {
                                let angle = start + sweep_rad * i as f64 / count as f64;
                                (center_nm[0] + radius_nm * angle.cos(), center_nm[1] + radius_nm * angle.sin())
                            })
                            .collect();
                        points.push(next);
                        chords(&points, 0.0, sagitta, out);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Capsules covering one copper contour.
pub(crate) fn contour_atoms(contour: &Contour, out: &mut Vec<Atom>) -> Result<(), CommandError> {
    if let Some(arc) = contour.arc_geometry() {
        let (count, sagitta) = pieces(arc.radius(), arc.sweep(), COPPER_TOLERANCE_NM);
        let points: Vec<Xy> = arc.sample_segments(count).into_iter().map(xy).collect();
        // Sample points are rounded to whole nanometres; the extra nanometre covers that.
        chords(&points, arc.half_width(), sagitta + 1.0, out);
        if arc.has_off_circle_end() {
            out.push(Atom { a: arc.circular_end(), b: xy(arc.end_point()), radius: arc.half_width() + 1.0 });
        }
        return Ok(());
    }
    if let Some(regions) = contour.resolved_regions() {
        return region_atoms(regions, out);
    }
    out.extend(contour.edges().map(|(a, b)| Atom { a: xy(a), b: xy(b), radius: contour.radius }));
    Ok(())
}

/// The outer closed contours of the board, and how many inner contours (cut-outs) were ignored.
/// Nesting tests draw on the request's one `budget`.
fn surfaces(view: BoardView<'_>, budget: &mut Budget) -> Result<(Vec<Surface>, usize), CommandError> {
    let outline = view.outline_edges();
    if let Some(problem) = outline.profile_problem() {
        return Err(CommandError::Unavailable(format!("The board outline cannot bound a surface path: {problem}")));
    }
    let mut contours = Vec::new();
    for edges in outline.closed_contours() {
        let mut points = Vec::new();
        for edge in edges {
            match *edge {
                ContourEdge::Line(start, _) => points.push(xy(start)),
                ContourEdge::Arc(arc) => {
                    let geometry = ArcGeometry::from_edge(arc).map_err(CommandError::Unavailable)?;
                    let samples = geometry.display_points(OUTLINE_TOLERANCE_NM);
                    points.extend(samples[..samples.len() - 1].iter().copied().map(xy));
                }
            }
        }
        contours.extend(Surface::new(points));
    }
    if contours.is_empty() {
        return Err(CommandError::Unavailable("Draw a closed Board Outline before measuring surface paths.".into()));
    }
    let mut outer = Vec::new();
    let mut inner = 0;
    for (index, contour) in contours.iter().enumerate() {
        budget.spend(contours.len() as u64)?;
        let mut nested = false;
        for (other, around) in contours.iter().enumerate() {
            if other != index && around.contains(contour.points[0], budget)? && !contour.contains(around.points[0], budget)? {
                nested = true;
                break;
            }
        }
        if nested {
            inner += 1;
        } else {
            outer.push(contour.clone());
        }
    }
    Ok((outer, inner))
}

/// One outer copper face of the board.
struct Face {
    layer: Uuid,
    name: String,
    side: Side,
}

/// The copper of one face, grouped by declared class.
#[derive(Default)]
struct FaceCopper {
    /// Placed copper contours and poured islands per class, before clipping to a surface.
    pieces: BTreeMap<Uuid, Vec<Arc<CopperItem>>>,
    /// Copper items per class (pads, tracks, vias, arcs, poured islands).
    items: BTreeMap<Uuid, usize>,
}

impl FaceCopper {
    fn add(&mut self, classes: &BTreeSet<Uuid>, item: Arc<CopperItem>) {
        for class in classes {
            self.pieces.entry(*class).or_default().push(Arc::clone(&item));
            *self.items.entry(*class).or_default() += 1;
        }
    }
}

/// A measured distance in whole nanometres, rounded down: the report never exceeds the measured
/// path, and a distance just under a requirement still gives its finding.
fn reported_nm(distance_nm: f64) -> i64 {
    distance_nm.floor() as i64
}

/// Format a whole number of nanometres as millimetres without trailing zeros.
pub fn millimetres(nm: i64) -> String {
    let (whole, fraction) = (nm / 1_000_000, (nm % 1_000_000).abs());
    if fraction == 0 {
        return format!("{whole} mm");
    }
    let digits = format!("{fraction:06}");
    format!("{}{whole}.{} mm", if nm < 0 && whole == 0 { "-" } else { "" }, digits.trim_end_matches('0'))
}

impl BoardView<'_> {
    /// Outer copper faces, front first, optionally restricted to one layer.
    fn outer_faces(self, layer: Option<Uuid>) -> Result<Vec<Face>, CommandError> {
        let mut faces: Vec<Face> = self
            .layers()
            .into_iter()
            .filter(|candidate| candidate.purpose == LayerPurpose::Copper)
            .filter_map(|candidate| candidate.side.map(|side| Face { layer: candidate.id, name: candidate.name, side }))
            .collect();
        faces.sort_by_key(|face| face.side == Side::Back);
        if let Some(layer) = layer {
            faces.retain(|face| face.layer == layer);
            if faces.is_empty() {
                return Err(CommandError::InvalidParams("`layer` must be an outer (front or back) copper layer of this board.".into()));
            }
        }
        if faces.is_empty() {
            return Err(CommandError::Unavailable("The board has no outer copper layer; set up its layers first.".into()));
        }
        Ok(faces)
    }

    /// Declared-class copper on each face: placed copper contours and current poured islands.
    fn face_copper(self, faces: &[Face], classes: &BTreeSet<Uuid>) -> Result<Vec<FaceCopper>, CommandError> {
        self.require_no_teardrops().map_err(CommandError::Unavailable)?;
        self.require_pad_group_drc_support().map_err(CommandError::Unavailable)?;
        self.require_post_machining_support().map_err(CommandError::Unavailable)?;
        let geometry = BoardGeometry::try_with_arcs(self).map_err(CommandError::Unavailable)?;
        let context = NetRules::new(self, self.effective_rules())?.map(|rules| rules.capture(self, &geometry)).transpose()?;
        let mut copper: Vec<FaceCopper> = faces.iter().map(|_| FaceCopper::default()).collect();
        for (index, object) in geometry.items.iter().enumerate() {
            if object.mechanical {
                continue;
            }
            let Some(policy) = context.as_ref().and_then(|context| context.object(index)) else {
                continue;
            };
            let member: BTreeSet<Uuid> = policy.bindings.iter().map(|binding| binding.class).filter(|class| classes.contains(class)).collect();
            if member.is_empty() {
                continue;
            }
            let mut item: Option<Arc<CopperItem>> = None;
            for (face, copper) in faces.iter().zip(&mut copper) {
                if object.layers.contains(&face.layer) {
                    let shared = item.get_or_insert_with(|| Arc::new(CopperItem::Contour(object.contour.clone())));
                    copper.add(&member, Arc::clone(shared));
                }
            }
        }
        let project = self.project();
        let zone_classes = |net: Uuid| -> BTreeSet<Uuid> {
            project
                .net_registry
                .record(net)
                .map(|record| record.class_bindings.iter().map(|binding| binding.class).filter(|class| classes.contains(class)).collect())
                .unwrap_or_default()
        };
        let poured: Vec<&Face> =
            faces.iter().filter(|face| self.zones().iter().any(|zone| zone.on_layer(face.layer) && !zone_classes(zone.net).is_empty())).collect();
        if poured.is_empty() {
            return Ok(copper);
        }
        let fill = match self.filled_zones() {
            Some(Ok(fill)) if fill.board == self.target => fill,
            Some(Err(message)) => return Err(CommandError::Unavailable(format!("Copper pours of a measured class could not be filled: {message}"))),
            _ => {
                return Err(CommandError::Unavailable(format!(
                    "Copper pours of a measured class on {} are not filled yet; pour copper, then measure again.",
                    poured.iter().map(|face| face.name.as_str()).collect::<Vec<_>>().join(" and ")
                )));
            }
        };
        for zone in &fill.zones {
            let member = zone_classes(zone.net);
            if member.is_empty() {
                continue;
            }
            for (face, copper) in faces.iter().zip(&mut copper) {
                if zone.layer != face.layer {
                    continue;
                }
                for island in &zone.islands {
                    copper.add(&member, Arc::new(CopperItem::Region(island.region.clone())));
                }
            }
        }
        Ok(copper)
    }

    /// Measure every requested pair on every requested face.
    fn measure_surface_paths(self, pairs: &[PairRequest], layer: Option<Uuid>) -> Result<Value, CommandError> {
        let project = self.project();
        let faces = self.outer_faces(layer)?;
        // One budget for the whole request: outline nesting, clipping checks, and path search draw on it.
        let mut budget = Budget::new(STEP_BUDGET);
        let (surfaces, cut_outs) = surfaces(self, &mut budget)?;
        let mut surface_regions: Vec<Option<Regions>> = vec![None; surfaces.len()];
        let classes: BTreeSet<Uuid> = pairs.iter().flat_map(|pair| [pair.class_a, pair.class_b]).collect();
        let copper = if pairs.is_empty() { Vec::new() } else { self.face_copper(&faces, &classes)? };
        let name = |class: Uuid| project.net_classes.get(class).map(|definition| definition.name.clone()).unwrap_or_default();
        let mut reports = Vec::new();
        let mut findings = Vec::new();
        for pair in pairs {
            let mut face_reports = Vec::new();
            for (face, copper) in faces.iter().zip(&copper) {
                let empty = Vec::new();
                let group_a = copper.pieces.get(&pair.class_a).unwrap_or(&empty);
                let group_b = copper.pieces.get(&pair.class_b).unwrap_or(&empty);
                let mut best: Option<Measured> = None;
                if !group_a.is_empty() && !group_b.is_empty() {
                    for (surface, surface_region) in surfaces.iter().zip(&mut surface_regions) {
                        let on_a = clip_to_surface(surface, surface_region, group_a, &mut budget)?;
                        let on_b = clip_to_surface(surface, surface_region, group_b, &mut budget)?;
                        if let Some(found) = measure_clipped(surface, &on_a, &on_b, &mut budget)?
                            && best.is_none_or(|best| found.distance_nm < best.distance_nm)
                        {
                            best = Some(found);
                        }
                    }
                }
                let distance_nm = best.map(|best| reported_nm(best.distance_nm));
                let state = match (group_a.is_empty() || group_b.is_empty(), distance_nm) {
                    (true, _) => "no_copper",
                    (false, None) => "no_surface_path",
                    (false, Some(_)) => "measured",
                };
                let finding = match (distance_nm, pair.required_nm) {
                    (Some(distance), Some(required)) if distance < required => {
                        let finding = json!({
                            "kind": "below_required_creepage",
                            "class_a": pair.class_a,
                            "class_b": pair.class_b,
                            "class_a_name": name(pair.class_a),
                            "class_b_name": name(pair.class_b),
                            "layer": face.layer,
                            "layer_name": face.name,
                            "distance_nm": distance,
                            "required_creepage_nm": required,
                            "message": format!(
                                "{} ↔ {} on {}: surface path {} of {} required creepage",
                                name(pair.class_a),
                                name(pair.class_b),
                                face.name,
                                millimetres(distance),
                                millimetres(required)
                            ),
                        });
                        findings.push(finding.clone());
                        Some(finding)
                    }
                    _ => None,
                };
                face_reports.push(json!({
                    "layer": face.layer,
                    "layer_name": face.name,
                    "side": face.side,
                    "state": state,
                    "distance_nm": distance_nm,
                    "route": best.map(|best| best.route.as_str()),
                    "copper_a": copper.items.get(&pair.class_a).copied().unwrap_or(0),
                    "copper_b": copper.items.get(&pair.class_b).copied().unwrap_or(0),
                    "below_required_creepage": finding.is_some(),
                }));
            }
            reports.push(json!({
                "class_a": pair.class_a,
                "class_b": pair.class_b,
                "class_a_name": name(pair.class_a),
                "class_b_name": name(pair.class_b),
                "required_creepage_nm": pair.required_nm,
                "faces": face_reports,
            }));
        }
        Ok(json!({
            "board": self.target.board,
            "method": "shortest_surface_path_single_face",
            "verification": "distance_finding_not_compliance_verdict",
            "coverage": COVERAGE,
            "outline_tolerance_nm": OUTLINE_TOLERANCE_NM,
            "copper_tolerance_nm": COPPER_TOLERANCE_NM,
            "cut_outs_ignored": cut_outs,
            "pairs": reports,
            "findings": findings,
        }))
    }
}

impl Project {
    /// Read-only `creepage.measure_surface_paths` report for this project's board. Desktop and
    /// command callers share this one measurement.
    ///
    /// # Errors
    /// Refuses unknown boards, classes or undeclared pairs, limits for undeclared pairs, a
    /// non-outer layer, a board without a closed outline or outer copper, unfilled pours of a
    /// measured class, and measurements over [`STEP_BUDGET`].
    pub fn measure_surface_paths(&self, params: &Value) -> Result<Value, CommandError> {
        let params = if params.is_null() { json!({}) } else { params.clone() };
        let request: Request = serde_json::from_value(params).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let target = self.resolve_board(request.board.as_deref())?;
        let view = self.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let declared = |a: Uuid, b: Uuid| -> Result<(Uuid, Uuid), CommandError> {
            let pair = canonical_pair(a, b)?;
            for class in [pair.0, pair.1] {
                if self.net_classes.get(class).is_none() {
                    return Err(CommandError::NotFound(format!("Unknown net class {class}.")));
                }
            }
            if self.insulation_requirement(pair.0, pair.1).is_none() {
                return Err(CommandError::NotFound("No insulation requirement is declared for this pair of net classes.".into()));
            }
            Ok(pair)
        };
        let mut limits = BTreeMap::new();
        for limit in &request.limits {
            let pair = declared(limit.class_a, limit.class_b)?;
            if !(1..=MAX_REQUIRED_CREEPAGE_NM).contains(&limit.required_creepage_nm) {
                return Err(CommandError::InvalidParams(format!("`required_creepage_nm` must lie between 1 and {MAX_REQUIRED_CREEPAGE_NM} nm.")));
            }
            if limits.insert(pair, limit.required_creepage_nm).is_some() {
                return Err(CommandError::InvalidParams("Each pair takes at most one required creepage distance.".into()));
            }
        }
        let pairs: Vec<(Uuid, Uuid)> = match (request.class_a, request.class_b) {
            (Some(a), Some(b)) => vec![declared(a, b)?],
            (None, None) => self.insulation_requirements().iter().map(|requirement| requirement.pair()).collect(),
            _ => return Err(CommandError::InvalidParams("Supply both `class_a` and `class_b`, or neither.".into())),
        };
        let pairs: Vec<PairRequest> = pairs
            .into_iter()
            .map(|(class_a, class_b)| PairRequest { class_a, class_b, required_nm: limits.get(&(class_a, class_b)).copied() })
            .collect();
        view.measure_surface_paths(&pairs, request.layer)
    }
}

impl Session {
    /// `creepage.measure_surface_paths`: the shared project measurement with the session revision.
    pub(crate) fn measure_surface_paths(&self, params: &Value) -> Result<Value, CommandError> {
        let report = self.open_project()?.measure_surface_paths(params)?;
        Ok(json!({"revision": self.revision(), "surface_paths": report}))
    }
}

#[cfg(test)]
mod tests;
