//! Registration marks and cross-sections from placed geometry, not library previews.
use super::*;
use crate::board::{definition::PadShape, user_artwork::FieldRole, view::PadLand};

/// Diameter for a circle, otherwise width and height along the land's own axes.
fn opening(land: Option<PadLand>) -> String {
    let Some(land) = land else { return "None".into() };
    let (width, height) = land.size_nm;
    if land.shape == PadShape::Circle { format!("Dia {}", length(width)) } else { format!("{} × {}", length(width), length(height)) }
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
