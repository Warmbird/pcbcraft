//! Minimum distance in the common board frame. Bodies are already placed, e.g. by
//! [`crate::StepRead::placed_bodies`] followed by [`Body::transformed`]. No file IO or mutation.
//! Only construction-proven rectangular stock gets an analytic result. A mesh estimate is
//! **not** evidence of clearance, even when the measured gap exceeds the chord tolerance.

use crate::{Body, BoundingBox, ErrorCode, GeometryError, MAX_LENGTH_NM, Result, Transform, substrate};

mod mesh;

/// Stable occurrence IDs belong to the caller, not the (possibly repeated) STEP product name.
#[derive(Clone, Copy, Debug)]
pub enum Geometry<'a> {
    Placed(&'a Body),
    Missing,
    /// For example, an incomplete STEP read with refused solids.
    Unsupported,
}

/// A closest pair, rounded to board nanometres. Intersecting solids have zero distance
/// and a shared point. The distance is not a signed penetration depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measurement {
    pub distance_nm: i64,
    pub on_subject_nm: [i64; 3],
    pub on_reference_nm: [i64; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Separated,
    Touching,
    Penetrating,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distance {
    Analytic(Measurement, Relation),
    /// Rounded mesh geometry; contact and penetration are not certified.
    Approximate(Measurement),
    Missing,
    Unsupported,
}

/// Compare a board and its bound or unbound occurrences against the same reference, in
/// input order. Include unbound placements as `Missing`; do not omit incomplete geometry.
/// Each result retains both caller identities and its own error, even if a sibling failed.
pub fn against_reference<'a, Id: Copy>(
    subjects: impl IntoIterator<Item = (Id, Geometry<'a>)>,
    (reference_id, reference): (Id, Geometry<'a>),
) -> impl Iterator<Item = (Id, Id, Result<Distance>)> {
    subjects.into_iter().map(move |(id, subject)| (id, reference_id, minimum(subject, reference)))
}

/// Compare two placed bodies in 3D. Missing takes precedence over unsupported.
///
/// # Errors
/// Returns the kernel error for unavailable tessellation or an operation failure for
/// empty or degenerate meshes. Exceeding the 2,000,000 triangle-pair budget returns
/// [`ErrorCode::OperationFailed`] with [`GeometryError::is_size_limit`] set. No partial result.
pub fn minimum(subject: Geometry<'_>, reference: Geometry<'_>) -> Result<Distance> {
    use Geometry::*;
    match (subject, reference) {
        (Missing, _) | (_, Missing) => Ok(Distance::Missing),
        (Unsupported, _) | (_, Unsupported) => Ok(Distance::Unsupported),
        (Placed(a), Placed(b)) => match (a.block, b.block) {
            (Some(a), Some(b)) => Ok(blocks(a, b)),
            _ => {
                let a = substrate::tessellate(a, 10_000)?;
                let b = substrate::tessellate(b, 10_000)?;
                mesh::estimate(&a, &b).map(Distance::Approximate)
            }
        },
    }
}

/// Compare two placed bodies horizontally (projected onto the board XY plane, i.e. an infinite
/// vertical check that ignores Z separation). Missing takes precedence over unsupported.
///
/// The returned witness points keep each body's actual Z coordinate in the board/1 frame while
/// `distance_nm` is the horizontal XY separation. Only construction-proven rectangular stock gets
/// an analytic result; tessellated bodies always return [`Distance::Approximate`].
///
/// # Errors
/// Returns the kernel error for unavailable tessellation or an operation failure for
/// empty or degenerate meshes. Exceeding the 2,000,000 triangle-pair budget returns
/// [`ErrorCode::OperationFailed`] with [`GeometryError::is_size_limit`] set. No partial result.
pub fn horizontal_minimum(subject: Geometry<'_>, reference: Geometry<'_>) -> Result<Distance> {
    use Geometry::*;
    match (subject, reference) {
        (Missing, _) | (_, Missing) => Ok(Distance::Missing),
        (Unsupported, _) | (_, Unsupported) => Ok(Distance::Unsupported),
        (Placed(a), Placed(b)) => match (a.block, b.block) {
            (Some(a), Some(b)) => Ok(blocks_horizontal(a, b)),
            _ => {
                let a = substrate::tessellate(a, 10_000)?;
                let b = substrate::tessellate(b, 10_000)?;
                mesh::estimate_horizontal(&a, &b).map(Distance::Approximate)
            }
        },
    }
}

/// Compare two placed bodies horizontally (in the board XY plane), considering only feature pairs
/// whose vertical (Z) separation is less than `vertical_gap_nm` (or touching/overlapping in Z when
/// `vertical_gap_nm == 0`).
///
/// Returns `Ok(None)` when both bodies are present and every pair of features is vertically
/// separated by at least `vertical_gap_nm` (strictly separated when `vertical_gap_nm == 0`).
/// When tessellated bodies overlap in plan view inside a positive band, the distance is 0 and the
/// points are where the vertical gap between the overlapping features is smallest.
/// Missing takes precedence over unsupported.
///
/// # Errors
/// Returns [`ErrorCode::InvalidParams`] if `vertical_gap_nm` is negative, the kernel error for
/// unavailable tessellation, or an operation failure for empty/degenerate meshes or exceeding the
/// 2,000,000 triangle-pair budget.
pub fn horizontal_minimum_within_vertical_gap(subject: Geometry<'_>, reference: Geometry<'_>, vertical_gap_nm: i64) -> Result<Option<Distance>> {
    horizontal_within_vertical_gap(subject, reference, vertical_gap_nm, None)
}

/// Like [`horizontal_minimum_within_vertical_gap`], but when a tessellated violation's limiting
/// minimum lies only on the excluded `|dz| = vertical_gap_nm` boundary, selects an interior
/// violating witness strictly inside `|dz| < vertical_gap_nm` and below `min_clearance_nm`.
pub fn horizontal_clearance_within_vertical_gap(
    subject: Geometry<'_>,
    reference: Geometry<'_>,
    min_clearance_nm: i64,
    vertical_gap_nm: i64,
) -> Result<Option<Distance>> {
    if min_clearance_nm < 0 {
        return Err(GeometryError::new(ErrorCode::InvalidParams, "min_clearance_nm must be non-negative"));
    }
    horizontal_within_vertical_gap(subject, reference, vertical_gap_nm, Some(min_clearance_nm))
}

fn horizontal_within_vertical_gap(
    subject: Geometry<'_>,
    reference: Geometry<'_>,
    vertical_gap_nm: i64,
    min_clearance_nm: Option<i64>,
) -> Result<Option<Distance>> {
    use Geometry::*;
    if vertical_gap_nm < 0 {
        return Err(GeometryError::new(ErrorCode::InvalidParams, "vertical_gap_nm must be non-negative"));
    }
    match (subject, reference) {
        (Missing, _) | (_, Missing) => Ok(Some(Distance::Missing)),
        (Unsupported, _) | (_, Unsupported) => Ok(Some(Distance::Unsupported)),
        (Placed(a), Placed(b)) => match (a.block, b.block) {
            (Some(a), Some(b)) => {
                let v_gap = self::vertical_gap_nm(&a, &b);
                let vertically_clear =
                    if vertical_gap_nm > 0 { v_gap >= vertical_gap_nm } else { a.max_nm[2] < b.min_nm[2] || b.max_nm[2] < a.min_nm[2] };
                if vertically_clear { Ok(None) } else { Ok(Some(blocks_horizontal(a, b))) }
            }
            _ => {
                let a = substrate::tessellate(a, 10_000)?;
                let b = substrate::tessellate(b, 10_000)?;
                mesh::estimate_horizontal_within_vertical_gap(&a, &b, vertical_gap_nm, min_clearance_nm).map(|m| m.map(Distance::Approximate))
            }
        },
    }
}

/// Exact vertical (Z) separation between two axis-aligned boxes in board nanometres.
/// Returns `0` when the Z intervals touch or overlap.
pub fn vertical_gap_nm(a: &BoundingBox, b: &BoundingBox) -> i64 {
    let low = i128::from(a.min_nm[2].max(b.min_nm[2]));
    let high = i128::from(a.max_nm[2].min(b.max_nm[2]));
    (low - high).clamp(0, i128::from(i64::MAX)) as i64
}

// Only signed permutations and integer translations preserve the exact block representation.
pub(super) fn placed_block(b: &BoundingBox, t: &Transform) -> Option<BoundingBox> {
    let mut out = BoundingBox { min_nm: t.translation_nm, max_nm: t.translation_nm };
    for (i, axis) in t.axes.iter().enumerate() {
        let j = axis.iter().position(|v| v.abs() == 1.)?;
        if axis.iter().filter(|&&v| v != 0.).count() != 1 || out.min_nm[j] != out.max_nm[j] {
            return None;
        }
        let sign = axis[j] as i64;
        let (p, q) = (sign * b.min_nm[i], sign * b.max_nm[i]);
        out.min_nm[j] += p.min(q);
        out.max_nm[j] += p.max(q);
        if out.min_nm[j] < -MAX_LENGTH_NM || out.max_nm[j] > MAX_LENGTH_NM {
            return None;
        }
    }
    Some(out)
}

fn blocks(a: BoundingBox, b: BoundingBox) -> Distance {
    let mut m = Measurement { distance_nm: 0, on_subject_nm: [0; 3], on_reference_nm: [0; 3] };
    let mut squared = 0_i128;
    let mut touching = false;
    for i in 0..3 {
        let low = a.min_nm[i].max(b.min_nm[i]);
        let high = a.max_nm[i].min(b.max_nm[i]);
        touching |= low == high;
        m.on_subject_nm[i] = low.min(a.max_nm[i]);
        m.on_reference_nm[i] = low.min(b.max_nm[i]);
        squared += i128::from((low - high).max(0)).pow(2);
    }
    let floor = squared.isqrt();
    m.distance_nm = (floor + i128::from(squared - floor * floor > floor)) as i64;
    let relation = if squared > 0 {
        Relation::Separated
    } else if touching {
        Relation::Touching
    } else {
        Relation::Penetrating
    };
    Distance::Analytic(m, relation)
}

fn blocks_horizontal(a: BoundingBox, b: BoundingBox) -> Distance {
    let mut m = Measurement { distance_nm: 0, on_subject_nm: [0; 3], on_reference_nm: [0; 3] };
    let mut squared = 0_i128;
    let mut touching = false;
    for i in 0..2 {
        let low = a.min_nm[i].max(b.min_nm[i]);
        let high = a.max_nm[i].min(b.max_nm[i]);
        touching |= low == high;
        m.on_subject_nm[i] = low.min(a.max_nm[i]);
        m.on_reference_nm[i] = low.min(b.max_nm[i]);
        squared += i128::from((low - high).max(0)).pow(2);
    }
    let low_z = a.min_nm[2].max(b.min_nm[2]);
    m.on_subject_nm[2] = low_z.min(a.max_nm[2]);
    m.on_reference_nm[2] = low_z.min(b.max_nm[2]);
    let floor = squared.isqrt();
    m.distance_nm = (floor + i128::from(squared - floor * floor > floor)) as i64;
    let relation = if squared > 0 {
        Relation::Separated
    } else if touching {
        Relation::Touching
    } else {
        Relation::Penetrating
    };
    Distance::Analytic(m, relation)
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;
