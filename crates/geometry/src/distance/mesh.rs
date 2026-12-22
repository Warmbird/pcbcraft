//! Triangle features plus a containment test. Never promote a tessellation to an analytic body.
use super::{ErrorCode, GeometryError, Measurement, Result, substrate::BoardMesh};

type Point = [f64; 3];
type Triangle = [Point; 3];

fn sub(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| a[i] - b[i])
}
fn along(a: Point, v: Point, t: f64) -> Point {
    std::array::from_fn(|i| a[i] + t * v[i])
}
fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: Point, b: Point) -> Point {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm2(v: Point) -> f64 {
    dot(v, v)
}
fn edges([a, b, c]: Triangle) -> [(Point, Point); 3] {
    [(a, b), (b, c), (c, a)]
}
fn normal([a, b, c]: Triangle) -> Point {
    cross(sub(b, a), sub(c, a))
}
fn over(p: Point, face: Triangle, n: Point) -> bool {
    edges(face).into_iter().all(|(a, b)| dot(n, cross(sub(b, a), sub(p, a))) >= 0.)
}

struct Best {
    squared: f64,
    pair: [Point; 2],
}

impl Best {
    fn consider(&mut self, a: Point, b: Point, reverse: bool) {
        let squared = norm2(sub(a, b));
        if squared < self.squared {
            self.squared = squared;
            self.pair = if reverse { [b, a] } else { [a, b] };
        }
    }

    // Both directions cover vertex/face, endpoint/edge and edge/face piercing.
    // For two interior edge points solve the common perpendicular once only.
    fn scan(&mut self, triangle: Triangle, face: Triangle, reverse: bool) {
        let n = normal(face);
        for (p, q) in edges(triangle) {
            let u = sub(q, p);
            let h = dot(sub(face[0], p), n);
            let t = h / dot(u, n);
            if (0.0..=1.0).contains(&t) {
                let x = along(p, u, t);
                if over(x, face, n) {
                    self.consider(x, x, reverse);
                    return;
                }
            }
            if over(p, face, n) {
                self.consider(p, along(p, n, h / norm2(n)), reverse);
            }
            for (a, b) in edges(face) {
                let v = sub(b, a);
                let w = sub(p, a);
                self.consider(p, along(a, v, (dot(w, v) / norm2(v)).clamp(0., 1.)), reverse);
                if !reverse {
                    let axis = cross(u, v);
                    let d = norm2(axis);
                    if d > 0. {
                        let s = dot(cross(v, w), axis) / d;
                        let t = dot(cross(u, w), axis) / d;
                        if (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t) {
                            self.consider(along(p, u, s), along(a, v, t), false);
                        }
                    }
                }
            }
        }
    }
}

// Adjacent faces can have distinct vertex indices at the same position. A sheet
// boundary or flipped face leaves an uncancelled directed edge after welding.
fn is_closed_oriented(mesh: &BoardMesh) -> bool {
    let mut boundary = std::collections::BTreeMap::new();
    for indices in &mesh.triangles {
        let [a, b, c] = indices.map(|i| mesh.positions_nm[i as usize]);
        for (u, v) in [(a, b), (b, c), (c, a)] {
            let edge = (u.min(v), u.max(v));
            let count = boundary.entry(edge).or_insert(0_i32);
            *count += if u < v { 1 } else { -1 };
            if *count == 0 {
                boundary.remove(&edge);
            }
        }
    }
    boundary.is_empty()
}

// Signed solid angle: opposite-oriented cavity walls cancel the outer shell.
// Only used for separated boundaries, where a complete shell may be nested.
fn inside(p: Point, faces: &[Triangle]) -> bool {
    let mut angle = 0.;
    for face in faces {
        let [a, b, c] = face.map(|v| sub(v, p));
        let [x, y, z] = [a, b, c].map(|v| norm2(v).sqrt());
        angle += 2. * dot(a, cross(b, c)).atan2(x * y * z + dot(a, b) * z + dot(b, c) * x + dot(c, a) * y);
    }
    angle.abs() > std::f64::consts::TAU
}

fn triangles(mesh: &BoardMesh) -> Result<Vec<Triangle>> {
    mesh.triangles
        .iter()
        .map(|indices| {
            let face = indices.map(|i| mesh.positions_nm[i as usize].map(|x| x as f64));
            if norm2(normal(face)) == 0. {
                return Err(GeometryError::new(ErrorCode::OperationFailed, "degenerate distance triangle"));
            }
            Ok(face)
        })
        .collect()
}

pub(super) fn estimate(subject: &BoardMesh, reference: &BoardMesh) -> Result<Measurement> {
    let pairs = subject.triangles.len().saturating_mul(reference.triangles.len());
    if pairs == 0 {
        return Err(GeometryError::new(ErrorCode::OperationFailed, "empty distance mesh"));
    }
    if pairs > 2_000_000 {
        return Err(GeometryError::size_limit(ErrorCode::OperationFailed, "distance triangle pair limit exceeded"));
    }
    let (a, b) = (triangles(subject)?, triangles(reference)?);
    let mut best = Best { squared: f64::INFINITY, pair: [[0.; 3]; 2] };
    'pairs: for &first in &a {
        for &second in &b {
            best.scan(first, second, false);
            best.scan(second, first, true);
            if best.squared == 0. {
                break 'pairs;
            }
        }
    }
    if best.squared > 0. {
        // One sample per triangle also covers disconnected shells.
        for (source, target, mesh) in [(&a, &b, reference), (&b, &a, subject)] {
            if !is_closed_oriented(mesh) {
                continue;
            }
            if let Some(p) = source.iter().map(|t| t[0]).find(|&p| inside(p, target)) {
                best.consider(p, p, false);
                break;
            }
        }
    }
    let [on_subject_nm, on_reference_nm] = best.pair.map(|p| p.map(|v| v.round() as i64));
    Ok(Measurement { distance_nm: best.squared.sqrt().round() as i64, on_subject_nm, on_reference_nm })
}

