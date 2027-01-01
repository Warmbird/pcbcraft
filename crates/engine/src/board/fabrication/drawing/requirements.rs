//! Fabrication requirements are a report of authored values, not inferred process choices.
use super::*;
use crate::board::materials::Material;
use crate::board::setup::{CopperRole, LayerPurpose, via_types::Kind};
use std::collections::BTreeSet;
use uuid::Uuid;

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

/// Compact, unambiguous identifier for one material UUID among colliding definitions, kept short
/// enough to fit inside one wrapped table cell without splitting mid-token.
fn short_material_id(id: Uuid, ids: &BTreeSet<Uuid>) -> String {
    let hex = |value: Uuid| value.simple().to_string();
    let mine = hex(id);
    if ids.iter().filter(|&&other| hex(other)[..8] == mine[..8]).count() == 1 {
        return mine[..8].to_owned();
    }
    if ids.iter().filter(|&&other| hex(other)[24..] == mine[24..]).count() == 1 {
        return format!("..{}", &mine[24..]);
    }
    let rank = ids.iter().position(|&other| other == id).map_or(0, |index| index + 1);
    format!("{} #{rank}", &mine[..8])
}

/// Describe a pinned material from the board catalog without collapsing distinct pins that share
/// a display name.
fn pinned_material(setup: &BoardSetup, reference: MaterialRef) -> String {
    let Some(material) = setup.materials().iter().find(|entry| entry.reference() == reference) else {
        return format!("{} (rev {})", &reference.id.simple().to_string()[..8], reference.revision);
    };
    let base = |entry: &Material| {
        [Some(&entry.name), entry.family.as_ref(), entry.manufacturer.as_ref(), entry.product.as_ref()]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let label = base(material);
    let same_label: Vec<_> = setup.materials().iter().filter(|entry| base(entry) == label).collect();
    if same_label.len() == 1 {
        return label;
    }
    let rev_label = format!("{label} (rev {})", material.revision);
    if same_label.iter().all(|entry| entry.id == material.id)
        && !setup.materials().iter().any(|entry| entry.reference() != reference && base(entry) == rev_label)
    {
        return rev_label;
    }
    let ids: BTreeSet<Uuid> = same_label.iter().map(|entry| entry.id).collect();
    format!("{label} ({}, rev {})", short_material_id(material.id, &ids), material.revision)
}

/// Resin fraction in exact percent without trailing zeros.
fn resin(ppm: u32) -> String {
    let text = format!("{}.{:04}", ppm / 10_000, ppm % 10_000);
    format!("resin {}%", text.trim_end_matches('0').trim_end_matches('.'))
}

/// Exact ply specification identity; distinct ply UUIDs with equal authored values group together.
fn ply_key(ply: &PrepregPly) -> (Option<MaterialRef>, Option<&str>, Option<u32>, Option<i64>) {
    let PrepregPly { id: _, material, glass_style, resin_content_ppm, nominal_thickness_nm } = ply;
    (*material, glass_style.as_deref(), *resin_content_ppm, *nominal_thickness_nm)
}

/// All authored facts of one prepreg ply; nominal stock thickness is labeled apart from finished gap thickness.
fn ply_spec(setup: &BoardSetup, ply: &PrepregPly) -> String {
    let PrepregPly { id: _, material, glass_style, resin_content_ppm, nominal_thickness_nm } = ply;
    let parts: Vec<String> = [
        (*material).map(|reference| pinned_material(setup, reference)),
        glass_style.as_ref().map(|style| format!("glass {style}")),
        (*resin_content_ppm).map(resin),
        (*nominal_thickness_nm).map(|nm| format!("stock {}", length(nm))),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() { UNKNOWN.to_owned() } else { parts.join(", ") }
}

/// Full authored dielectric construction for the requirements page, keeping ply order, per-ply
/// stock/resin specifications and pinned material identities distinct while never summing stock
/// thicknesses into the finished gap thickness.
fn dielectric_requirements(setup: &BoardSetup, construction: Option<&Construction>, label: Option<&String>) -> String {
    let detail = match construction {
        None => return label.cloned().unwrap_or_else(|| UNKNOWN.to_owned()),
        Some(Construction::Core { material, glass_construction }) => {
            let parts: Vec<String> = [
                (*material).map(|reference| pinned_material(setup, reference)),
                glass_construction.as_ref().map(|glass| format!("glass {glass}")),
            ]
            .into_iter()
            .flatten()
            .collect();
            format!("Core: {}", if parts.is_empty() { UNKNOWN.to_owned() } else { parts.join(", ") })
        }
        Some(Construction::Prepreg { plies }) => {
            let groups: Vec<_> = plies
                .chunk_by(|a, b| ply_key(a) == ply_key(b))
                .map(|group| {
                    let spec = ply_spec(setup, &group[0]);
                    match group.len() {
                        1 => spec,
                        count if spec.contains(", ") => format!("{count} × ({spec})"),
                        count => format!("{count} × {spec}"),
                    }
                })
                .collect();
            format!("Prepreg: {}", if groups.is_empty() { UNKNOWN.to_owned() } else { groups.join(" + ") })
        }
    };
    match label {
        Some(label) => format!("{label}; {detail}"),
        None => detail,
    }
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
                let description = dielectric_requirements(setup, construction.as_ref(), material.as_ref());
                rows.push(fact(
                    format!("Dielectric L{number}-L{}", number + 1),
                    format!("{description}; finished {}, tolerance {}", stated(*thickness_nm), tolerance(*thickness_tolerance_nm)),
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
