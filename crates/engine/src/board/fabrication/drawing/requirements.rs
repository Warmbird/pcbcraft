//! Fabrication requirements are a report of authored values, not inferred process choices.
use super::*;
use crate::board::setup::{CopperRole, LayerPurpose, via_types::Kind};

/// Keep long material descriptions and via requirements in the wrapping value column.
fn section(title: &'static str, rows: Vec<Vec<Cell>>) -> Table {
    Table { title, columns: vec![("", 0.42, TextAlign::Start), ("", 0.58, TextAlign::Start)], rows }
}

fn fact(label: impl Into<Cell>, value: impl Into<Cell>) -> Vec<Cell> {
    vec![label.into(), value.into()]
}

/// The board declaration is independent of the sum of the strata and of any supplier profile.
fn board_requirements(setup: Option<&BoardSetup>) -> Table {
    let stack = setup.map(BoardSetup::stackup);
    let mut rows = vec![
        fact(
            "Finished thickness",
            finished_thickness(stack.and_then(|s| s.finished_thickness_nm), stack.and_then(|s| s.finished_thickness_tolerance_nm)),
        ),
        fact("Declared minimum", stated(stack.and_then(|s| s.declared_minimum_thickness_nm))),
    ];
    for field in ["Surface finish", "IPC fabrication class", "Solder mask ink color", "Silkscreen ink color", "Impedance-control notes"] {
        rows.push(fact(field, UNKNOWN));
    }
    section("Board requirements", rows)
}

/// Number copper in drill-file order. Do not infer finished copper from the foil weight.
fn construction(setup: &BoardSetup) -> Table {
    let mut rows = Vec::new();
    let mut number = 0;
    for stratum in &setup.stackup().strata {
        match stratum {
            Stratum::Copper { layer, thickness_nm, thickness_tolerance_nm, role, base_copper, thickness_basis } => {
                number += 1;
                let name = setup.layers().iter().find(|l| l.id == *layer).map_or(UNKNOWN, |l| l.name.as_str());
                let role = match role {
                    Some(CopperRole::Signal) => "Signal",
                    Some(CopperRole::Plane) => "Plane",
                    Some(CopperRole::Mixed) => "Mixed",
                    None => UNKNOWN,
                };
                let basis = match thickness_basis {
                    Some(ThicknessBasis::Minimum) => "minimum",
                    Some(ThicknessBasis::Nominal) => "nominal",
                    None => UNKNOWN,
                };
                let weight =
                    base_copper.and_then(|b| b.weight_milli_oz).map_or_else(|| UNKNOWN.into(), |w| format!("{} oz", length(i64::from(w) * 1000)));
                let foil = stated(base_copper.and_then(|b| b.thickness_nm));
                let thickness = stated(*thickness_nm);
                let margin = tolerance(*thickness_tolerance_nm);
                rows.push(fact(
                    format!("L{number} {name}"),
                    format!("{role}; foil {weight}, thickness {foil}; finished {thickness} ({basis}), tolerance {margin}"),
                ));
            }
            Stratum::Dielectric { material, construction, thickness_nm, thickness_tolerance_nm, .. } => {
                let description = dielectric(setup, construction.as_ref(), material.as_ref());
                rows.push(fact(
                    format!("Dielectric L{number}-L{}", number + 1),
                    format!("{description}; thickness {}, tolerance {}", stated(*thickness_nm), tolerance(*thickness_tolerance_nm)),
                ));
            }
        }
    }
    section("Construction, top to bottom", rows)
}

/// Mask electrical values are stored as exact millionths. List configured silk layers,
/// not whether a particular artwork export happens to contain ink.
fn coatings(view: BoardView<'_>) -> Table {
    let mut rows = Vec::new();
    let mut sides = Vec::new();
    for (side, name) in [(Side::Front, "Top"), (Side::Back, "Bottom")] {
        let mask = view.setup().and_then(|s| s.solder_mask(side));
        let description = mask.map_or_else(
            || UNKNOWN.into(),
            |m| {
                let material = m.material.as_deref().unwrap_or(UNKNOWN);
                format!(
                    "{material}; thickness {}; Dk {}; Df {}",
                    length(m.thickness_nm),
                    length(i64::from(m.dk_millionths)),
                    stated(m.df_millionths.map(i64::from))
                )
            },
        );
        rows.push(fact(format!("{name} solder mask"), description));
        if view.setup().is_some_and(|s| s.layers().iter().any(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side))) {
            sides.push(name);
        }
    }
    rows.push(fact("Silkscreen sides", if sides.is_empty() { UNKNOWN.into() } else { sides.join(", ") }));
    if let Some(silk) = view.project().board.silkscreen {
        rows.push(fact(
            "Silkscreen",
            format!("Text {}; stroke {}; pad clearance {}", length(silk.text_height_nm), length(silk.stroke_width_nm), length(silk.pad_clearance_nm)),
        ));
    }
    section("Coatings", rows)
}