fn cross2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn dist2_xy(a: Point, b: Point) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy
}

fn closest_on_segment_xy(p: Point, a: Point, b: Point) -> Point {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0. { ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2 } else { 0. }.clamp(0., 1.);
    along(a, sub(b, a), t)
}

fn point_in_triangle_xy(p: Point, tri: Triangle) -> Option<Point> {
    let [t0, t1, t2] = tri;
    let area2 = cross2([t1[0] - t0[0], t1[1] - t0[1]], [t2[0] - t0[0], t2[1] - t0[1]]);
    if area2 == 0. {
        return None;
    }
    let w0 = cross2([t2[0] - t1[0], t2[1] - t1[1]], [p[0] - t1[0], p[1] - t1[1]]);
    let w1 = cross2([t0[0] - t2[0], t0[1] - t2[1]], [p[0] - t2[0], p[1] - t2[1]]);
    let w2 = cross2([t1[0] - t0[0], t1[1] - t0[1]], [p[0] - t0[0], p[1] - t0[1]]);
    let inside = if area2 > 0. { w0 >= 0. && w1 >= 0. && w2 >= 0. } else { w0 <= 0. && w1 <= 0. && w2 <= 0. };
    if !inside {
        return None;
    }
    let z = (w0 * t0[2] + w1 * t1[2] + w2 * t2[2]) / area2;
    Some([p[0], p[1], z])
}

struct BestHorizontal {
    squared: f64,
    pair: [Point; 2],
}

impl BestHorizontal {
    fn consider(&mut self, a: Point, b: Point) {
        let squared = dist2_xy(a, b);
        let dz = (a[2] - b[2]).abs();
        let best_dz = (self.pair[0][2] - self.pair[1][2]).abs();
        if squared < self.squared - 1e-6 || ((squared - self.squared).abs() <= 1e-6 && dz < best_dz) {
            self.squared = squared;
            self.pair = [a, b];
        }
    }

