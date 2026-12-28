//! Pin- and wire-attached original schematic marks and the read-only ERC report dialog.
use crate::{Dialog, PcbApp, Selection, Tool, ViewInput, Workspace, editor_view::DocumentTarget, erc_waivers, schematic_canvas::Camera};
use egui::{Painter, Pos2, Rect, Stroke, StrokeKind, Ui, vec2};
use pcbcraft_chrome::{Tokens, controls, shell};
use pcbcraft_engine::{
    Project, SheetTarget,
    erc::{
        self,
        pin_conflict::Endpoint,
        waivers::{Finding, FindingId, REMOVE, Stale, StaleWaiver, Waived},
    },
    no_connect::{Appearance, Attachment, Report, WireAppearance, WireTarget},
    schematic::{PartInstance, Point, Shape, SymbolPlacement, Terminal},
};
use serde_json::json;
use std::{cell::OnceCell, collections::HashMap, sync::Arc, time::Duration};

pub(crate) mod work;

/// Cached resolved pin row labels for one immutable ERC report so visible rows look up each
/// component once via keyed lookup and unchanged repaints do zero component lookups.
#[derive(Debug)]
struct CachedPinLabels {
    report: Arc<erc::Report>,
    labels: HashMap<usize, String>,
}

/// The ERC dialog remembers the view that asked for it and the lazy visible-row label cache for
/// the current report. Its findings are always the session's one ERC report, the same results MCP
/// reads, so the two cannot disagree.
#[derive(Debug)]
pub(super) struct Inspection {
    pub(super) source: ViewInput,
    cached: Option<CachedPinLabels>,
    #[cfg(test)]
    pub(super) row_builds: usize,
}

impl Inspection {
    pub(super) fn new(source: ViewInput) -> Self {
        Self {
            source,
            cached: None,
            #[cfg(test)]
            row_builds: 0,
        }
    }

    #[cfg(test)]
    pub(super) fn has_cached_rows(&self) -> bool {
        self.cached.is_some()
    }
}

/// Report navigation carries a sheet-local selection, independently of which marker kind owns it.
#[derive(Clone, Debug)]
struct Navigation {
    sheet: pcbcraft_engine::SheetTarget,
    selection: Selection,
    at: Point,
}

impl From<&Appearance> for Navigation {
    fn from(at: &Appearance) -> Self {
        Self { sheet: at.sheet, selection: Selection::one_symbol(at.symbol.clone()), at: at.at }
    }
}

impl From<&WireAppearance> for Navigation {
    fn from(at: &WireAppearance) -> Self {
        Self { sheet: at.sheet, selection: Selection::one_wire(at.wire.clone()), at: at.at }
    }
}

impl From<&erc::references::Appearance> for Navigation {
    fn from(at: &erc::references::Appearance) -> Self {
        Self { sheet: at.sheet, selection: Selection::one_symbol(at.symbol.clone()), at: at.at }
    }
}

impl From<&erc::parameter_checks::Appearance> for Navigation {
    fn from(at: &erc::parameter_checks::Appearance) -> Self {
        Self { sheet: at.sheet, selection: Selection::one_symbol(at.symbol.clone()), at: at.at }
    }
}

impl From<&erc::multiple_net_names::Anchor> for Navigation {
    /// Select the power symbol or the label that brings the name; an object ID that does not parse
    /// still centres on the anchor.
    fn from(anchor: &erc::multiple_net_names::Anchor) -> Self {
        let selection = match anchor.kind {
            erc::multiple_net_names::AnchorKind::Power => Selection::one_symbol(anchor.object.clone()),
            erc::multiple_net_names::AnchorKind::GlobalLabel | erc::multiple_net_names::AnchorKind::LocalLabel => anchor
                .object
                .strip_prefix("net-label-")
                .and_then(|id| id.parse::<u64>().ok())
                .map_or_else(Selection::default, Selection::one_net_label),
        };
        Self { sheet: anchor.sheet, selection, at: anchor.at }
    }
}

impl From<&erc::hierarchy_pairing::Appearance> for Navigation {
    fn from(at: &erc::hierarchy_pairing::Appearance) -> Self {
        Self { sheet: at.sheet, selection: Selection::default(), at: at.at }
    }
}

/// One user click from a visible ERC row.
enum RowAction {
    Navigate(Navigation),
    Remove(Attachment),
    Waive(FindingId, String),
    RemoveWaiver(FindingId),
}

/// Borrow the capped marker and finding records in their original display order. Only
/// visible rows resolve a part name, and their navigation/attachment is built on click.
enum PinRow<'a> {
    Pin(&'a pcbcraft_engine::no_connect::Target, &'a [Appearance], Option<(&'static str, &'a str)>),
    Wire(&'a pcbcraft_engine::no_connect::WireTarget, &'a WireAppearance, Option<(&'static str, &'a str)>),
}

impl<'a> PinRow<'a> {
    fn for_report(report: &'a Report) -> Vec<Self> {
        report
            .findings
            .iter()
            .map(|f| PinRow::Pin(&f.target, &f.appearances, Some((f.rule, f.key.as_str()))))
            .chain(report.markers.iter().filter(|m| m.issues.is_empty()).map(|m| PinRow::Pin(&m.target, &m.appearances, None)))
            .chain(report.wire_findings.iter().map(|f| PinRow::Wire(&f.target, &f.appearance, Some((f.rule, f.key.as_str())))))
            .chain(report.wire_markers.iter().filter(|m| m.issues.is_empty()).map(|m| PinRow::Wire(&m.target, &m.appearance, None)))
            .collect()
    }

    /// Render one visible pin or wire-end row with revision-scoped automation handles, resolving its
    /// part reference once per immutable report only when visible.
    fn show(
        &self,
        ui: &mut Ui,
        project: Option<&Project>,
        cached_labels: &mut HashMap<usize, String>,
        actionable: bool,
        revision: u64,
        index: usize,
    ) -> Option<RowAction> {
        let (label, finding, has_position) = match self {
            Self::Pin(target, positions, finding) => {
                let label = cached_labels.entry(index).or_insert_with(|| {
                    let name = project.and_then(|p| component_reference(p, &target.part)).unwrap_or(target.part.as_str());
                    format!("{name} pin {}", target.terminal)
                });
                (label.as_str(), *finding, !positions.is_empty())
            }
            Self::Wire(_, _, finding) => ("wire end", *finding, true),
        };
        let issue = finding.map(|(rule, _)| rule);
        let summary = format!("{label} · {}", issue.map_or("Intentionally unconnected", rule_label));
        report_label(ui, summary.clone());
        let mut action = None;
        ui.horizontal(|ui| {
            if controls::named_button(
                ui,
                actionable && has_position,
                format!("Show {label}"),
                format!("erc_report:report:{revision}:row:{index}:show"),
            )
            .clicked()
            {
                let target = match self {
                    Self::Pin(_, positions, _) => positions.first().map(Navigation::from),
                    Self::Wire(_, at, _) => Some(Navigation::from(*at)),
                };
                if let Some(target) = target {
                    action = Some(RowAction::Navigate(target));
                }
            }
            if !matches!(issue, Some("unconnected_pin" | "dangling_wire"))
                && controls::named_button(ui, actionable, "Remove marker", format!("erc_report:report:{revision}:row:{index}:remove")).clicked()
            {
                let target = match self {
                    Self::Pin(target, _, _) => Attachment::Pin((*target).clone()),
                    Self::Wire(target, _, _) => Attachment::WireEnd((*target).clone()),
                };
                action = Some(RowAction::Remove(target));
            }
            if let Some((_, key)) = finding {
                let id = FindingId { key: key.to_owned(), sheet: None };
                if controls::named_button(ui, actionable, "Waive…", waiver_target("waive", &id)).clicked() {
                    action = Some(RowAction::Waive(id, summary));
                }
            }
        });
        action
    }
}

/// A virtual row for a reference finding. Keep claimant IDs available even if a part has no
/// placed symbol. Appearances are borrowed from the report and never counted as extra findings.
enum ReferenceRow<'a> {
    Finding(&'a erc::references::Finding),
    Appearance(&'a erc::references::Appearance),
    Claimant(&'a str),
}

/// Offsets for each finding's header, appearances and (for grouped findings) claimant IDs.
/// Building this scans only the capped finding headers, not the appearance or claimant lists.
struct ReferenceRows<'a> {
    findings: &'a [erc::references::Finding],
    ends: Vec<usize>,
}

impl<'a> ReferenceRows<'a> {
    /// Compute exclusive ends in display order for the current reference report, if any.
    fn new(report: Option<&'a erc::references::Report>) -> Self {
        let findings = report.map_or(&[][..], |report| report.findings.as_slice());
        let ends = findings
            .iter()
            .scan(0, |end, finding| {
                let claimant_rows = if finding.parts.len() > 1 { finding.parts.len() } else { 0 };
                *end += 1 + finding.appearances.len() + claimant_rows;
                Some(*end)
            })
            .collect();
        Self { findings, ends }
    }

    fn len(&self) -> usize {
        self.ends.last().copied().unwrap_or_default()
    }

    /// Address a visible row without walking any earlier appearances or formatting hidden text.
    fn get(&self, index: usize) -> Option<ReferenceRow<'a>> {
        let group = self.ends.partition_point(|&end| end <= index);
        let start = if group == 0 { 0 } else { self.ends[group - 1] };
        let finding = self.findings.get(group)?;
        match index - start {
            0 => Some(ReferenceRow::Finding(finding)),
            offset if offset <= finding.appearances.len() => Some(ReferenceRow::Appearance(&finding.appearances[offset - 1])),
            offset => finding.parts.get(offset - 1 - finding.appearances.len()).map(|part| ReferenceRow::Claimant(part)),
        }
    }
}

