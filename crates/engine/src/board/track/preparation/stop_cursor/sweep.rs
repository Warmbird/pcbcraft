//! Continuous clearance checks between prepared Stop poses.
use super::*;
use crate::board::{clearance::Object, track::drag_source, work::yield_unit};
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

pub(super) struct Sweep(Pin<Box<dyn Future<Output = Result<(), CommandError>> + Send>>);

impl Sweep {
    /// Keep the current span and obstacle across worker batches.
    pub(super) fn new(query: Arc<ClearanceQuery>, from: Vec<replacements::Replacement>, to: Vec<replacements::Replacement>) -> Self {
        Self(Box::pin(async move { check(&query, &from, &to).await }))
    }

    /// Test at most one suspension boundary for each unit of budget.
    pub(super) fn step(&mut self, budget: usize) -> Option<Result<(), CommandError>> {
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if let Poll::Ready(result) = self.0.as_mut().poll(&mut cx) {
                return Some(result);
            }
        }
        None
    }
}

/// Check the continuous deformation from the verified pose to the requested pose.
/// Each matched pair of legs moves linearly and stays inside its rounded convex hull.
async fn check(query: &ClearanceQuery, from: &[replacements::Replacement], to: &[replacements::Replacement]) -> Result<(), CommandError> {
    let authority = query.authority();
    let view = authority.view().ok_or_else(|| CommandError::Unavailable("Missing Stop sweep board.".into()))?;
    let outline = view.outline_edges();
    let baseline = authority.rules().values;
    let start: BTreeMap<_, _> = from.iter().map(|p| (p.track, p.points.as_slice())).collect();
    let end: BTreeMap<_, _> = to.iter().map(|p| (p.track, p.points.as_slice())).collect();
    let moved: BTreeSet<_> = start.keys().chain(end.keys()).map(Uuid::to_string).collect();
    for id in start.keys().chain(end.keys().filter(|id| !start.contains_key(id))) {
        yield_unit().await;
        let track = drag_source(view.tracks(), *id)?;
        let original_points = [track.start, track.end];
        let from = start.get(id).copied().unwrap_or(&original_points);
        let to = end.get(id).copied().unwrap_or(&original_points);
        let radius = track.width_nm as f64 / 2.;
        let name = id.to_string();
        let layers = [track.layer];
        let original = Contour::capsule(track.start, track.end, radius);
        let source = query
            .candidates(&original, &layers)?
            .into_iter()
            .map(|i| &query.objects()[i])
            .find(|object| object.name == name)
            .ok_or_else(|| CommandError::Unavailable("Missing Stop sweep source track.".into()))?;
        let rules = authority.class_rules().map_or(baseline, |rules| rules.limits_for(&name, baseline));
        let (from, to, guard) = match_vertices(from, to);
        for (a, b) in from.windows(2).zip(to.windows(2)) {
            yield_unit().await;
            if a == b {
                continue;
            }
            let sweep = hull([a[0], a[1], b[0], b[1]], radius + guard);
            if !outline.allows_copper(&sweep, rules.edge_clearance_nm) {
                return Err(collision("Board Outline".to_owned()));
            }
            if let Some(area) = authority.restricted_area(&sweep, &layers, Restriction::Tracks, &source.intended_nets)? {
                return Err(collision(area));
            }
            for i in query.candidates(&sweep, &layers)? {
                yield_unit().await;
                let obstacle = &query.objects()[i];
                if moved.contains(&obstacle.name) {
                    continue;
                }
                if obstructs(query, source, obstacle, &sweep, [a[0], a[1]], [b[0], b[1]]) {
                    return Err(collision(obstacle.name.clone()));
                }
            }
        }
    }
    Ok(())
}

/// Route a denied interval through the same refinement as a denied landing.
fn collision(blocker: String) -> CommandError {
    CommandError::CopperCollision { blockers: BTreeSet::from([blocker]) }
}

/// Match stored bends when their counts agree. At a topology transition, split
/// both paths at their combined fractional lengths so both shapes are preserved.
/// Rounding split points moves a centerline by at most a nanometer.
fn match_vertices(from: &[Point], to: &[Point]) -> (Vec<Point>, Vec<Point>, f64) {
    if from.len() == to.len() {
        return (from.to_vec(), to.to_vec(), 0.);
    }
    let a = stations(from);
    let b = stations(to);
    let mut stops: Vec<_> = a.iter().chain(&b).copied().collect();
    stops.sort_unstable_by(f64::total_cmp);
    stops.dedup();
    (split_at(from, &a, &stops), split_at(to, &b, &stops), 1.)
}

/// Fractional length at each authored point, including both ends.
fn stations(points: &[Point]) -> Vec<f64> {
    let mut length = 0.;
    let mut out = vec![0.];
    for leg in points.windows(2) {
        length += ((leg[1].x_nm - leg[0].x_nm) as f64).hypot((leg[1].y_nm - leg[0].y_nm) as f64);
        out.push(length);
    }
    if length > 0. {
        for t in &mut out {
            *t /= length;
        }
    }
    out
}

/// Split at the combined stations, keeping authored points and the original path order.
fn split_at(points: &[Point], stations: &[f64], stops: &[f64]) -> Vec<Point> {
    let mut i = 0;
    stops
        .iter()
        .map(|&stop| {
            while i + 1 < points.len() - 1 && stations[i + 1] < stop {
                i += 1;
            }
            let (a, b) = (points[i], points[i + 1]);
            let span = stations[i + 1] - stations[i];
            let t = if span > 0. { (stop - stations[i]) / span } else { 0. };
            Point { x_nm: a.x_nm + ((b.x_nm - a.x_nm) as f64 * t).round() as i64, y_nm: a.y_nm + ((b.y_nm - a.y_nm) as f64 * t).round() as i64 }
        })
        .collect()
}