    fn scan(&mut self, first: Triangle, second: Triangle) {
        let mut hit = false;
        for p in first {
            if let Some(q) = point_in_triangle_xy(p, second) {
                self.consider(p, q);
                hit = true;
            }
        }
        for q in second {
            if let Some(p) = point_in_triangle_xy(q, first) {
                self.consider(p, q);
                hit = true;
            }
        }
        if hit {
            return;
        }
        for (a, b) in edges(first) {
            let u = [b[0] - a[0], b[1] - a[1]];
            for (c, d) in edges(second) {
                let v = [d[0] - c[0], d[1] - c[1]];
                let denom = cross2(u, v);
                if denom != 0. {
                    let ac = [c[0] - a[0], c[1] - a[1]];
                    let s = cross2(ac, v) / denom;
                    let t = cross2(ac, u) / denom;
                    if (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t) {
                        self.consider(along(a, sub(b, a), s), along(c, sub(d, c), t));
                        return;
                    }
                }
                self.consider(a, closest_on_segment_xy(a, c, d));
                self.consider(b, closest_on_segment_xy(b, c, d));
                self.consider(closest_on_segment_xy(c, a, b), c);
                self.consider(closest_on_segment_xy(d, a, b), d);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct SlabSample {
    diff: [f64; 2],
    a: Point,
    b: Point,
}

fn z_bounds(tri: Triangle) -> (f64, f64) {
    let min = tri[0][2].min(tri[1][2]).min(tri[2][2]);
    let max = tri[0][2].max(tri[1][2]).max(tri[2][2]);
    (min, max)
}

fn lerp_point(p: Point, q: Point, t: f64) -> Point {
    [p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1]), p[2] + t * (q[2] - p[2])]
}

fn convex_hull_2d(samples: &mut [SlabSample]) -> Vec<SlabSample> {
    if samples.len() <= 1 {
        return samples.to_vec();
    }
    samples.sort_by(|u, v| {
        u.diff[0]
            .total_cmp(&v.diff[0])
            .then_with(|| u.diff[1].total_cmp(&v.diff[1]))
            .then_with(|| (u.a[2] - u.b[2]).abs().total_cmp(&(v.a[2] - v.b[2]).abs()))
    });
    let mut unique: Vec<SlabSample> = Vec::with_capacity(samples.len());
    for &p in samples.iter() {
        if unique.last().is_some_and(|prev| prev.diff == p.diff) {
            continue;
        }
        unique.push(p);
    }
    if unique.len() <= 2 {
        return unique;
    }
    let mut lower: Vec<SlabSample> = Vec::with_capacity(unique.len());
    for &p in &unique {
        while lower.len() >= 2 {
            let o = lower[lower.len() - 2].diff;
            let a = lower[lower.len() - 1].diff;
            if cross2([a[0] - o[0], a[1] - o[1]], [p.diff[0] - o[0], p.diff[1] - o[1]]) <= 0. {
                lower.pop();
            } else {
                break;
            }
        }
        lower.push(p);
    }
    let mut upper: Vec<SlabSample> = Vec::with_capacity(unique.len());
    for &p in unique.iter().rev() {
        while upper.len() >= 2 {
            let o = upper[upper.len() - 2].diff;
            let a = upper[upper.len() - 1].diff;
            if cross2([a[0] - o[0], a[1] - o[1]], [p.diff[0] - o[0], p.diff[1] - o[1]]) <= 0. {
                upper.pop();
            } else {
                break;
            }
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn collect_slab_samples(verts: &[(f64, [f64; 2], Point, Point); 9], v: f64) -> Vec<SlabSample> {
    let mut samples = Vec::with_capacity(45);
    for &(dz, diff, a, b) in verts {
        if (-v..=v).contains(&dz) {
            samples.push(SlabSample { diff, a, b });
        }
    }
    for &(dz_u, _, a_u, b_u) in verts {
        if dz_u < -v {
            for &(dz_w, _, a_w, b_w) in verts {
                if dz_w >= -v {
                    let t = (-v - dz_u) / (dz_w - dz_u);
                    let a = lerp_point(a_u, a_w, t);
                    let b = lerp_point(b_u, b_w, t);
                    samples.push(SlabSample { diff: [a[0] - b[0], a[1] - b[1]], a, b });
                }
            }
        }
        if dz_u <= v {
            for &(dz_w, _, a_w, b_w) in verts {
                if dz_w > v {
                    let t = (v - dz_u) / (dz_w - dz_u);
                    let a = lerp_point(a_u, a_w, t);
                    let b = lerp_point(b_u, b_w, t);
                    samples.push(SlabSample { diff: [a[0] - b[0], a[1] - b[1]], a, b });
                }
            }
        }
    }
    samples
}

fn best_from_slab_samples(samples: &mut [SlabSample]) -> BestHorizontal {
    let mut local = BestHorizontal { squared: f64::INFINITY, pair: [[0.; 3]; 2] };
    if samples.is_empty() {
        return local;
    }
    let hull = convex_hull_2d(samples);
    match hull.as_slice() {
        [] => {}
        [p] => local.consider(p.a, p.b),
        [p, q] => {
            let dx = q.diff[0] - p.diff[0];
            let dy = q.diff[1] - p.diff[1];
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0. { (-(p.diff[0] * dx + p.diff[1] * dy) / len2).clamp(0., 1.) } else { 0. };
            local.consider(lerp_point(p.a, q.a, t), lerp_point(p.b, q.b, t));
        }
        poly => {
            let origin_inside = (0..poly.len()).all(|i| {
                let u = poly[i].diff;
                let w = poly[(i + 1) % poly.len()].diff;
                cross2([w[0] - u[0], w[1] - u[1]], [-u[0], -u[1]]) >= 0.
            });
            if origin_inside {
                let h0 = poly[0];
                for k in 1..(poly.len() - 1) {
                    let h1 = poly[k];
                    let h2 = poly[k + 1];
                    let area2 = cross2([h1.diff[0] - h0.diff[0], h1.diff[1] - h0.diff[1]], [h2.diff[0] - h0.diff[0], h2.diff[1] - h0.diff[1]]);
                    if area2 <= 0. {
                        continue;
                    }
                    let w0 = cross2([h2.diff[0] - h1.diff[0], h2.diff[1] - h1.diff[1]], [-h1.diff[0], -h1.diff[1]]);
                    let w1 = cross2([h0.diff[0] - h2.diff[0], h0.diff[1] - h2.diff[1]], [-h2.diff[0], -h2.diff[1]]);
                    let w2 = cross2([h1.diff[0] - h0.diff[0], h1.diff[1] - h0.diff[1]], [-h0.diff[0], -h0.diff[1]]);
                    if w0 >= -1e-9 * area2 && w1 >= -1e-9 * area2 && w2 >= -1e-9 * area2 {
                        let l0 = (w0 / area2).clamp(0., 1.);
                        let l1 = (w1 / area2).clamp(0., 1.);
                        let l2 = (w2 / area2).clamp(0., 1.);
                        let sum = l0 + l1 + l2;
                        if sum > 0. {
                            let (l0, l1, l2) = (l0 / sum, l1 / sum, l2 / sum);
                            let a = std::array::from_fn(|i| l0 * h0.a[i] + l1 * h1.a[i] + l2 * h2.a[i]);
                            let b = std::array::from_fn(|i| l0 * h0.b[i] + l1 * h1.b[i] + l2 * h2.b[i]);
                            local.consider(a, b);
                        }
                    }
                }
            }
            if local.squared > 1e-6 {
                for i in 0..poly.len() {
                    let p = poly[i];
                    let q = poly[(i + 1) % poly.len()];
                    let dx = q.diff[0] - p.diff[0];
                    let dy = q.diff[1] - p.diff[1];
                    let len2 = dx * dx + dy * dy;
                    let t = if len2 > 0. { (-(p.diff[0] * dx + p.diff[1] * dy) / len2).clamp(0., 1.) } else { 0. };
                    local.consider(lerp_point(p.a, q.a, t), lerp_point(p.b, q.b, t));
                }
            }
        }
    }
    local
}

/// When a closed-slab minimum `(a0, b0)` lies on the excluded `|dz| = v` boundary while
/// strictly violating `min_clearance`, interpolate toward an interior sample on the same
/// triangle pair so the returned witness strictly satisfies `|dz| < v` and `dist_xy < min_clearance`.
fn nudge_into_vertical_band(a0: Point, b0: Point, samples: &[SlabSample], v: f64, min_clearance: f64) -> Option<(Point, Point)> {
    let dz0 = a0[2] - b0[2];
    let u = [a0[0] - b0[0], a0[1] - b0[1]];
    let u2 = u[0] * u[0] + u[1] * u[1];
    let h2 = min_clearance * min_clearance;
    let mut best_choice: Option<(f64, Point, Point)> = None;
    for &s in samples {
        let dz_s = s.a[2] - s.b[2];
        let inward = if dz0 < 0. { dz_s > -v + 1e-6 } else { dz_s < v - 1e-6 };
        if !inward {
            continue;
        }
        let w = [s.diff[0] - u[0], s.diff[1] - u[1]];
        let a_coeff = w[0] * w[0] + w[1] * w[1];
        let b_coeff = u[0] * w[0] + u[1] * w[1];
        let c_coeff = u2 - h2;
        let end2 = s.diff[0] * s.diff[0] + s.diff[1] * s.diff[1];
        let t_limit = if a_coeff <= 1e-12 || end2 < h2 {
            1.0
        } else {
            let disc = (b_coeff * b_coeff - a_coeff * c_coeff).max(0.0);
            ((-b_coeff + disc.sqrt()) / a_coeff).clamp(0.0, 1.0)
        };
        if t_limit <= 0.0 {
            continue;
        }
        let delta_z = (dz_s - dz0).abs();
        let score = t_limit * delta_z;
        let t_z_min = if delta_z > 0.0 { 1.5 / delta_z } else { 0.5 };
        let t_hi = if dz_s.abs() >= v - 0.5 { (0.9 * t_limit).min(0.5) } else { 0.9 * t_limit };
        let t = (0.5 * t_limit).max(t_z_min.min(t_hi));
        let a = lerp_point(a0, s.a, t);
        let b = lerp_point(b0, s.b, t);
        if best_choice.is_none_or(|(best_score, _, _)| score > best_score) {
            best_choice = Some((score, a, b));
        }
    }
    best_choice.map(|(_, a, b)| (a, b))
}

impl BestHorizontal {
    /// Exact minimum XY distance between `first` and `second` restricted to point pairs with
    /// `|p.z - q.z| <= v`, computed via the 2D XY projection of `(first - second) ∩ {|z| <= v}`.
    /// When `min_clearance` is provided and `v > 0`, a violating witness whose limiting minimum
    /// lies only on the excluded `|dz| = v` boundary is moved into the open band `|dz| < v`.
    fn scan_within_vertical_gap(&mut self, first: Triangle, second: Triangle, v: f64, min_clearance: Option<f64>) {
        let mut verts = [(0.0_f64, [0.0_f64; 2], [0.0_f64; 3], [0.0_f64; 3]); 9];
        let mut idx = 0;
        for a in first {
            for b in second {
                verts[idx] = (a[2] - b[2], [a[0] - b[0], a[1] - b[1]], a, b);
                idx += 1;
            }
        }
        let mut samples = collect_slab_samples(&verts, v);
        let local = best_from_slab_samples(&mut samples);
        if !local.squared.is_finite() {
            return;
        }
        let [a0, b0] = local.pair;
        if let Some(h) = min_clearance
            && v > 0.0
            && (a0[2] - b0[2]).abs() >= v - 0.5
        {
            if h > 0.0 && local.squared < h * h {
                if let Some((a, b)) = nudge_into_vertical_band(a0, b0, &samples, v, h) {
                    self.consider(a, b);
                    return;
                }
            } else if h == 0.0 && local.squared <= 1e-6 {
                let mut inner_samples = collect_slab_samples(&verts, (v - 1.0).max(0.0));
                let inner = best_from_slab_samples(&mut inner_samples);
                if inner.squared.is_finite() {
                    self.consider(inner.pair[0], inner.pair[1]);
                }
                return;
            }
        }
        self.consider(a0, b0);
    }
}

/// Rounding allowance on a barycentric weight: 0.0001 nm across a 100 mm face.
const WEIGHT_EPS: f64 = 1e-12;

/// Twice the signed area of the XY projection; zero for a vertical face.
fn area2_xy([a, b, c]: Triangle) -> f64 {
    cross2([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]])
}

/// Barycentric weights of `p` in the XY projection of `face`, a non-vertical face.
fn weights_xy(p: Point, face: Triangle, area2: f64) -> Point {
    std::array::from_fn(|i| {
        let (a, b) = (face[(i + 1) % 3], face[(i + 2) % 3]);
        cross2([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]) / area2
    })
}

/// The smallest `|dz|` between faces whose XY projections overlap, over all scanned pairs.
struct VerticalGap {
    gap: f64,
    pair: [Point; 2],
    /// Overlap polygon of the current pair: a point on the clipped face and its weights on the other.
    corners: Vec<(Point, Point)>,
    clipped: Vec<(Point, Point)>,
}

impl VerticalGap {
    fn new() -> Self {
        Self { gap: f64::INFINITY, pair: [[0.; 3]; 2], corners: Vec::new(), clipped: Vec::new() }
    }

    fn found(&self) -> bool {
        self.gap.is_finite()
    }

    /// Clip one projection by the other. `dz` is linear over the overlap polygon, so its extremes
    /// are at the corners, and `|dz|` is smallest at a corner or zero where the sign changes.
    /// Two vertical faces are skipped: in a closed mesh the ends of every vertical line through
    /// the solid lie on a non-vertical face. Only gaps that stay below `limit` once rounded count.
    fn scan(&mut self, first: Triangle, second: Triangle, limit: f64) {
        let (first_area, second_area) = (area2_xy(first), area2_xy(second));
        let (face, onto, area2, reverse) = if second_area != 0. {
            (first, second, second_area, false)
        } else if first_area != 0. {
            (second, first, first_area, true)
        } else {
            return;
        };
        self.corners.clear();
        self.corners.extend(face.map(|p| (p, weights_xy(p, onto, area2))));
        for side in 0..3 {
            self.clipped.clear();
            let Some(&(mut from)) = self.corners.last() else { return };
            for &to in &self.corners {
                let (u, w) = (from.1[side], to.1[side]);
                if (u < -WEIGHT_EPS) != (w < -WEIGHT_EPS) {
                    let t = (u / (u - w)).clamp(0., 1.);
                    self.clipped.push((lerp_point(from.0, to.0, t), lerp_point(from.1, to.1, t)));
                }
                if w >= -WEIGHT_EPS {
                    self.clipped.push(to);
                }
                from = to;
            }
            std::mem::swap(&mut self.corners, &mut self.clipped);
        }
        let mut low = (f64::INFINITY, [[0.; 3]; 2]);
        let mut high = (f64::NEG_INFINITY, [[0.; 3]; 2]);
        for &(p, weights) in &self.corners {
            let weights = weights.map(|w| w.max(0.));
            let z = dot(weights, onto.map(|q| q[2])) / weights.iter().sum::<f64>();
            let (dz, pair) = (p[2] - z, [p, [p[0], p[1], z]]);
            if dz < low.0 {
                low = (dz, pair);
            }
            if dz > high.0 {
                high = (dz, pair);
            }
        }
        if !low.0.is_finite() {
            return;
        }
        let (gap, mut pair) = if low.0 < 0. && high.0 > 0. {
            let p = lerp_point(low.1[0], high.1[0], low.0 / (low.0 - high.0));
            (0., [p, p])
        } else if low.0 >= 0. {
            low
        } else {
            (-high.0, high.1)
        };
        if gap < self.gap && (pair[0][2].round() - pair[1][2].round()).abs() < limit {
            if reverse {
                pair.swap(0, 1);
            }
            self.gap = gap;
            self.pair = pair;
        }
    }
}

pub(super) fn estimate_horizontal(subject: &BoardMesh, reference: &BoardMesh) -> Result<Measurement> {
    let pairs = subject.triangles.len().saturating_mul(reference.triangles.len());
    if pairs == 0 {
        return Err(GeometryError::new(ErrorCode::OperationFailed, "empty distance mesh"));
    }
    if pairs > 2_000_000 {
        return Err(GeometryError::size_limit(ErrorCode::OperationFailed, "distance triangle pair limit exceeded"));
    }
    let (a, b) = (triangles(subject)?, triangles(reference)?);
    let mut best = BestHorizontal { squared: f64::INFINITY, pair: [[0.; 3]; 2] };
    'pairs: for &first in &a {
        for &second in &b {
            best.scan(first, second);
            if best.squared == 0. && (best.pair[0][2] - best.pair[1][2]).abs() == 0. {
                break 'pairs;
            }
        }
    }
    let [on_subject_nm, on_reference_nm] = best.pair.map(|p| p.map(|v| v.round() as i64));
    Ok(Measurement { distance_nm: best.squared.sqrt().round() as i64, on_subject_nm, on_reference_nm })
}

/// Bodies that overlap in plan view inside the band are 0 apart horizontally; the returned points
/// are then where the vertical gap between them is smallest.
pub(super) fn estimate_horizontal_within_vertical_gap(
    subject: &BoardMesh,
    reference: &BoardMesh,
    vertical_gap_nm: i64,
    min_clearance_nm: Option<i64>,
) -> Result<Option<Measurement>> {
    let pairs = subject.triangles.len().saturating_mul(reference.triangles.len());
    if pairs == 0 {
        return Err(GeometryError::new(ErrorCode::OperationFailed, "empty distance mesh"));
    }
    if pairs > 2_000_000 {
        return Err(GeometryError::size_limit(ErrorCode::OperationFailed, "distance triangle pair limit exceeded"));
    }
    let (a, b) = (triangles(subject)?, triangles(reference)?);
    let a_z: Vec<(f64, f64)> = a.iter().map(|&t| z_bounds(t)).collect();
    let b_z: Vec<(f64, f64)> = b.iter().map(|&t| z_bounds(t)).collect();
    let v = vertical_gap_nm as f64;
    let min_clearance = min_clearance_nm.map(|h| h as f64);
    let mut best = BestHorizontal { squared: f64::INFINITY, pair: [[0.; 3]; 2] };
    let mut overlap = VerticalGap::new();
    'pairs: for (&first, &(z1_min, z1_max)) in a.iter().zip(&a_z) {
        for (&second, &(z2_min, z2_max)) in b.iter().zip(&b_z) {
            let z_gap = (z1_min.max(z2_min) - z1_max.min(z2_max)).max(0.);
            if vertical_gap_nm > 0 {
                if z_gap >= v {
                    continue;
                }
            } else if z_gap > 0. {
                continue;
            }
            // A zero band only admits contact, so it has no gap to minimise.
            if vertical_gap_nm > 0 && z_gap < overlap.gap {
                overlap.scan(first, second, v);
                if overlap.gap == 0. {
                    break 'pairs;
                }
            }
            if overlap.found() {
                continue;
            }
            if (vertical_gap_nm > 0 && (z1_max - z2_min) < v && (z2_max - z1_min) < v)
                || (vertical_gap_nm == 0 && z1_min == z1_max && z2_min == z2_max && z1_min == z2_min)
            {
                best.scan(first, second);
            } else {
                best.scan_within_vertical_gap(first, second, v, min_clearance);
            }
            if best.squared == 0. && (best.pair[0][2] - best.pair[1][2]).abs() == 0. {
                break 'pairs;
            }
        }
    }
    if overlap.found() {
        best = BestHorizontal { squared: 0., pair: overlap.pair };
    }
    if !best.squared.is_finite() {
        return Ok(None);
    }
    let [on_subject_nm, on_reference_nm] = best.pair.map(|p| p.map(|v| v.round() as i64));
    Ok(Some(Measurement { distance_nm: best.squared.sqrt().round() as i64, on_subject_nm, on_reference_nm }))
}
