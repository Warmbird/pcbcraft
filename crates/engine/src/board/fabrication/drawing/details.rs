//! Registration marks and cross-sections from placed geometry, not library previews.
use super::*;
use crate::board::{definition::PadShape, user_artwork::FieldRole, view::PadLand};
use pcbcraft_geometry::planar::{Boundary, Edge};
use std::f64::consts::{PI, TAU};

/// Orthonormal local `(u, v)` axes of `land` in board coordinates, derived from its projected
/// nominal corners and snapped to the exact integer degree when within 0.25 degrees.
fn local_axes(land: &PadLand) -> ([f64; 2], [f64; 2]) {
    let [c0, c1, c2, c3] = land.corners;
    let ux = ((c1.x_nm - c0.x_nm) + (c2.x_nm - c3.x_nm)) as f64;
    let uy = ((c1.y_nm - c0.y_nm) + (c2.y_nm - c3.y_nm)) as f64;
    let vx = ((c3.x_nm - c0.x_nm) + (c2.x_nm - c1.x_nm)) as f64;
    let vy = ((c3.y_nm - c0.y_nm) + (c2.y_nm - c1.y_nm)) as f64;
    let (u_len, v_len) = (ux.hypot(uy), vx.hypot(vy));
    let unit = |x: f64, y: f64, len: f64| {
        let deg = y.atan2(x).to_degrees();
        let rounded = deg.round();
        if (deg - rounded).abs() < 0.25 {
            let angle = (rounded as i32).rem_euclid(360);
            let (sin, cos) = match angle {
                0 => (0.0, 1.0),
                90 => (1.0, 0.0),
                180 => (0.0, -1.0),
                270 => (-1.0, 0.0),
                _ => f64::from(angle).to_radians().sin_cos(),
            };
            [cos, sin]
        } else {
            [x / len, y / len]
        }
    };
    if u_len == 0.0 && v_len == 0.0 {
        ([1.0, 0.0], [0.0, 1.0])
    } else if u_len >= v_len {
        let u = unit(ux, uy, u_len);
        (u, [-u[1], u[0]])
    } else {
        let v = unit(vx, vy, v_len);
        ([v[1], -v[0]], v)
    }
}

/// Diameter in nanometres if `boundaries` is one solid circular disk with no holes.
fn circle_diameter_nm(boundaries: &[Boundary]) -> Option<i64> {
    let [boundary] = boundaries else { return None };
    if !boundary.holes.is_empty() || boundary.outer.is_empty() {
        return None;
    }
    let Edge::Arc { center_nm: center, radius_nm: radius, sweep_rad: first_sweep, .. } = *boundary.outer.first()? else {
        return None;
    };
    if !radius.is_finite() || radius <= 0.0 || !first_sweep.is_finite() || first_sweep == 0.0 {
        return None;
    }
    let sign = first_sweep.signum();
    let mut total_sweep = 0.0;
    for edge in &boundary.outer {
        let Edge::Arc { center_nm, radius_nm, sweep_rad, .. } = *edge else { return None };
        if !radius_nm.is_finite()
            || !sweep_rad.is_finite()
            || sweep_rad == 0.0
            || sweep_rad.signum() != sign
            || (radius_nm - radius).abs() > 1e-3
            || (center_nm[0] - center[0]).hypot(center_nm[1] - center[1]) > 1e-3
        {
            return None;
        }
        total_sweep += sweep_rad;
    }
    let diameter = (2.0 * radius).round();
    ((total_sweep.abs() - TAU).abs() < 1e-5 && diameter.is_finite() && diameter > 0.0 && diameter <= i64::MAX as f64).then_some(diameter as i64)
}