/// A virtual row for a multi-unit consistency finding. Every placed unit or shared pin
/// appearance gets its own navigable Show action; multi-part findings also keep part IDs visible.
enum MultiUnitRow<'a> {
    Finding(&'a erc::multi_unit::Finding),
    Appearance(&'a erc::multi_unit::Appearance),
    Part(&'a str),
}

/// Offsets for each multi-unit finding's header, appearances and (for grouped findings) part IDs.
struct MultiUnitRows<'a> {
    findings: &'a [erc::multi_unit::Finding],
    ends: Vec<usize>,
}

impl<'a> MultiUnitRows<'a> {
    /// Compute exclusive ends in display order for the current multi-unit report, if any.
    fn new(report: Option<&'a erc::multi_unit::Report>) -> Self {
        let findings = report.map_or(&[][..], |report| report.findings.as_slice());
        let ends = findings
            .iter()
            .scan(0, |end, finding| {
                let part_rows = if finding.parts.len() > 1 { finding.parts.len() } else { 0 };
                *end += 1 + finding.appearances.len() + part_rows;
                Some(*end)
            })
            .collect();
        Self { findings, ends }
    }

    fn len(&self) -> usize {
        self.ends.last().copied().unwrap_or_default()
    }

    /// Address a visible row without walking earlier appearances or formatting hidden text.
    fn get(&self, index: usize) -> Option<MultiUnitRow<'a>> {
        let group = self.ends.partition_point(|&end| end <= index);
        let start = if group == 0 { 0 } else { self.ends[group - 1] };
        let finding = self.findings.get(group)?;
        match index - start {
            0 => Some(MultiUnitRow::Finding(finding)),
            offset if offset <= finding.appearances.len() => Some(MultiUnitRow::Appearance(&finding.appearances[offset - 1])),
            offset => finding.parts.get(offset - 1 - finding.appearances.len()).map(|part| MultiUnitRow::Part(part)),
        }
    }
}

/// A virtual row for a unit placement finding. Every placed unit appearance gets its own
/// navigable Show action; multi-part findings also keep part IDs visible.
enum UnitPlacementRow<'a> {
    Finding(&'a erc::unit_placement::Finding),
    Appearance(&'a erc::unit_placement::Appearance),
    Part(&'a str),
}

/// Offsets for each unit placement finding's header, appearances and (for grouped findings) part IDs.
struct UnitPlacementRows<'a> {
    findings: &'a [erc::unit_placement::Finding],
    ends: Vec<usize>,
}

impl<'a> UnitPlacementRows<'a> {
    /// Compute exclusive ends in display order for the current unit placement report, if any.
    fn new(report: Option<&'a erc::unit_placement::Report>) -> Self {
        let findings = report.map_or(&[][..], |report| report.findings.as_slice());
        let ends = findings
            .iter()
            .scan(0, |end, finding| {
                let part_rows = if finding.parts.len() > 1 { finding.parts.len() } else { 0 };
                *end += 1 + finding.appearances.len() + part_rows;
                Some(*end)
            })
            .collect();
        Self { findings, ends }
    }

    fn len(&self) -> usize {
        self.ends.last().copied().unwrap_or_default()
    }

    /// Address a visible row without walking earlier appearances or formatting hidden text.
    fn get(&self, index: usize) -> Option<UnitPlacementRow<'a>> {
        let group = self.ends.partition_point(|&end| end <= index);
        let start = if group == 0 { 0 } else { self.ends[group - 1] };
        let finding = self.findings.get(group)?;
        match index - start {
            0 => Some(UnitPlacementRow::Finding(finding)),
            offset if offset <= finding.appearances.len() => Some(UnitPlacementRow::Appearance(&finding.appearances[offset - 1])),
            offset => finding.parts.get(offset - 1 - finding.appearances.len()).map(|part| UnitPlacementRow::Part(part)),
        }
    }
}