/// The hull of four leg endpoints encloses every point of their linear motion,
/// including pivots, collinear motion, and legs that collapse or turn over.
fn hull(mut points: [Point; 4], radius: f64) -> Contour {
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
            let mut contour = Contour::quadrilateral([*a, *b, *c, *d]);
            contour.radius = radius;
            contour
        }
        [a, b, c] => {
            let mut contour = Contour::quadrilateral([*a, *b, *c, *c]);
            contour.radius = radius;
            contour
        }
        _ => Contour::capsule(points[0], points[3], radius),
    }
}

/// Apply pair-specific spacing, allowing a positive tight gap already present in
/// the source to open. Continued original contact is checked as a retained joint.
fn obstructs(query: &ClearanceQuery, source: &Object, obstacle: &Object, sweep: &Contour, from: [Point; 2], to: [Point; 2]) -> bool {
    let base = query.obstacle_clearance(&source.intended_nets, obstacle);
    let original = source.contour.gap(&obstacle.contour);
    let opening = !obstacle.mechanical
        && original > f64::MIN_POSITIVE
        && original < query.spacing_to_object(base, &source.contour, &source.layers, obstacle) as f64;
    let blocked = |span: &Contour, required: f64| {
        let floor = if opening { required.min(original) } else { required };
        let gap = span.clearance_gap(&obstacle.contour, span.gap(&obstacle.contour), floor);
        if gap >= floor && gap > 0. {
            return false;
        }
        if !obstacle.mechanical && original <= 0. {
            let [before, after] = [from, to].map(|[a, b]| Contour::capsule(a, b, source.contour.radius));
            if replacements::retains_swept_contact(source, obstacle, span, &before, &after, required) {
                return false;
            }
        }
        true
    };
    if obstacle.mechanical || query.geometry().areas.is_empty() {
        return blocked(sweep, base as f64);
    }
    // Each covered interval must meet its area's minimum (hence the largest on overlaps).
    // Only the complement of their union must meet the inherited minimum.
    let mut covered = Vec::new();
    let span = |start, end| scoped_hull(from, to, sweep.radius, start, end);
    for area in &query.geometry().areas {
        if area.layers.iter().any(|layer| source.layers.contains(layer) && obstacle.layers.contains(layer))
            && area.outline.contains(obstacle.contour.bounds(), area.containment)
            && let Some((start, end)) = scoped_interval(area, from, to, source.contour.radius)
        {
            if blocked(&span(start, end), area.clearance_nm.max(obstacle.local_clearance_nm) as f64) {
                return true;
            }
            covered.push((start, end));
        }
    }
    if covered.is_empty() {
        return blocked(sweep, base as f64);
    }
    covered.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut cursor = 0_f64;
    for (start, end) in covered {
        if cursor < start && blocked(&span(cursor, start), base as f64) {
            return true;
        }
        cursor = cursor.max(end);
    }
    cursor < 1. && blocked(&span(cursor, 1.), base as f64)
}

/// Clip time, not the swept polygon. A capsule's bounds center travels linearly;
/// entire containment requires both endpoints inside the radius-inset rectangle.
fn scoped_interval(area: &crate::board::rule_area::RuleArea, from: [Point; 2], to: [Point; 2], radius: f64) -> Option<(f64, f64)> {
    use crate::board::area_outline::Containment;
    let (mut enter, mut leave) = (0_f64, 1_f64);
    let mut clip = |a: f64, b: f64, lo: f64, hi: f64| {
        if lo > hi || a == b {
            return lo <= a && a <= hi;
        }
        let (u, v) = ((lo - a) / (b - a), (hi - a) / (b - a));
        enter = enter.max(u.min(v));
        leave = leave.min(u.max(v));
        enter <= leave
    };
    let (min, max) = (area.outline.min, area.outline.max);
    for axis in [|p: Point| p.x_nm as f64, |p: Point| p.y_nm as f64] {
        let (lo, hi) = (axis(min), axis(max));
        let (a, b) = (from.map(axis), to.map(axis));
        let inside = match area.containment {
            Containment::Center => clip(a[0].midpoint(a[1]), b[0].midpoint(b[1]), lo, hi),
            Containment::Entire => (0..2).all(|i| clip(a[i], b[i], lo + radius, hi - radius)),
        };
        if !inside {
            return None;
        }
    }
    Some((enter, leave))
}

/// Enclose the fractional endpoints despite rounding them to the board grid.
fn scoped_hull(from: [Point; 2], to: [Point; 2], guard_radius: f64, enter: f64, leave: f64) -> Contour {
    let mut error = 0_f64;
    let mut lerp = |a: i64, b: i64, t: f64| {
        let x = a as f64 + (b - a) as f64 * t;
        error = error.max((x - x.round()).abs());
        x.round() as i64
    };
    let mut at = |t| [0, 1].map(|i: usize| Point { x_nm: lerp(from[i].x_nm, to[i].x_nm, t), y_nm: lerp(from[i].y_nm, to[i].y_nm, t) });
    let [a, b] = at(enter);
    let [c, d] = at(leave);
    hull([a, b, c, d], guard_radius + error * std::f64::consts::SQRT_2)
}