/// Span of exact line/arc outer boundaries along one unit axis, in nanometres.
fn boundaries_span(boundaries: &[Boundary], axis: [f64; 2]) -> Option<i64> {
    let axis_angle = axis[1].atan2(axis[0]);
    let dot = |p: [f64; 2]| p[0] * axis[0] + p[1] * axis[1];
    let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut include = |v: f64| {
        min = min.min(v);
        max = max.max(v);
    };
    for boundary in boundaries {
        for edge in &boundary.outer {
            match *edge {
                Edge::Line { start_nm } => include(dot(start_nm)),
                Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                    include(dot(start_nm));
                    let start = (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]);
                    let end = start + sweep_rad;
                    include(dot([center_nm[0] + radius_nm * end.cos(), center_nm[1] + radius_nm * end.sin()]));
                    let on_arc = |angle: f64| {
                        if sweep_rad.abs() >= TAU - 1e-12 {
                            return true;
                        }
                        let delta = ((angle - start) * sweep_rad.signum()).rem_euclid(TAU);
                        delta <= sweep_rad.abs() + 1e-12 || delta >= TAU - 1e-12
                    };
                    let center = dot(center_nm);
                    if on_arc(axis_angle) {
                        include(center + radius_nm);
                    }
                    if on_arc(axis_angle + PI) {
                        include(center - radius_nm);
                    }
                }
            }
        }
    }
    let span = (max - min).round();
    (span.is_finite() && span > 0.0 && span <= i64::MAX as f64).then_some(span as i64)
}

/// Diameter for an actual circle, otherwise physical width and height along the land's own axes.
fn opening(land: Option<PadLand>) -> String {
    let Some(land) = land else { return "None".into() };
    let dims = |width: i64, height: i64| format!("{} × {}", length(width), length(height));
    if let Some(regions) = land.analytic_material() {
        if regions.is_empty() {
            return "None".into();
        }
        let Ok(boundaries) = regions.boundaries() else { return UNKNOWN.into() };
        if let Some(diameter) = circle_diameter_nm(&boundaries) {
            return format!("Dia {}", length(diameter));
        }
        let (u, v) = local_axes(&land);
        return match (boundaries_span(&boundaries, u), boundaries_span(&boundaries, v)) {
            (Some(width), Some(height)) => dims(width, height),
            _ => UNKNOWN.into(),
        };
    }
    match &land.shape {
        PadShape::Circle if land.size_nm.0 == land.size_nm.1 => format!("Dia {}", length(land.size_nm.0)),
        PadShape::Circle | PadShape::Rectangle | PadShape::RoundedRectangle | PadShape::Oval => dims(land.size_nm.0, land.size_nm.1),
        PadShape::Polygon { points, stroke_nm } => {
            if points.is_empty() {
                return UNKNOWN.into();
            }
            let (u, v) = local_axes(&land);
            let span = |axis: [f64; 2]| {
                let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
                for point in points.iter() {
                    let value = point.x_nm as f64 * axis[0] + point.y_nm as f64 * axis[1];
                    min = min.min(value);
                    max = max.max(value);
                }
                let total = (max - min + *stroke_nm as f64).round();
                (total.is_finite() && total > 0.0 && total <= i64::MAX as f64).then_some(total as i64)
            };
            match (span(u), span(v)) {
                (Some(width), Some(height)) => dims(width, height),
                _ => UNKNOWN.into(),
            }
        }
        PadShape::Compound { .. } | PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => UNKNOWN.into(),
    }
}

