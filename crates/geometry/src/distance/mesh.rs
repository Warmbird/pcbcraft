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
        if squared < self.squared {
            self.squared = squared;
            self.pair = [a, b];
        }
    }

    fn scan(&mut self, first: Triangle, second: Triangle) {
        for p in first {
            if let Some(q) = point_in_triangle_xy(p, second) {
                self.consider(p, q);
                return;
            }
        }
        for q in second {
            if let Some(p) = point_in_triangle_xy(q, first) {
                self.consider(p, q);
                return;
            }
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
            if best.squared == 0. {
                break 'pairs;
            }
        }
    }
    let [on_subject_nm, on_reference_nm] = best.pair.map(|p| p.map(|v| v.round() as i64));
    Ok(Measurement { distance_nm: best.squared.sqrt().round() as i64, on_subject_nm, on_reference_nm })
}
