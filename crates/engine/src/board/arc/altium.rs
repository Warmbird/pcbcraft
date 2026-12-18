//! Convert netted Altium ASCII copper arcs without flattening them into chords.
//! The board reader supplies identity, copper stack mapping and route traversal. Native
//! copper derives its net from contacts, so keep the source net for reconciliation.
use super::{ArcTrack, Direction, Point, Uuid};
use pcbcraft_altium_ascii::framing::Record;

/// One source net index and its validated native circular track. Coordinates use the
/// same origin, with Altium's upward Y reflected into downward board Y. Altium stores
/// an increasing angular interval. Prefer an exact start radius over the requested
/// storage direction; callers can traverse the returned track in either direction.
pub fn import_netted_arc(
    record: &Record,
    id: Uuid,
    copper_layer: impl FnOnce(&[u8]) -> Option<Uuid>,
    traversal: Direction,
) -> Result<(i64, ArcTrack), String> {
    if !record.kind().is_some_and(|kind| kind.eq_ignore_ascii_case(b"Arc")) {
        return Err("expected an Altium Arc record".into());
    }
    let net = record.integer("NET").map_err(|e| e.to_string())?.filter(|n| *n >= 0).ok_or("expected a netted arc")?;
    let layer = record.value("LAYER").and_then(copper_layer).ok_or("unknown copper layer")?;
    let length = |key: &str| record.length(key).map_err(|e| e.to_string())?.ok_or_else(|| format!("missing {key}"));
    let (cx, cy) = (length("LOCATION.X")?, length("LOCATION.Y")?);
    let center = Point { x_nm: cx.to_nm(), y_nm: -cy.to_nm() };
    let width_nm = length("WIDTH")?.to_nm();
    // Do not round the radius before projecting it. One internal unit is exactly 127/50 nm.
    let radius_cnm = length("RADIUS")?.internal_units().checked_mul(254).ok_or("arc radius out of range")?;
    let radius = radius_cnm as f64 / 100.0;
    if !crate::wire::valid_point(&center) || radius <= 0.0 {
        return Err("arc center or radius out of range".into());
    }
    let endpoint = |key: &str| -> Result<_, String> {
        let angle = record.angle(key).map_err(|e| e.to_string())?.ok_or_else(|| format!("missing {key}"))?;
        let (sin, cos) = (angle.microdegrees() as f64 / 1_000_000.0).to_radians().sin_cos();
        Ok((radius * cos, -radius * sin))
    };
    let (a, b) = (endpoint("STARTANGLE")?, endpoint("ENDANGLE")?);
    let point = |x: i64, y: i64| Point { x_nm: center.x_nm + x, y_nm: center.y_nm + y };
    let start = point(a.0.round() as i64, a.1.round() as i64);
    let (x, y) = (b.0.round() as i64, b.1.round() as i64);
    // Retain the residual separately: the integer joints still meet native tracks,
    // while clearance uses the original center and radius together.
    let offset = [cx.internal_units() * 254 - center.x_nm * 100, -cy.internal_units() * 254 - center.y_nm * 100];
    let mut arc = ArcTrack {
        id,
        layer,
        width_nm,
        center,
        start,
        end: point(x, y),
        direction: Direction::Counterclockwise,
        source_center_offset_cnm: offset,
        source_radius_cnm: (offset != [0, 0]).then_some(radius_cnm),
    };
    // Independent rounding can place opposite ends over 1 nm apart radially. Only in
    // that case, choose the nearest neighbouring lattice point on the same circle.
    let start_radius = a.0.round().hypot(a.1.round());
    if (start_radius - (x as f64).hypot(y as f64)).abs() > 1.0 {
        let mut best = f64::INFINITY;
        for dx in -1..=1 {
            for dy in -1..=1 {
                let (u, v) = ((x + dx) as f64, (y + dy) as f64);
                let error = (u - b.0).hypot(v - b.1);
                if error < best && (radius - u.hypot(v)).abs() <= 1.0 && (start_radius - u.hypot(v)).abs() <= 1.0 {
                    arc.end = point(x + dx, y + dy);
                    best = error;
                }
            }
        }
    }
    arc.validate()?;
    // Keep an exact endpoint first if one exists. If neither can represent the
    // source circle, persist its radius instead of changing clearance at tangency.
    let squared = |p| super::squared_distance(center, p) * 10_000;
    let (a, b) = (squared(arc.start), squared(arc.end));
    let source = i128::from(radius_cnm).pow(2);
    if (b == source && a != source) || (a == b && traversal == Direction::Clockwise) {
        std::mem::swap(&mut arc.start, &mut arc.end);
        arc.direction = Direction::Clockwise;
    }
    if a != source && b != source {
        arc.source_radius_cnm = Some(radius_cnm);
        arc.validate()?;
    }
    Ok((net, arc))
}