/// Borrow net findings and resolve only visible destinations, not every pin on a large net.
enum NetRow<'a> {
    Conflict(usize, &'a erc::pin_conflict::Finding),
    Undriven(&'a erc::undriven_input::Finding),
    Contention(&'a erc::multiply_driven::Finding),
    MultipleNetNames(&'a erc::multiple_net_names::Finding),
    MissingPull(&'a erc::missing_pull::Finding),
}

impl NetRow<'_> {
    fn show(&self, ui: &mut Ui, enabled: bool, revision: u64, index: usize) -> Option<RowAction> {
        let (label, summary, position, key) = match self {
            Self::Conflict(number, finding) => {
                let position = finding.members.iter().find_map(|member| match &member.endpoint {
                    Endpoint::Pin { appearances, .. } => appearances.first().map(Navigation::from),
                    Endpoint::SheetPin { sheet, at, .. } | Endpoint::HierarchicalLabel { sheet, at, .. } => {
                        Some(Navigation { sheet: *sheet, selection: Selection::default(), at: *at })
                    }
                });
                let reason = finding.reason.unwrap_or("Conflicting connection types");
                let severity = finding.severity.as_str();
                let summary = format!("{severity} · {} · {} · {} endpoints · {reason}", finding.cell, finding.net, finding.total_members);
                (format!("pin conflict {number}"), summary, position, finding.key.as_str())
            }
            Self::Undriven(finding) => {
                let label = finding.net_name.clone();
                let summary = format!("{label} · No driver for {} input pin(s) (warning)", finding.total_receivers);
                let position = finding.receivers.iter().find_map(|pin| pin.appearances.first()).map(Navigation::from);
                (label, summary, position, finding.key.as_str())
            }
            Self::Contention(finding) => {
                let label = finding.net_name.clone();
                let summary = format!("{label} · {} conflicting drivers ({})", finding.total_drivers, finding.severity.as_str());
                let position = finding.drivers.iter().find_map(|pin| pin.appearances.first()).map(Navigation::from);
                (label, summary, position, finding.key.as_str())
            }
            Self::MultipleNetNames(finding) => {
                let label = finding.names.join(" / ");
                let summary = format!("{label} · {} ({})", rule_label(finding.rule), finding.severity);
                let position = finding.anchors.first().map(Navigation::from);
                (label, summary, position, finding.key.as_str())
            }
            Self::MissingPull(finding) => {
                let label = finding.net_name.clone();
                let summary = format!("{label} · {} open-collector/emitter pin(s) without a pull resistor (warning)", finding.total_open_pins);
                let position = finding.open_pins.iter().find_map(|pin| pin.appearances.first()).map(Navigation::from);
                (label, summary, position, finding.key.as_str())
            }
        };
        report_label(ui, summary.clone());
        let mut action = None;
        ui.horizontal(|ui| {
            let handle = format!("erc_report:report:{revision}:row:{index}:show");
            if controls::named_button(ui, enabled && position.is_some(), format!("Show {label}"), handle).clicked()
                && let Some(target) = position
            {
                action = Some(RowAction::Navigate(target));
            }
            let id = FindingId { key: key.to_owned(), sheet: None };
            if controls::named_button(ui, enabled, "Waive…", waiver_target("waive", &id)).clicked() {
                action = Some(RowAction::Waive(id, summary));
            }
        });
        action
    }
}

/// Display a single-line report caption without hiding the full text at narrow widths.
fn report_label(ui: &mut Ui, label: String) {
    ui.add(egui::Label::new(&label).truncate().show_tooltip_when_elided(false)).on_hover_text(label);
}

fn show_part_appearance(
    ui: &mut Ui,
    at: &erc::references::Appearance,
    sheet_name: impl FnOnce(SheetTarget) -> Option<String>,
    can_show: bool,
    revision: u64,
    index: usize,
) -> Option<RowAction> {
    let sheet = sheet_name(at.sheet).unwrap_or_else(|| at.sheet.id().to_string());
    let mut location = format!("{sheet} · unit {} · {} / {}", at.unit, at.part, at.symbol);
    if let Some(id) = at.occurrence {
        location.push_str(&format!(" · occurrence {id}"));
    }
    report_label(ui, location.clone());
    let handle = format!("erc_report:report:{revision}:row:{index}:show");
    controls::named_button(ui, can_show, format!("Show {}", at.symbol), handle)
        .on_hover_text(location)
        .clicked()
        .then(|| RowAction::Navigate(Navigation::from(at)))
}

/// Format the short button label and summary line for one unit placement finding.
fn unit_placement_summary(finding: &erc::unit_placement::Finding) -> (String, String) {
    let name = if finding.reference.trim().is_empty() { "(empty)" } else { finding.reference.as_str() };
    let label = format!("{name} unit {}", finding.unit);
    let detail = if finding.pins.is_empty() {
        match finding.parts.as_slice() {
            [part] => format!("{label} ({part})"),
            parts => format!("{label} ({} parts)", parts.len()),
        }
    } else {
        format!("{label} (pins {})", finding.pins.join(", "))
    };
    (label, format!("{detail} · {}", rule_label(finding.rule)))
}
/// Render one visible unit placement row. Unit placement findings never remove markers.
fn show_unit_placement_row(
    ui: &mut Ui,
    row: UnitPlacementRow<'_>,
    sheet_name: impl FnOnce(SheetTarget) -> Option<String>,
    can_show: bool,
    revision: u64,
    index: usize,
) -> Option<RowAction> {
    match row {
        UnitPlacementRow::Finding(finding) => {
            let (_, summary) = unit_placement_summary(finding);
            report_label(ui, summary.clone());
            let mut action = None;
            ui.horizontal(|ui| {
                if finding.appearances.is_empty() {
                    ui.label(shell::dim("No placed appearances"));
                }
                let id = FindingId { key: finding.key.clone(), sheet: None };
                if controls::named_button(ui, can_show, "Waive…", waiver_target("waive", &id)).clicked() {
                    action = Some(RowAction::Waive(id, summary));
                }
            });
            return action;
        }
        UnitPlacementRow::Appearance(at) => return show_part_appearance(ui, at, sheet_name, can_show, revision, index),
        UnitPlacementRow::Part(part) => report_label(ui, format!("Part: {part}")),
    }
    None
}

/// Format the short button label and summary line for one multi-unit consistency finding.
fn multi_unit_summary(finding: &erc::multi_unit::Finding) -> (String, String) {
    let name = if finding.reference.trim().is_empty() { "(empty)" } else { finding.reference.as_str() };
    let label = match finding.terminal.as_deref() {
        Some(pin) => format!("{name} pin {pin}"),
        None => name.to_owned(),
    };
    let detail = match finding.rule {
        erc::multi_unit::UNIT_PART_MISMATCH => format!("{name} ({})", finding.part_labels.join(" vs ")),
        erc::multi_unit::UNIT_VALUE_MISMATCH => {
            let values =
                finding.values.iter().map(|value| if value.is_empty() { "(empty)" } else { value.as_str() }).collect::<Vec<_>>().join(" vs ");
            if finding.units.is_empty() { format!("{name} ({values})") } else { format!("{name} units {} ({values})", finding.units.join("/")) }
        }
        erc::multi_unit::UNIT_FOOTPRINT_MISMATCH => {
            if finding.units.is_empty() {
                format!("{name} ({})", finding.footprints.join(" vs "))
            } else {
                format!("{name} units {} ({})", finding.units.join("/"), finding.footprints.join(" vs "))
            }
        }
        erc::multi_unit::SHARED_PIN_NET_CONFLICT => {
            let pin = finding.terminal.as_deref().unwrap_or("?");
            format!("{name} pin {pin} ({})", finding.nets.join(", "))
        }
        _ => name.to_owned(),
    };
    (label, format!("{detail} · {}", rule_label(finding.rule)))
}

/// Render one visible multi-unit consistency row. Multi-unit findings never remove markers.
fn show_multi_unit_row(
    ui: &mut Ui,
    row: MultiUnitRow<'_>,
    sheet_name: impl FnOnce(SheetTarget) -> Option<String>,
    can_show: bool,
    revision: u64,
    index: usize,
) -> Option<RowAction> {
    match row {
        MultiUnitRow::Finding(finding) => {
            let (_, summary) = multi_unit_summary(finding);
            report_label(ui, summary.clone());
            let mut action = None;
            ui.horizontal(|ui| {
                if finding.appearances.is_empty() {
                    ui.label(shell::dim("No placed appearances"));
                }
                let id = FindingId { key: finding.key.clone(), sheet: None };
                if controls::named_button(ui, can_show, "Waive…", waiver_target("waive", &id)).clicked() {
                    action = Some(RowAction::Waive(id, summary));
                }
            });
            return action;
        }
        MultiUnitRow::Appearance(at) => return show_part_appearance(ui, at, sheet_name, can_show, revision, index),
        MultiUnitRow::Part(part) => report_label(ui, format!("Part: {part}")),
    }
    None
}

/// Render one visible row. Reference appearances never supply an attachment for marker removal.
fn show_reference_row(
    ui: &mut Ui,
    row: ReferenceRow<'_>,
    sheet_name: impl FnOnce(SheetTarget) -> Option<String>,
    can_show: bool,
    revision: u64,
    index: usize,
) -> Option<RowAction> {
    match row {
        ReferenceRow::Finding(finding) => {
            let reference = if finding.reference.trim().is_empty() { "(empty)" } else { finding.reference.as_str() };
            let name = match finding.parts.as_slice() {
                [part] => format!("{reference} ({part})"),
                parts => format!("{reference} ({} parts)", parts.len()),
            };
            let summary = format!("{name} · {}", rule_label(finding.rule));
            report_label(ui, summary.clone());
            let mut action = None;
            ui.horizontal(|ui| {
                if finding.appearances.is_empty() {
                    ui.label(shell::dim("No placed appearances"));
                }
                let id = FindingId { key: finding.key.clone(), sheet: None };
                if controls::named_button(ui, can_show, "Waive…", waiver_target("waive", &id)).clicked() {
                    action = Some(RowAction::Waive(id, summary));
                }
            });
            return action;
        }
        ReferenceRow::Appearance(at) => return show_part_appearance(ui, at, sheet_name, can_show, revision, index),
        ReferenceRow::Claimant(part) => report_label(ui, format!("Claimant: {part}")),
    }
    None
}

/// A geometric hit carries a stable authored address and the exact snapped placement point.
pub(super) struct Pick {
    pub(super) target: Attachment,
    pub(super) at: Point,
}

/// Find a pin by its endpoint or actual drawn lead. Nearby endpoints win over lead hits;
/// selection breaks coincident-symbol ties without treating a body or label as a terminal.
pub(super) fn pin_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, selected: &Selection) -> Option<Terminal> {
    project
        .symbols()
        .iter()
        .flat_map(|symbol| {
            let unselected = !selected.symbols.contains(&symbol.id());
            symbol.terminals().into_iter().zip(symbol.pins()).enumerate().filter_map(move |(index, (terminal, at))| {
                let distance = camera.screen(at, rect).distance(pointer);
                let pin = &symbol.unit_definition().pins()[index];
                let screen = |point: Point| {
                    let (x, y) = pcbcraft_engine::schematic::place(point.x_nm, point.y_nm, symbol.turns(), symbol.is_mirrored());
                    camera.screen(Point { x_nm: symbol.position.x_nm + x, y_nm: symbol.position.y_nm + y }, rect)
                };
                let lead_hit = |a: Point, b: Point| {
                    if a != pin.offset && b != pin.offset {
                        return false;
                    }
                    let a = screen(a);
                    let b = screen(b);
                    let delta = b - a;
                    let t = ((pointer - a).dot(delta) / delta.length_sq().max(0.001)).clamp(0., 1.);
                    (a + delta * t).distance(pointer) <= 7.
                };
                let lead = pin.appearance.as_ref().is_some_and(|appearance| lead_hit(pin.offset, appearance.end(pin.offset)))
                    || symbol.unit_definition().drawing.iter().any(|shape| match shape {
                        Shape::Line(a, b) => lead_hit(*a, *b),
                        Shape::Polyline(points) => points.windows(2).any(|p| lead_hit(p[0], p[1])),
                        Shape::Graphic(graphic) => graphic.paths().iter().any(|path| path.windows(2).any(|p| lead_hit(p[0], p[1]))),
                        _ => false,
                    });
                (distance <= 12. || lead).then_some((distance > 12., unselected, distance, terminal))
            })
        })
        .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.total_cmp(&b.2)).then_with(|| a.3.cmp(&b.3)))
        .map(|(_, _, _, terminal)| terminal)
}