/// Separate the catalog from actual hits. Give each protection override a physical address,
/// including its span so stacked vias at the same X/Y can be distinguished.
fn vias(view: BoardView<'_>) -> Table {
    let order = view.setup().map(copper_order).unwrap_or_default();
    let layer = |id| order.iter().position(|l| *l == id).map_or_else(|| UNKNOWN.into(), |i| format!("L{}", i + 1));
    let mut rows = Vec::new();
    for via in view.setup().into_iter().flat_map(|s| &s.stackup().via_types) {
        let kind = match via.kind {
            Kind::Through => "Through",
            Kind::Blind => "Blind",
            Kind::Buried => "Buried",
        };
        let requirements = if via.requirements.is_empty() { UNKNOWN } else { &via.requirements };
        rows.push(fact(
            via.name.as_str(),
            format!(
                "{kind} {}-{}; diameter {}; drill {}; requirements: {requirements}",
                layer(via.start),
                layer(via.end),
                length(via.diameter_nm),
                length(via.drill_nm)
            ),
        ));
    }
    if rows.is_empty() {
        rows.push(fact("Via types", "None"));
    }
    rows.push(fact("Default protection", view.via_protection_default().map_or(UNKNOWN, |p| p.label())));
    for via in view.vias() {
        if let Some(protection) = via.protection {
            let span = via.span.as_ref().map_or_else(|| "Through".into(), |s| format!("{}-{}", layer(s.start()), layer(s.end())));
            rows.push(fact("Protection override", format!("{span} at X {}, Y {}: {}", length(via.at.x_nm), length(via.at.y_nm), protection.label())));
        }
    }
    section("Via types and protection (board coordinates)", rows)
}

/// Do not promote built-in routing preferences to fabrication requirements.
fn limits(view: BoardView<'_>) -> Table {
    let mut rows = Vec::new();
    if let Some(rules) = view.authored_rules() {
        let v = rules.values;
        for (name, value) in [
            ("Copper clearance", v.clearance_nm),
            ("Edge clearance", v.edge_clearance_nm),
            ("Min track width", v.min_track_width_nm),
            ("Min annular ring", v.min_annular_ring_nm),
        ] {
            rows.push(fact(name, length(value)));
        }
        for (name, min, max) in [
            ("Via diameter", v.min_via_diameter_nm, v.max_via_diameter_nm),
            ("Via drill", v.min_via_drill_nm, v.max_via_drill_nm),
            ("Plated drill", v.min_plated_drill_nm, v.max_plated_drill_nm),
            ("Plated slot width", v.min_plated_slot_width_nm, v.max_plated_slot_width_nm),
            ("Non-plated drill", v.min_non_plated_drill_nm, v.max_non_plated_drill_nm),
            ("Non-plated slot width", v.min_non_plated_slot_width_nm, v.max_non_plated_slot_width_nm),
        ] {
            rows.push(fact(name, format!("{} to {}", length(min), length(max))));
        }
        rows.push(fact("Hole to hole", stated(rules.hole_spacing.and_then(|h| h.hole_to_hole_nm))));
        rows.push(fact("Hole to copper", stated(rules.hole_spacing.and_then(|h| h.hole_to_copper_nm))));
        rows.push(fact("Min mask sliver", stated(rules.solder_mask.and_then(|m| m.min_mask_sliver_nm))));
    } else {
        rows.push(fact("Board rules", UNKNOWN));
    }
    section("Board rule limits", rows)
}

impl Flow {
    /// Each section can continue independently, including individual oversized values.
    pub(super) fn requirements(&mut self, view: BoardView<'_>) -> Result<(), PdfError> {
        self.table(&board_requirements(view.setup()))?;
        if let Some(setup) = view.setup() {
            self.table(&construction(setup))?;
        }
        self.table(&coatings(view))?;
        self.table(&vias(view))?;
        self.table(&limits(view))
    }
}
