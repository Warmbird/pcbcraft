//! A straight interval of a physical board outline, translated as one rigid track.
use super::field;
use crate::{CommandError, Session, schematic::Point};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) const MAX_EDGE_INDEX: u64 = 255;
pub(crate) const SIDES: &[&str] = &["left", "right"];

/// Construct a parameter-validation error for straight-edge route planning.
fn invalid(message: &str) -> CommandError {
    CommandError::InvalidParams(message.into())
}

/// Exact integer differences for collinearity, interval membership and the gap proof.
fn delta(a: Point, b: Point) -> (i128, i128) {
    (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm))
}

/// Translate two distinct points on `edge` along its left or right normal so the full copper
/// width clears the supporting line by at least `offset` nanometres in integer coordinates.
fn parallel_points(edge: [Point; 2], span: [Point; 2], left: bool, width: i64, offset: i64) -> Result<([Point; 2], f64), CommandError> {
    let [a, b] = edge;
    let (dx, dy) = delta(a, b);
    let len2 = dx * dx + dy * dy;
    if len2 == 0
        || span[0] == span[1]
        || !span.iter().all(|&p| {
            let (x, y) = delta(a, p);
            let travel = x * dx + y * dy;
            x * dy == y * dx && (0..=len2).contains(&travel)
        })
    {
        return Err(invalid("Both distinct route extents must lie on the selected straight edge."));
    }
    let (nx, ny) = if left { (-dy, dx) } else { (dy, -dx) };
    let len = (len2 as f64).sqrt();
    let diameter = i128::from(offset) * 2 + i128::from(width);
    let away = |component: i128| {
        let size = (component.abs() as f64 * diameter as f64 / (2. * len)).ceil() as i64;
        size * component.signum() as i64
    };
    let (mut x, mut y) = (away(nx), away(ny));
    // Verify the rounded projection without taking a square root. All products fit i128
    // under the board coordinate, width and offset bounds. If the float calculation fell
    // just below an integral coordinate, one outward step on the dominant axis is enough.
    let projection = |x, y| nx * i128::from(x) + ny * i128::from(y);
    let enough = |d: i128| 4 * d * d >= diameter * diameter * len2;
    if !enough(projection(x, y)) {
        if nx.abs() >= ny.abs() {
            x += nx.signum() as i64;
        } else {
            y += ny.signum() as i64;
        }
    }
    let projected = projection(x, y);
    if !enough(projected) {
        return Err(invalid("Could not represent the requested offset in whole nanometres."));
    }
    let points = span.map(|p| Point { x_nm: p.x_nm + x, y_nm: p.y_nm + y });
    if points.iter().any(|p| !crate::wire::valid_point(p)) {
        return Err(invalid("The offset route lies outside the coordinate range."));
    }
    // The supporting line's separation is a lower bound on separation from the finite edge.
    // Measuring to the line also keeps the reported gap independent of endpoint order.
    Ok((points, (projected as f64 / len - width as f64 / 2.).max(offset as f64)))
}

impl Session {
    /// Plan one straight track parallel to a closed Board Outline edge without mutating session
    /// state, returning an exact validated `pcb.add_tracks` placement bound to the current revision.
    pub(crate) fn edge_route_query(&self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params["board"].as_str())?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let drawing_id: Uuid = field(params, "drawing")?;
        let drawing = view
            .drawings()
            .into_iter()
            .find(|drawing| drawing.id == drawing_id)
            .filter(|drawing| {
                drawing.closed
                    && view.layers().iter().any(|layer| layer.id == drawing.layer && layer.purpose == crate::board::setup::LayerPurpose::Outline)
            })
            .ok_or_else(|| invalid("Select a closed drawing on the Board Outline layer."))?;
        let index: usize = field(params, "edge_index")?;
        let start = *drawing.points.get(index).ok_or_else(|| invalid("The selected outline edge does not exist."))?;
        let end = drawing.points[(index + 1) % drawing.points.len()];
        let layer: Uuid = field(params, "layer")?;
        let width: i64 = field(params, "width_nm")?;
        let offset: i64 = field(params, "offset_nm")?;
        let span = [field(params, "from")?, field(params, "to")?];
        let (points, achieved) = parallel_points([start, end], span, params["side"] == "left", width, offset)?;

        // An explicit empty replacement list requests the real compound copper validator,
        // even though this route never displaces anything. Return the exact validated input
        // so the caller can place it under the same rules and revision, in one undo step.
        let placement =
            json!({"board":target.board,"expected_revision":self.revision(),"layer":layer,"points":points,"width_nm":width,"replacements":[]});
        self.check_edge_route_placement(target, &placement)?;
        Ok(json!({"revision":self.revision(),"edge_route_plan":{
            "drawing":drawing_id,"edge_index":index,"offset_nm":offset,"achieved_offset_nm":achieved,"placement":placement
        }}))
    }
}

#[cfg(test)]
mod tests;