/// Snap to a pin lead or a dangling wire end, preferring the closest endpoint when both are
/// nearby. The preview and click share this result; wire interiors cannot author a free flag.
pub(super) fn target_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, selected: &Selection) -> Option<Pick> {
    let pin = pin_at(project, camera, rect, pointer, selected)
        .and_then(|pin| Some(Pick { target: Attachment::Pin(project.no_connect_target(pin)?), at: project.terminal_position(pin)? }));
    let wire = project
        .wire_end_targets()
        .chain(project.wire_end_marks().map(|(target, at, _)| (target, at)))
        .filter_map(|(target, at)| {
            let distance = camera.screen(at, rect).distance(pointer);
            (distance <= 12.).then_some((distance, Pick { target: Attachment::WireEnd(target), at }))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    match (pin, wire) {
        (Some(pin), Some((distance, wire))) if distance < camera.screen(pin.at, rect).distance(pointer) => Some(wire),
        (Some(pin), _) => Some(pin),
        (_, Some((_, wire))) => Some(wire),
        _ => None,
    }
}

/// Draw the original attachment-centered cross independently of symbol body geometry and fields.
fn cross(painter: &Painter, center: Pos2, step: f32, color: egui::Color32, hatched: bool) {
    let radius = radius(step);
    for direction in [-1., 1.] {
        let offset = vec2(radius, direction * radius);
        let ends = [center - offset, center + offset];
        if hatched {
            pcbcraft_chrome::preview_style::hatched_segment(painter, ends, 2., color);
        } else {
            painter.line_segment(ends, Stroke::new(2., color));
        }
    }
}

/// The same extent drives painting, picking and window selection at every zoom.
pub(super) fn radius(step: f32) -> f32 {
    (step * 0.5).clamp(5., 12.)
}

/// Select only an authored X, leaving empty pin tips and unmarked ends to the wire tool.
pub(super) fn marker_at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2) -> Option<Attachment> {
    project
        .no_connect_appearances()
        .filter_map(|(target, at)| {
            let delta = pointer - camera.screen(at, rect);
            let extent = radius(camera.unit_step());
            let on_stroke = delta.x.abs().max(delta.y.abs()) <= extent + 3. && (delta.x.abs() - delta.y.abs()).abs() <= 4.;
            on_stroke.then_some((delta.length_sq(), target))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
        .map(|(_, target)| target)
}

/// Outline selected X geometry without selecting or recoloring its electrical owner.
fn selection_outline(painter: &Painter, center: Pos2, step: f32, ink: egui::Color32) {
    painter.rect_stroke(
        Rect::from_center_size(center, vec2(2. * radius(step) + 6., 2. * radius(step) + 6.)),
        0,
        Stroke::new(1.5, ink),
        StrokeKind::Outside,
    );
}

/// A painted no-connect mark and its screen position.
#[derive(Clone, Copy)]
pub(super) enum Mark<'a> {
    Pin { symbol: &'a SymbolPlacement, terminal: &'a str, project: &'a Project, center: Pos2 },
    WireEnd { target: &'a WireTarget, center: Pos2 },
}

impl Mark<'_> {
    /// Add a hoverable label to the mark for assistive technology and live MCP.
    pub(super) fn announce(self, ui: &Ui) {
        let (center, size, id) = match self {
            Self::Pin { symbol, terminal, center, .. } => (center, 12., ui.scope_id().with(("no_connect", symbol.id(), terminal))),
            Self::WireEnd { target, center } => (center, 20., ui.scope_id().with(("no_connect_end", &target.junction))),
        };
        ui.interact(Rect::from_center_size(center, vec2(size, size)), id, egui::Sense::hover()).widget_info(|| match self {
            Self::Pin { symbol, terminal, project, .. } => {
                egui::WidgetInfo::labeled(egui::Role::Label, true, format!("No connect {} pin {terminal}", project.reference(symbol)))
            }
            Self::WireEnd { .. } => egui::WidgetInfo::labeled(egui::Role::Label, true, "No connect wire end"),
        });
    }
}

/// Paint only authored markers on this projection, resolving coordinates from current
/// terminal and endpoint geometry. Connected flags stay visible in error ink instead of hiding the wire.
/// The connectivity projection retains logical aliases wired on another sheet, so repeated
/// appearances of the same pin share their conflict color.
/// `painted` receives each mark as it is drawn, so the editor can name it for accessibility.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    painter: &Painter,
    project: &Project,
    camera: &Camera,
    rect: Rect,
    selected: &Selection,
    highlighted: &Selection,
    hatch_unconfirmed_previews: bool,
    preview_symbols: &std::collections::BTreeSet<String>,
    preview_attachments: &std::collections::BTreeSet<(Attachment, i64, i64)>,
    mut painted: impl FnMut(Mark<'_>),
) {
    for symbol in project.symbols() {
        let Some(part) = project.component(symbol).filter(|part| !part.no_connects.is_empty()) else { continue };
        for (index, (terminal, at)) in symbol.terminals().into_iter().zip(symbol.pins()).enumerate() {
            let Some(expected) = part.no_connects.get(terminal.number()) else { continue };
            let center = camera.screen(at, rect);
            if !rect.contains(center) {
                continue;
            }
            let connected = project.connectivity().net_index_for(terminal).is_some();
            let incompatible = symbol.unit_definition().pins().get(index).is_some_and(|pin| project.effective_pin(part, pin).1 != *expected);
            let target = Attachment::Pin(pcbcraft_engine::no_connect::Target { part: symbol.component_id(), terminal: terminal.number().into() });
            let hatched = hatch_unconfirmed_previews
                && (preview_symbols.contains(&symbol.id()) || preview_attachments.contains(&(target.clone(), at.x_nm, at.y_nm)));
            cross(
                painter,
                center,
                camera.unit_step(),
                if connected || incompatible { Tokens::drawing().error } else { Tokens::drawing().schematic_no_connect },
                hatched,
            );
            if selected.no_connects.contains(&target) {
                selection_outline(painter, center, camera.unit_step(), Tokens::drawing().accent);
            } else if highlighted.no_connects.contains(&target) {
                selection_outline(painter, center, camera.unit_step(), Tokens::drawing().schematic_highlight);
            }
            painted(Mark::Pin { symbol, terminal: terminal.number(), project, center });
        }
    }
    for (target, at, conflict) in project.wire_end_marks() {
        let center = camera.screen(at, rect);
        if !rect.contains(center) {
            continue;
        }
        let attachment = Attachment::WireEnd(target.clone());
        let hatched = hatch_unconfirmed_previews && preview_attachments.contains(&(attachment.clone(), at.x_nm, at.y_nm));
        cross(painter, center, camera.unit_step(), if conflict { Tokens::drawing().error } else { Tokens::drawing().schematic_no_connect }, hatched);
        if selected.no_connects.contains(&attachment) {
            selection_outline(painter, center, camera.unit_step(), Tokens::drawing().accent);
        } else if highlighted.no_connects.contains(&attachment) {
            selection_outline(painter, center, camera.unit_step(), Tokens::drawing().schematic_highlight);
        }
        painted(Mark::WireEnd { target: &target, center });
    }
}

/// Replace the system arrow with the no-connect cursor at the pointer or its exact attachment target.
/// The cross center is the click point; moving the cursor never authors a detached marker.
pub(super) fn preview(
    painter: &Painter,
    project: &Project,
    camera: &Camera,
    rect: Rect,
    pointer: Pos2,
    selected: &Selection,
    hatch_unconfirmed_previews: bool,
) -> Option<Attachment> {
    let target = target_at(project, camera, rect, pointer, selected);
    let center = target.as_ref().map_or(pointer, |pick| camera.screen(pick.at, rect));
    painter.ctx().set_cursor_icon(egui::CursorIcon::None);
    if hatch_unconfirmed_previews && target.is_some() {
        let r = radius(camera.unit_step());
        pcbcraft_chrome::preview_style::hatched_circle(painter, center, r.max(4.0), 0.0, Tokens::get().schematic_no_connect, None);
    }
    pcbcraft_chrome::cursor::no_connect(painter, center);
    target.map(|pick| pick.target)
}

/// Stable rule IDs are machine contracts; the report presents ordinary labels.
fn rule_label(rule: &str) -> &'static str {
    match rule {
        "no_connect_connected" => "Marked pin is connected",
        "no_connect_missing_target" => "No-connect target is missing",
        "no_connect_incompatible_terminal" => "Terminal type changed",
        "dangling_wire" => "Unterminated wire end",
        "no_connect_not_dangling" => "Marked wire end is connected",
        erc::references::DUPLICATE_REFERENCE => "Duplicate reference designator",
        erc::references::UNANNOTATED_REFERENCE => "Unannotated reference designator",
        erc::multi_unit::UNIT_PART_MISMATCH => "Unit part mismatch",
        erc::multi_unit::UNIT_VALUE_MISMATCH => "Unit value mismatch",
        erc::multi_unit::UNIT_FOOTPRINT_MISMATCH => "Unit footprint mismatch",
        erc::multi_unit::SHARED_PIN_NET_CONFLICT => "Shared pin wired to conflicting nets",
        erc::unit_placement::DUPLICATE_UNIT => "Unit placed more than once",
        erc::unit_placement::UNPLACED_UNIT => "Unit not placed",
        erc::parameter_checks::PARAMETER_TYPE_MISMATCH => "Field is a quantity on some instances and text on others",
        erc::parameter_checks::UNRESOLVED_REFERENCE => "Unresolved title block reference",
        erc::hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL => "Hierarchical label has no parent sheet placement",
        erc::undriven_input::RULE_ID => "Net with inputs has no driver",
        erc::multiply_driven::RULE_ID => "Net has conflicting drivers",
        erc::pin_conflict::RULE_ID => "Connection types conflict",
        erc::voltage_rating::VOLTAGE_RATING_EXCEEDED => "Voltage rating exceeded",
        erc::capacitor_polarity::RULE_ID => "Reversed capacitor",
        erc::multiple_net_names::RULE_ID => "Net has more than one name",
        erc::missing_pull::RULE_ID => "Open-collector/emitter net has no pull resistor",
        "bus_unnamed" => "Bus has no label",
        "bus_label_conflict" => "Bus labels name different members",
        "bus_entry_unlabeled" => "Wire at the bus entry has no name",
        "bus_entry_not_member" => "Wire name is not a member of the bus",
        "bus_entry_ambiguous" => "Net carries several members of the bus",
        "bus_entry_unconnected" => "Nothing touches the wire end of the bus entry",
        "bus_entry_off_bus" => "Bus entry is not on a bus",
        "bus_entry_several_buses" => "Bus entry touches buses that are not joined",
        "bus_entry_several_nets" => "Bus entry touches several nets",
        _ => "Unconnected pin",
    }
}

#[cfg(test)]
thread_local! {
    /// Count component lookups performed while preparing ERC dialog rows.
    pub(super) static ERC_ROW_COMPONENT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Resolve a pin target's component reference through the snapshot's keyed component map
/// rather than linearly scanning all project components.
fn component_reference<'a>(project: &'a Project, part_id: &str) -> Option<&'a str> {
    #[cfg(test)]
    ERC_ROW_COMPONENT_LOOKUPS.set(ERC_ROW_COMPONENT_LOOKUPS.get() + 1);
    project.component_by_id(part_id).map(PartInstance::reference)
}

/// The live target of a row's waiver button. A bus finding needs its sheet to be unique.
fn waiver_target(action: &str, FindingId { key, sheet }: &FindingId) -> String {
    let sheet = sheet.map(|sheet| format!("@{sheet}")).unwrap_or_default();
    format!("{}:{action}:{key}{sheet}", crate::dialog_target!("no_connect_check"))
}

/// Format the short button label, summary line and navigation target for one parameter finding.
/// Summarizes at most two examples; the session report retains all values.
/// Show navigates to the first placed instance or to the unresolved text on its sheet.
fn parameter_summary(finding: &erc::parameter_checks::Finding) -> (String, String, Option<Navigation>) {
    let label = match (&finding.field, &finding.reference) {
        (Some(field), _) => {
            let examples = finding.values.iter().take(2).map(|value| format!("{} {}", value.reference, value.value)).collect::<Vec<_>>();
            let mut label = format!("{field}: {}", examples.join(", "));
            if finding.values.len() > examples.len() {
                label.push_str(&format!(" (+{} more)", finding.values.len() - examples.len()));
            }
            label
        }
        (None, Some(reference)) => reference.clone(),
        (None, None) => String::new(),
    };
    let summary = format!("{label} · {}", rule_label(finding.rule));
    let position = finding
        .appearances
        .first()
        .map(Navigation::from)
        .or_else(|| Some(Navigation { sheet: finding.sheet?, selection: Selection::default(), at: finding.at? }));
    (label, summary, position)
}

/// Render one visible parameter finding row with Show and Waive… actions. Never removes markers.
fn show_parameter_row(ui: &mut Ui, finding: &erc::parameter_checks::Finding, actionable: bool, revision: u64, index: usize) -> Option<RowAction> {
    let (label, summary, position) = parameter_summary(finding);
    report_label(ui, summary.clone());
    let mut action = None;
    ui.horizontal(|ui| {
        let handle = format!("erc_report:report:{revision}:row:{index}:show");
        if controls::named_button(ui, actionable && position.is_some(), format!("Show {label}"), handle).clicked()
            && let Some(target) = position
        {
            action = Some(RowAction::Navigate(target));
        }
        let id = FindingId { key: finding.key.clone(), sheet: None };
        if controls::named_button(ui, actionable, "Waive…", waiver_target("waive", &id)).clicked() {
            action = Some(RowAction::Waive(id, summary));
        }
    });
    action
}

/// Render one bus finding row with navigation and waive controls.
fn show_bus_row(ui: &mut Ui, finding: &pcbcraft_engine::buses::Finding, actionable: bool, revision: u64, index: usize) -> Option<RowAction> {
    let label = if finding.rule.starts_with("bus_entry") { "bus entry" } else { "bus" };
    let named = !finding.names.is_empty() && finding.rule != "bus_label_conflict";
    let names = if named { format!(" ({})", finding.names.join(", ")) } else { String::new() };
    let summary = format!("{label} · {}{names}", rule_label(finding.rule));
    report_label(ui, summary.clone());
    let mut action = None;
    ui.horizontal(|ui| {
        let handle = format!("erc_report:report:{revision}:row:{index}:show");
        if controls::named_button(ui, actionable, format!("Show {label}"), handle).clicked() {
            action = Some(RowAction::Navigate(Navigation { sheet: finding.sheet, selection: Selection::default(), at: finding.at }));
        }
        let id = FindingId { key: finding.key.clone(), sheet: Some(finding.sheet.id()) };
        if controls::named_button(ui, actionable, "Waive…", waiver_target("waive", &id)).clicked() {
            action = Some(RowAction::Waive(id, summary));
        }
    });
    action
}

/// Render one waived finding row lazily, naming parts via keyed lookup.
fn show_waived_row(ui: &mut Ui, project: Option<&Project>, waived: &Waived, actionable: bool, revision: u64, index: usize) -> Option<RowAction> {
    let (label, summary, position) = match &waived.finding {
        Finding::Pin(finding) => {
            let name = project.and_then(|p| component_reference(p, &finding.target.part)).unwrap_or(finding.target.part.as_str());
            let label = format!("{name} pin {}", finding.target.terminal);
            let summary = format!("{label} · {}", rule_label(finding.rule));
            (label, summary, finding.appearances.first().map(Navigation::from))
        }
        Finding::WireEnd(finding) => {
            let summary = format!("wire end · {}", rule_label(finding.rule));
            ("wire end".into(), summary, Some(Navigation::from(&finding.appearance)))
        }
        Finding::Bus(finding) => {
            let label = if finding.rule.starts_with("bus_entry") { "bus entry" } else { "bus" };
            let named = !finding.names.is_empty() && finding.rule != "bus_label_conflict";
            let names = if named { format!(" ({})", finding.names.join(", ")) } else { String::new() };
            let summary = format!("{label} · {}{names}", rule_label(finding.rule));
            (label.into(), summary, Some(Navigation { sheet: finding.sheet, selection: Selection::default(), at: finding.at }))
        }
        Finding::HierarchyPairing(finding) => {
            let label = format!("{} ({})", finding.name, finding.child.sheet.path);
            let summary = format!("{label} · {}", rule_label(finding.rule));
            (label, summary, Some(Navigation::from(&finding.appearance)))
        }
        Finding::UndrivenInput(finding) => {
            let label = finding.net_name.clone();
            let summary = format!("{label} · No driver for {} input pin(s) (warning)", finding.total_receivers);
            let position = finding.receivers.iter().find_map(|pin| pin.appearances.first()).map(Navigation::from);
            (label, summary, position)
        }
        Finding::MultiplyDriven(finding) => {
            let label = finding.net_name.clone();
            let summary = format!("{label} · {} conflicting drivers ({})", finding.total_drivers, finding.severity.as_str());
            let position = finding.drivers.iter().find_map(|pin| pin.appearances.first()).map(Navigation::from);
            (label, summary, position)
        }
        Finding::PinConflict(finding) => {
            let position = finding.members.iter().find_map(|member| match &member.endpoint {
                Endpoint::Pin { appearances, .. } => appearances.first().map(Navigation::from),
                Endpoint::SheetPin { sheet, at, .. } | Endpoint::HierarchicalLabel { sheet, at, .. } => {
                    Some(Navigation { sheet: *sheet, selection: Selection::default(), at: *at })
                }
            });
            let reason = finding.reason.unwrap_or("Conflicting connection types");
            let severity = finding.severity.as_str();
            let summary = format!("{severity} · {} · {} · {} endpoints · {reason}", finding.cell, finding.net, finding.total_members);
            ("pin conflict".into(), summary, position)
        }
        Finding::VoltageRating(finding) => (finding.reference.clone(), finding.message.clone(), finding.appearances.first().map(Navigation::from)),
        Finding::CapacitorPolarity(finding) => {
            let at = finding.appearances.first().map(Navigation::from);
            (finding.reference.clone(), finding.message.clone(), at)
        }
        Finding::MultipleNetNames(finding) => {
            let label = finding.names.join(" / ");
            let summary = format!("{label} · {} ({})", rule_label(finding.rule), finding.severity);
            (label, summary, finding.anchors.first().map(Navigation::from))
        }
        Finding::MissingPull(finding) => {
            let label = finding.net_name.clone();
            let summary = format!("{label} · {} open-collector/emitter pin(s) without a pull resistor (warning)", finding.total_open_pins);
            let position = finding.open_pins.iter().find_map(|pin| pin.appearances.first()).map(Navigation::from);
            (label, summary, position)
        }
        Finding::ReferenceDesignators(finding) => {
            let reference = if finding.reference.trim().is_empty() { "(empty)" } else { finding.reference.as_str() };
            let name = match finding.parts.as_slice() {
                [part] => format!("{reference} ({part})"),
                parts => format!("{reference} ({} parts)", parts.len()),
            };
            let summary = format!("{name} · {}", rule_label(finding.rule));
            (reference.to_owned(), summary, finding.appearances.first().map(Navigation::from))
        }
        Finding::MultiUnitConsistency(finding) => {
            let (label, summary) = multi_unit_summary(finding);
            (label, summary, finding.appearances.first().map(Navigation::from))
        }
        Finding::UnitPlacement(finding) => {
            let (label, summary) = unit_placement_summary(finding);
            (label, summary, finding.appearances.first().map(Navigation::from))
        }
        Finding::Parameters(finding) => parameter_summary(finding),
    };
    report_label(ui, format!("Waived · {summary}"));
    let mut action = None;
    ui.horizontal(|ui| {
        if !label.is_empty() {
            let handle = format!("erc_report:report:{revision}:row:{index}:show");
            if controls::named_button(ui, actionable && position.is_some(), format!("Show {label}"), handle).clicked()
                && let Some(target) = position
            {
                action = Some(RowAction::Navigate(target));
            }
        }
        if controls::named_button(ui, actionable, "Remove waiver", waiver_target("remove_waiver", &waived.id)).clicked() {
            action = Some(RowAction::RemoveWaiver(waived.id.clone()));
        }
        let reason = egui::Label::new(shell::dim(waived.reason.as_str())).truncate().show_tooltip_when_elided(false);
        ui.add(reason).on_hover_text(waived.reason.as_str());
    });
    action
}

/// Render one stale waiver row lazily, resolving any part reference via keyed lookup.
fn show_stale_waiver_row(ui: &mut Ui, project: Option<&Project>, stale: &StaleWaiver, actionable: bool) -> Option<RowAction> {
    let status = match stale.status {
        Stale::Changed => "Circuit changed since the waiver",
        Stale::NotFound => "Waived finding no longer found",
    };
    let mut key = stale.waiver.finding.key.splitn(3, '/');
    let rule_id = key.next().unwrap_or_default();
    let rule = rule_label(rule_id);
    let part = key.next().and_then(|part| project.and_then(|p| component_reference(p, part)));
    let subject = match (part, key.next()) {
        (Some(part), Some(unit)) if matches!(rule_id, erc::unit_placement::DUPLICATE_UNIT | erc::unit_placement::UNPLACED_UNIT) => {
            format!("{part} unit {unit} · ")
        }
        (Some(part), Some(pin)) => format!("{part} pin {pin} · "),
        (Some(part), None) => format!("{part} · "),
        (None, _) => String::new(),
    };
    report_label(ui, format!("{status} · {subject}{rule}"));
    let mut action = None;
    ui.horizontal(|ui| {
        if controls::named_button(ui, actionable, "Remove waiver", waiver_target("remove_waiver", &stale.waiver.finding)).clicked() {
            action = Some(RowAction::RemoveWaiver(stale.waiver.finding.clone()));
        }
        let reason = egui::Label::new(shell::dim(stale.waiver.reason.as_str())).truncate().show_tooltip_when_elided(false);
        ui.add(reason).on_hover_text(stale.waiver.reason.as_str());
    });
    action
}

impl PcbApp {
    /// Arm repeated marking at current view authority, releasing prior selection and highlights.
    /// Escape/right-click cancels normally without changing authored state.
    pub(super) fn begin_no_connect(&mut self) {
        if self.views.active.workspace != Workspace::Schematic || self.views.active.input(&self.session).is_none() {
            return;
        }
        self.views.sync(&self.session);
        self.select(Selection::default());
        self.message = None;
        self.views.active.schematic.tool = Some(Tool::NoConnect { revision: self.session.revision() });
    }

    /// Use the shared revision-checked edit only with current sheet input. Successful placement
    /// releases prior selection and counterpart highlights; removal leaves other valid markers selected.
    pub(super) fn set_no_connect(&mut self, source: ViewInput, target: Attachment, marked: bool) {
        if self.views.view(source.view()).and_then(|view| view.sheet_input(&self.session)) != Some(source) {
            return;
        }
        let repeat = matches!(self.views.active.schematic.tool, Some(Tool::NoConnect { .. }));
        self.run(pcbcraft_engine::no_connect::SET, &json!({"target":target,"marked":marked,"expected_revision":source.revision}));
        if marked && self.message.is_none() {
            self.select(Selection::default());
        }
        if repeat && self.message.is_none() {
            self.views.active.schematic.tool = Some(Tool::NoConnect { revision: self.session.revision() });
        }
    }

    /// Start the shared snapshot command and show progress/cancel controls, not partial findings.
    pub(super) fn run_erc(&mut self, ctx: &egui::Context) {
        let Some(source) = self.views.active.sheet_input(&self.session) else { return };
        self.run_erc_from(source, ctx);
    }

    /// Run ERC and show its report as [`Self::run_erc`] does, for a given sheet view.
    pub(super) fn run_erc_from(&mut self, source: ViewInput, ctx: &egui::Context) {
        if self.start_dialog_erc(ctx) {
            self.dialog = Dialog::NoConnects(Box::new(Inspection::new(source)));
        }
    }

    /// Validate and start a dialog-owned ERC job, storing any refusal in the status message.
    fn start_dialog_erc(&mut self, ctx: &egui::Context) -> bool {
        let result = self.session.prepare_erc(&json!({})).and_then(|input| {
            self.start_erc_job(
                input,
                #[cfg(not(target_arch = "wasm32"))]
                &mut None,
                #[cfg(not(target_arch = "wasm32"))]
                Some(ctx.clone()),
            )
        });
        self.message = result.as_ref().err().map(ToString::to_string);
        if result.is_ok() {
            ctx.request_repaint();
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            return true;
        }
        false
    }

    /// Read the same snapshot-qualified session report as MCP's `schematic.erc_report`.
    pub(super) fn no_connect_dialog(&mut self, ctx: &egui::Context, inspection: Box<Inspection>) {
        let ran = self.session.erc_report();
        self.show_erc_report(ctx, inspection, ran.as_ref().map(|(report, status)| (report, *status)));
    }

    /// Present the report without recomputing it. A stale report shows no rows and asks for
    /// a rerun. Show, Remove marker and Run again require current sheet input, preferring the
    /// source, then the active view, then another open schematic. The report stays visible
    /// without sheet input. Only explicit Remove marker / waiver actions can edit the document,
    /// with a revision check. Waived findings (including when their list is shortened to zero) and
    /// stale waivers are counted apart; "No problems found." needs none of them.
    pub(super) fn show_erc_report(&mut self, ctx: &egui::Context, mut inspection: Box<Inspection>, ran: Option<(&Arc<erc::Report>, erc::Status)>) {
        let input = self
            .views
            .view(inspection.source.view())
            .and_then(|view| view.sheet_input(&self.session))
            .or_else(|| self.views.active.sheet_input(&self.session))
            .or_else(|| self.views.hosts.values().find_map(|host| host.layout.find_view(&mut |id| self.views.view(id)?.sheet_input(&self.session))));
        if let Some(source) = input {
            inspection.source = source;
        }
        let running = self.erc_jobs.running_in_dialog();
        if running {
            let mut cancel = false;
            let dismissed = shell::dialog_width(ctx, "erc_report", "Electrical rules check", 540., |ui| {
                ui.label("Running electrical rules check…");
                cancel = controls::named_button(ui, true, "Cancel", "erc_report:cancel").clicked();
            });
            if cancel || dismissed {
                self.erc_jobs.cancel_dialog();
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(Duration::from_millis(8));
            }
            if !dismissed {
                self.dialog = Dialog::NoConnects(inspection);
            }
            return;
        }
        let report_revision = ran.map(|(ran, _)| ran.revision);
        let current_arc = ran.filter(|(_, status)| *status == erc::Status::Current).map(|(report, _)| report);
        let current_report = current_arc.map(Arc::as_ref);
        let current = current_report.is_some();
        let no_connect = current_report.and_then(|report| report.no_connect());
        let ref_report = current_report.and_then(|report| report.reference_designators());
        let multi_unit_report = current_report.and_then(|report| report.multi_unit_consistency());
        let unit_placement_report = current_report.and_then(|report| report.unit_placement());
        let parameter_findings = current_report.and_then(erc::Report::parameters).map_or(&[][..], |report| report.findings.as_slice());
        let conflicts = current_report.and_then(erc::Report::pin_conflict);
        let mut nets = Vec::new();
        if let Some(report) = conflicts {
            nets.extend(report.findings.iter().enumerate().map(|(i, finding)| NetRow::Conflict(i + 1, finding)));
        }
        if let Some(report) = current_report.and_then(erc::Report::undriven_input) {
            nets.extend(report.findings.iter().map(NetRow::Undriven));
        }
        if let Some(report) = current_report.and_then(erc::Report::multiply_driven) {
            nets.extend(report.findings.iter().map(NetRow::Contention));
        }
        if let Some(report) = current_report.and_then(erc::Report::multiple_net_names) {
            nets.extend(report.findings.iter().map(NetRow::MultipleNetNames));
        }
        if let Some(report) = current_report.and_then(erc::Report::missing_pull) {
            nets.extend(report.findings.iter().map(NetRow::MissingPull));
        }
        let rows = no_connect.map(PinRow::for_report).unwrap_or_default();
        let references = ReferenceRows::new(ref_report);
        let multi_unit = MultiUnitRows::new(multi_unit_report);
        let unit_placement = UnitPlacementRows::new(unit_placement_report);
        let buses = current_report.and_then(|report| report.bus()).map_or(&[][..], |report| report.findings.as_slice());
        let pairing = current_report.and_then(|report| report.hierarchy_pairing());
        let labels = pairing.map_or(&[][..], |report| report.findings.as_slice());
        let polarity = current_report.and_then(|report| report.capacitor_polarity());
        let polarity_findings = polarity.map_or(&[][..], |report| report.findings.as_slice());
        let polarity_not_checked = polarity.map_or(&[][..], |report| report.not_checked.as_slice());
        // Without a part to compare, the dialog does not claim that ratings were checked.
        let ratings = current_report
            .and_then(|report| report.voltage_rating())
            .filter(|report| report.total_within_limit + report.total_findings + report.total_not_checked > 0);
        let rating_findings = ratings.map_or(&[][..], |report| report.findings.as_slice());
        let rating_not_checked = ratings.map_or(&[][..], |report| report.not_checked.as_slice());
        let waived_rows = current_report.map_or(&[][..], |report| report.waived.as_slice());
        let stale_rows = current_report.map_or(&[][..], |report| report.stale_waivers.as_slice());
        match current_arc {
            Some(arc) => {
                let reuse = inspection.cached.as_ref().is_some_and(|cached| Arc::ptr_eq(&cached.report, arc));
                if !reuse {
                    #[cfg(test)]
                    {
                        inspection.row_builds += 1;
                    }
                    inspection.cached = Some(CachedPinLabels { report: Arc::clone(arc), labels: HashMap::new() });
                }
            }
            None => inspection.cached = None,
        }
        let mut fallback_labels = HashMap::new();
        let cached_labels = inspection.cached.as_mut().map_or(&mut fallback_labels, |cached| &mut cached.labels);
        // Build one sheet-name index only when an appearance is visible, then reuse it for
        // all visible rows. The report supplies the authoritative sheet and symbol identities.
        let project = self.session.project();
        let sheet_names = OnceCell::new();
        let sheet_name = |sheet| {
            sheet_names
                .get_or_init(|| project.into_iter().flat_map(Project::sheets).map(|info| (info.target, info.name)).collect::<HashMap<_, _>>())
                .get(&sheet)
                .map(|name| (*name).to_owned())
        };
        let (mut navigate, mut remove, mut close, mut rerun, mut ratings_form) = (None::<Navigation>, None::<Attachment>, false, false, false);
        let mut waive = None::<erc_waivers::Draft>;
        let mut unwaive = None::<FindingId>;
        let closing = shell::dialog_width(ctx, "erc_report", "Electrical rules check", 540., |ui| {
            match (ran, current_report) {
                (Some((ran, _)), Some(_)) => {
                    let rule_titles = ran
                        .rules
                        .iter()
                        .filter(|rule| ratings.is_some() || rule.result.voltage_rating().is_none())
                        .map(|rule| rule.title)
                        .collect::<Vec<_>>()
                        .join(" · ");
                    ui.label(shell::dim(format!("Revision {} · {rule_titles}", ran.revision)));
                    let total_markers = no_connect.map_or(0, |report| report.total_markers);
                    ui.label(format!("No-connect markers: {total_markers} · Findings: {}", ran.total_findings));
                    if let Some(conflicts) = conflicts {
                        ui.label(format!("Pin conflicts · Errors: {} · Warnings: {}", conflicts.error_count, conflicts.warning_count));
                        if conflicts.findings.len() < conflicts.total_findings {
                            ui.label(format!("Showing {} of {} pin conflicts.", conflicts.findings.len(), conflicts.total_findings));
                        }
                    }
                    let not_checked = ratings.map_or(0, |report| report.total_not_checked);
                    if let Some(ratings) = ratings {
                        let (within, over) = (ratings.total_within_limit, ratings.total_findings);
                        ui.label(format!("Voltage ratings: {within} within limit · {over} over · {not_checked} not checked"));
                    }
                    let unchecked_polarity = polarity.map_or(0, |report| report.total_not_checked);
                    if let Some(report) = polarity.filter(|r| r.total_not_checked > 0 || r.total_findings > 0) {
                        ui.label(format!(
                            "Capacitor polarity: {} reversed · {unchecked_polarity} not checked ({} shown)",
                            report.total_findings,
                            report.not_checked.len()
                        ));
                    }
                    // Accepted findings (even when their list is shortened to zero) and waivers
                    // that no longer apply are not "no problems".
                    let (waived, stale) = (ran.waived.len(), ran.stale_waivers.len());
                    if waived + stale > 0 || ran.waived_truncated {
                        let shortened = if ran.waived_truncated { " (list shortened)" } else { "" };
                        ui.label(format!("Waived: {waived}{shortened} · Stale waivers: {stale}"));
                    }
                    if ran.total_findings + total_markers + not_checked + unchecked_polarity + waived + stale == 0 && !ran.waived_truncated {
                        ui.label("No problems found.");
                    }
                }
                (Some((ran, _)), None) => {
                    ui.label(shell::dim("The schematic changed since this check. Run again to refresh."));
                    ui.label(shell::dim(format!("Checked revision {} · current revision {}", ran.revision, self.session.revision())));
                }
                (None, _) => {
                    ui.label(shell::dim("Not run"));
                }
            }
            if input.is_none() {
                ui.label(shell::dim("Open a schematic view to navigate."));
            }
            if let Some(ran) = current_report
                && ran.rules.iter().any(|rule| rule.truncated)
            {
                let shown_markers = no_connect.map_or(0, |report| report.markers.len() + report.wire_markers.len());
                let shown_findings = no_connect.map_or(0, |report| report.findings.len() + report.wire_findings.len())
                    + buses.len()
                    + labels.len()
                    + ref_report.map_or(0, |report| report.findings.len())
                    + multi_unit_report.map_or(0, |report| report.findings.len())
                    + unit_placement_report.map_or(0, |report| report.findings.len())
                    + parameter_findings.len()
                    + nets.len()
                    + polarity_findings.len()
                    + rating_findings.len();
                ui.label(format!("Showing {shown_markers} marker records and {shown_findings} findings."));
                // Unchecked parts are not findings, so their own list says when it is cut short.
                if let Some(ratings) = ratings.filter(|report| report.not_checked.len() < report.total_not_checked) {
                    ui.label(format!("Showing {} of {} parts not checked.", ratings.not_checked.len(), ratings.total_not_checked));
                }
            }
            let count = references.len()
                + multi_unit.len()
                + unit_placement.len()
                + nets.len()
                + rows.len()
                + buses.len()
                + labels.len()
                + rating_findings.len()
                + rating_not_checked.len()
                + polarity_findings.len()
                + polarity_not_checked.len()
                + parameter_findings.len()
                + waived_rows.len()
                + stale_rows.len();
            let row_height = Tokens::get().control_height * 2. + Tokens::get().space_8;
            egui::ScrollArea::vertical().id_salt("no_connect_findings").max_height(420.).show_rows(ui, row_height, count, |ui, range| {
                let revision = report_revision.unwrap_or_default();
                let mut record = |action: Option<RowAction>| match action {
                    Some(RowAction::Navigate(target)) => navigate = Some(target),
                    Some(RowAction::Remove(target)) => remove = Some(target),
                    Some(RowAction::Waive(id, summary)) => {
                        if let (Some(source), Some(report)) = (input, current_arc) {
                            waive = Some(erc_waivers::Draft::new(source, report, id, summary));
                        }
                    }
                    Some(RowAction::RemoveWaiver(id)) => unwaive = Some(id),
                    None => {}
                };
                for index in range {
                    let mut offset = index;
                    if offset < references.len() {
                        if let Some(row) = references.get(offset) {
                            let action = ui.push_id(index, |ui| {
                                ui.set_min_height(row_height);
                                show_reference_row(ui, row, sheet_name, input.is_some(), revision, index)
                            });
                            record(action.inner);
                        }
                        continue;
                    }
                    offset -= references.len();
                    if offset < multi_unit.len() {
                        if let Some(row) = multi_unit.get(offset) {
                            let action = ui.push_id(index, |ui| {
                                ui.set_min_height(row_height);
                                show_multi_unit_row(ui, row, sheet_name, input.is_some(), revision, index)
                            });
                            record(action.inner);
                        }
                        continue;
                    }
                    offset -= multi_unit.len();
                    if offset < unit_placement.len() {
                        if let Some(row) = unit_placement.get(offset) {
                            let action = ui.push_id(index, |ui| {
                                ui.set_min_height(row_height);
                                show_unit_placement_row(ui, row, sheet_name, input.is_some(), revision, index)
                            });
                            record(action.inner);
                        }
                        continue;
                    }
                    offset -= unit_placement.len();
                    if offset < nets.len() {
                        if let Some(row) = nets.get(offset) {
                            let action = ui.push_id(index, |ui| {
                                ui.set_min_height(row_height);
                                row.show(ui, input.is_some(), revision, index)
                            });
                            record(action.inner);
                        }
                        continue;
                    }
                    offset -= nets.len();
                    if offset < rows.len() {
                        if let Some(row) = rows.get(offset) {
                            let action = ui.push_id(index, |ui| {
                                ui.set_min_height(row_height);
                                row.show(ui, project, cached_labels, input.is_some(), revision, index)
                            });
                            record(action.inner);
                        }
                        continue;
                    }
                    offset -= rows.len();
                    if offset < buses.len() {
                        let action = ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            show_bus_row(ui, &buses[offset], input.is_some(), revision, index)
                        });
                        record(action.inner);
                        continue;
                    }
                    offset -= buses.len();
                    if offset < labels.len() {
                        let finding = &labels[offset];
                        let action = ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            let label = format!("{} ({})", finding.name, finding.child.sheet.path);
                            let summary = format!("{label} · {}", rule_label(finding.rule));
                            report_label(ui, summary.clone());
                            let mut action = None;
                            ui.horizontal(|ui| {
                                let handle = format!("erc_report:report:{revision}:row:{index}:show");
                                if controls::named_button(ui, input.is_some(), format!("Show {label}"), handle).clicked() {
                                    action = Some(RowAction::Navigate(Navigation::from(&finding.appearance)));
                                }
                                let id = FindingId { key: finding.key.clone(), sheet: None };
                                if controls::named_button(ui, input.is_some(), "Waive…", waiver_target("waive", &id)).clicked() {
                                    action = Some(RowAction::Waive(id, summary));
                                }
                            });
                            action
                        });
                        record(action.inner);
                        continue;
                    }
                    offset -= labels.len();
                    if offset < rating_findings.len() {
                        let finding = &rating_findings[offset];
                        let action = ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            report_label(ui, finding.message.clone());
                            let mut action = None;
                            ui.horizontal(|ui| {
                                let handle = format!("erc_report:report:{revision}:row:{index}:show");
                                let show = input.is_some() && !finding.appearances.is_empty();
                                if controls::named_button(ui, show, format!("Show {}", finding.reference), handle).clicked()
                                    && let Some(at) = finding.appearances.first()
                                {
                                    action = Some(RowAction::Navigate(Navigation::from(at)));
                                }
                                let id = FindingId { key: finding.key.clone(), sheet: None };
                                if controls::named_button(ui, input.is_some(), "Waive…", waiver_target("waive", &id)).clicked() {
                                    action = Some(RowAction::Waive(id, finding.message.clone()));
                                }
                            });
                            action
                        });
                        record(action.inner);
                        continue;
                    }
                    offset -= rating_findings.len();
                    if offset < rating_not_checked.len() {
                        let part = &rating_not_checked[offset];
                        let action = ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            report_label(ui, part.message.clone());
                            let mut action = None;
                            ui.horizontal(|ui| {
                                let handle = format!("erc_report:report:{revision}:row:{index}:show");
                                let show = input.is_some() && !part.appearances.is_empty();
                                if controls::named_button(ui, show, format!("Show {}", part.reference), handle).clicked()
                                    && let Some(at) = part.appearances.first()
                                {
                                    action = Some(RowAction::Navigate(Navigation::from(at)));
                                }
                            });
                            action
                        });
                        record(action.inner);
                        continue;
                    }
                    offset -= rating_not_checked.len();
                    if offset < polarity_findings.len() {
                        let finding = &polarity_findings[offset];
                        let action = ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            report_label(ui, finding.message.clone());
                            let mut action = None;
                            ui.horizontal(|ui| {
                                let handle = format!("erc_report:report:{revision}:row:{index}:show");
                                let show = input.is_some() && !finding.appearances.is_empty();
                                if controls::named_button(ui, show, format!("Show {}", finding.reference), handle).clicked()
                                    && let Some(at) = finding.appearances.first()
                                {
                                    action = Some(RowAction::Navigate(Navigation::from(at)));
                                }
                                let id = FindingId { key: finding.key.clone(), sheet: None };
                                if controls::named_button(ui, input.is_some(), "Waive…", waiver_target("waive", &id)).clicked() {
                                    action = Some(RowAction::Waive(id, finding.message.clone()));
                                }
                            });
                            action
                        });
                        record(action.inner);
                        continue;
                    }
                    offset -= polarity_findings.len();
                    if offset < polarity_not_checked.len() {
                        let part = &polarity_not_checked[offset];
                        let action = ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            report_label(ui, part.message.clone());
                            let mut action = None;
                            ui.horizontal(|ui| {
                                let handle = format!("erc_report:report:{revision}:row:{index}:show");
                                let show = input.is_some() && !part.appearances.is_empty();
                                if controls::named_button(ui, show, format!("Show {}", part.reference), handle).clicked()
                                    && let Some(at) = part.appearances.first()
                                {
                                    action = Some(RowAction::Navigate(Navigation::from(at)));
                                }
                            });
                            action
                        });
                        record(action.inner);
                        continue;
                    }
                    offset -= polarity_not_checked.len();
                    if offset < parameter_findings.len() {
                        let action = ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            show_parameter_row(ui, &parameter_findings[offset], input.is_some(), revision, index)
                        });
                        record(action.inner);
                        continue;
                    }
                    offset -= parameter_findings.len();
                    if offset < waived_rows.len() {
                        let action = ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            show_waived_row(ui, project, &waived_rows[offset], input.is_some(), revision, index)
                        });
                        record(action.inner);
                        continue;
                    }
                    offset -= waived_rows.len();
                    if let Some(stale) = stale_rows.get(offset) {
                        let action = ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            show_stale_waiver_row(ui, project, stale, input.is_some())
                        });
                        record(action.inner);
                    }
                }
            });
            ui.horizontal(|ui| {
                rerun = controls::named_button(ui, input.is_some() && !self.erc_jobs.busy(), "Run again", "erc_report:run_again").clicked();
                ratings_form =
                    controls::named_button(ui, input.is_some(), "Voltage ratings…", crate::dialog_target!("no_connect_check", "voltage_ratings"))
                        .clicked();
                close = controls::named_button(ui, true, "Close", "erc_report:close").clicked();
            });
        });
        if rerun && input.is_some() {
            inspection.cached = None;
            self.start_dialog_erc(ctx);
            self.dialog = Dialog::NoConnects(inspection);
            return;
        }
        if let Some(draft) = waive {
            self.message = None;
            self.dialog = Dialog::WaiveErc(Box::new(draft));
            return;
        }
        if let Some(finding) = unwaive {
            self.run(REMOVE, &json!({"finding":finding,"expected_revision":self.session.revision()}));
            if self.message.is_none() {
                inspection.cached = None;
                self.start_dialog_erc(ctx);
            }
            self.dialog = Dialog::NoConnects(inspection);
            return;
        }
        if ratings_form && let Some(source) = input {
            self.begin_rating_rules(source);
            return;
        }
        if current && let (Some(source), Some(target)) = (input, remove) {
            self.set_no_connect(source, target, false);
            return;
        }
        if current && let (Some(source), Some(at)) = (input, navigate) {
            if let Some(id) = self.views.open_document(source.view(), DocumentTarget::Sheet(at.sheet), &self.session)
                && let Some(view) = self.views.view_mut(id)
            {
                view.schematic.selection = at.selection;
                view.camera.center_on(at.at);
                // Recenter after the destination sheet lays out its floating panels.
                view.camera.request_center(at.at);
                if let Some(host) = self.views.owner(id) {
                    ctx.send_viewport_cmd_to(crate::editor_windows::viewport(host), egui::ViewportCommand::Focus);
                }
            }
            return;
        }
        if !close && !closing {
            self.dialog = Dialog::NoConnects(inspection);
        }
    }
}
