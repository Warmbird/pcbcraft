//! Convert the shared clearance contour's circular sweep into planar fill material.
use super::Regions;
use crate::board::arc::geometry::{ArcGeometry, CONTACT_TOLERANCE_NM};

/// Either integer joint can lie just off an imported sweep circle.
fn joint_error_nm(arc: &ArcGeometry, (x, y): (f64, f64)) -> f64 {
    let (cx, cy) = arc.center();
    ((x - cx).hypot(y - cy) - arc.radius()).abs()
}

/// Include the sweep and both authored caps for contact and tighter DRC checks.
pub(super) fn intersects(island: &Regions, arc: &ArcGeometry, margin: i64) -> Result<bool, String> {
    let sweep = stroke(arc, margin as f64)?;
    if !super::clip(island, &sweep, super::Operation::Intersection)?.is_empty() {
        return Ok(true);
    }
    let diameter = (2.0 * arc.half_width()) as i64 + 2 * margin;
    for (point, joint) in [(arc.start_point(), arc.start()), (arc.end_point(), arc.end())] {
        if joint_error_nm(arc, joint) > CONTACT_TOLERANCE_NM {
            let cap = Regions::circle([point.x_nm, point.y_nm], diameter).map_err(|e| e.to_string())?;
            if !super::clip(island, &cap, super::Operation::Intersection)?.is_empty() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Reserve enough clearance around a slightly off-circle endpoint during fill.
pub(super) fn exclusion(arc: &ArcGeometry, margin: i64) -> Result<Regions, String> {
    let error = joint_error_nm(arc, arc.start()).max(joint_error_nm(arc, arc.end()));
    let extension = if error > CONTACT_TOLERANCE_NM { error.ceil() } else { 0.0 };
    stroke(arc, margin as f64 + extension)
}

/// Translate native arc direction into a signed analytic stroke and retain fractional widths.
fn stroke(geometry: &ArcGeometry, expansion: f64) -> Result<Regions, String> {
    geometry.stroke_regions(expansion).map_err(|err| err.to_string())
}