/// Only literal custom metadata on the pinned definition opts a placement in. Project just
/// those placements, including their pad overrides and face-specific process apertures.
pub(super) fn fiducials(view: BoardView<'_>) -> Table {
    let mut table = Table {
        title: "Fiducials (mm from board origin, +X right, +Y down, top view)",
        columns: vec![
            ("Ref", 0.15, TextAlign::Start),
            ("Face", 0.12, TextAlign::Start),
            ("X", 0.16, TextAlign::End),
            ("Y", 0.16, TextAlign::End),
            ("Copper", 0.205, TextAlign::End),
            ("Mask", 0.205, TextAlign::End),
        ],
        rows: Vec::new(),
    };
    let marks = view.footprints_where(|placement| {
        view.project().board.definition_for(placement).is_some_and(|definition| {
            definition.fields.iter().any(|field| field.role == FieldRole::Custom && field.name == "pcbcraft:role" && field.value == "fiducial")
        })
    });
    let order = view.setup().map(copper_order).unwrap_or_default();
    let mut sorted = std::collections::BTreeMap::new();
    for mark in marks {
        let mut rows = Vec::new();
        let (face, side, layer) = if mark.bottom { ("Bottom", Side::Back, order.last()) } else { ("Top", Side::Front, order.first()) };
        let row = |x: String, y: String, copper: String, mask: String| {
            vec![mark.reference.as_ref().into(), face.into(), x.into(), y.into(), copper.into(), mask.into()]
        };
        if mark.pads.is_empty() {
            rows.push(row(UNKNOWN.into(), UNKNOWN.into(), "No pad".into(), "None".into()));
        }
        for pad in mark.pads {
            let copper = match layer {
                Some(id) => pad.copper_land_on(*id),
                None => pad.default_copper_land(),
            };
            let mask = if pad.aperture_error().is_some() || (layer.is_none() && pad.aperture_override(side, false).is_none()) {
                UNKNOWN.into()
            } else {
                opening(pad.solder_mask_opening(side, layer.copied()))
            };
            let copper = if mark.pad_copper_error.is_some() { UNKNOWN.into() } else { opening(copper) };
            rows.push(row(length(pad.center.x_nm), length(pad.center.y_nm), copper, mask));
        }
        sorted.insert((mark.bottom, mark.reference, mark.id), rows);
    }
    table.rows = sorted.into_values().flatten().collect();
    if table.rows.is_empty() {
        table.rows.push(vec!["None".into()]);
    }
    table
}

impl Flow {
    /// One vertical stroke per plated drill row, from its first copper to its last. Repeat
    /// the layer axis for each group. The densest stack (64 layers) fits one full column.
    pub(super) fn drill_spans(&mut self, tools: &[Tool], layers: usize) -> Result<(), PdfError> {
        let plated: Vec<_> = tools.iter().filter(|tool| tool.plating == DrillPlating::Plated).collect();
        if layers < 2 || plated.is_empty() {
            return Ok(());
        }
        let pitch = ((Self::TOP - MARGIN - 48.) / (layers - 1) as f64).min(14.);
        let depth = (layers - 1) as f64 * pitch;
        for group in plated.chunks(5) {
            if !self.fits(depth + 47.) {
                self.column()?;
            }
            let left = self.left;
            let top = self.top;
            let page = &mut self.page;
            page.text([left, top - 5.], HEADING, 0., TextAlign::Start, "Plated drill spans (top to bottom, not to scale)")?;
            let y = |layer: usize| top - 41. - (layer - 1) as f64 * pitch;
            for layer in 1..=layers {
                page.text([left, y(layer)], TEXT.min(pitch * 0.8), 0., TextAlign::Start, &format!("L{layer}"))?;
                page.path([[left + 20., y(layer)], [left + TABLE_WIDTH, y(layer)]], RULE_WIDTH, false, Fill::None);
            }
            for (index, tool) in group.iter().enumerate() {
                let x = left + 50. + index as f64 * 60.;
                tool.symbol.draw(page, [x, top - 18.], 4.)?;
                let size = TEXT * (56. / page.text_width(TEXT, &tool.name)?.max(1.)).min(1.);
                page.text([x, top - 29.], size, 0., TextAlign::Middle, &tool.name)?;
                let [a, b] = tool.layers.unwrap_or([1, layers]);
                page.path([[x, y(a)], [x, y(b)]], 2., false, Fill::None);
                for end in [a, b] {
                    page.path([[x - 4., y(end)], [x + 4., y(end)]], 2., false, Fill::None);
                }
            }
            self.top = y(layers) - GAP;
        }
        Ok(())
    }
}
