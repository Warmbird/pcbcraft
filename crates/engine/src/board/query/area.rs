//! Closed axis-aligned query regions over the existing DRC copper contour.

use super::super::geometry::Contour;
use crate::{query::AreaRelation, schematic::Point};

pub(super) struct Rectangle {
    relation: AreaRelation,
    bounds: [f64; 4],
    corners: [Point; 4],
}

impl Rectangle {
    /// Prepare a rectangle from parser-validated ordered integer corners.
    pub(super) fn new(relation: AreaRelation, area: crate::query::Rectangle) -> Self {
        let [left, bottom] = area.min_nm;
        let [right, top] = area.max_nm;
        let corners = [(left, bottom), (right, bottom), (right, top), (left, top)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
        Self { relation, bounds: [left as f64, bottom as f64, right as f64, top as f64], corners }
    }

    /// Contour extrema prove containment or disjointness. Partial overlap needs an exact
    /// contact test on the capsule's core and radius. The bounds retain every half nanometer
    /// in the supported coordinate domain.
    pub(super) fn matches(&self, copper: &Contour) -> bool {
        let [left, bottom, right, top] = self.bounds;
        let [x0, y0, x1, y1] = copper.bounds();
        let inside = left <= x0 && bottom <= y0 && right >= x1 && top >= y1;
        match self.relation {
            AreaRelation::Inside => inside,
            AreaRelation::Touching => inside || (x0 <= right && y0 <= top && x1 >= left && y1 >= bottom && self.touches_capsule(copper)),
        }
    }

    /// Check closed contact for the native track or via capsule. For separated cores, the
    /// closest pair uses a segment endpoint projected onto the box, or a box corner projected
    /// onto the segment. The comparisons are squared in half-nanometer units so a diagonal
    /// tangency is not rounded into a miss.
    fn touches_capsule(&self, copper: &Contour) -> bool {
        let [start, end, _, _] = copper.core;
        let [min, _, max, _] = self.corners;
        // Native capsule radii are nonnegative integer or half-integer nanometers.
        let diameter = (copper.radius * 2.) as u128;
        let diameter_squared = diameter * diameter;
        for p in [start, end] {
            let near = Point { x_nm: p.x_nm.clamp(min.x_nm, max.x_nm), y_nm: p.y_nm.clamp(min.y_nm, max.y_nm) };
            let (dx, dy) = displacement(near, p);
            if 4 * (dx * dx + dy * dy).unsigned_abs() <= diameter_squared {
                return true;
            }
        }
        let (dx, dy) = displacement(start, end);
        let length_squared = (dx * dx + dy * dy).unsigned_abs();
        if length_squared == 0 {
            // For a via the endpoint comparison already covered the entire core.
            return false;
        }
        let offsets = self.corners.map(|p| displacement(start, p));
        let sides = offsets.map(|(x, y)| dx * y - dy * x);
        // For a segment and a box, the separating axes are x, y and the segment normal.
        let axes_overlap = start.x_nm.min(end.x_nm) <= max.x_nm
            && start.x_nm.max(end.x_nm) >= min.x_nm
            && start.y_nm.min(end.y_nm) <= max.y_nm
            && start.y_nm.max(end.y_nm) >= min.y_nm;
        if axes_overlap && sides.iter().any(|&v| v <= 0) && sides.iter().any(|&v| v >= 0) {
            return true;
        }
        offsets.into_iter().zip(sides).any(|((x, y), cross)| {
            let along = dx * x + dy * y;
            // Endpoint cases were tested above. For an interior projection, compare
            // (2 * cross)^2 to diameter^2 * length^2 without dividing. Displacements
            // are bounded by 2e9 nm, so |2 * cross| <= 16e18 and its square fits u128.
            let twice_cross = 2 * cross.unsigned_abs();
            along > 0 && along.unsigned_abs() < length_squared && twice_cross * twice_cross <= diameter_squared * length_squared
        })
    }
}

/// Return the exact direction from `from` to `to` before any products are taken.
fn displacement(from: Point, to: Point) -> (i128, i128) {
    (i128::from(to.x_nm) - i128::from(from.x_nm), i128::from(to.y_nm) - i128::from(from.y_nm))
}
