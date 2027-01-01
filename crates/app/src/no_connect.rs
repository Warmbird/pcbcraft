//! Pin- and wire-attached original schematic marks and the read-only ERC report window.
use crate::{Dialog, PcbApp, Selection, Tool, ViewInput, Workspace, editor_view::DocumentTarget, erc_waivers, schematic_canvas::Camera};
use egui::{Painter, Pos2, Rect, Stroke, StrokeKind, Ui, vec2};
use pcbcraft_chrome::{
    Tokens, automation, controls,
    pcb_update::Kind,
    report_window::{self, Entry, Group, List, ListState},
    shell,
};
use pcbcraft_engine::{
    Project,
    erc::{
        self, label_names,
        pin_conflict::Endpoint,
        waivers::{Finding, FindingId, REMOVE, Stale, StaleWaiver, Waived},
    },
    no_connect::{self, Appearance, Attachment, WireAppearance, WireTarget},
    schematic::{PartInstance, Point, Shape, SymbolPlacement, Terminal, WireEndpoint},
};
use serde_json::json;
use std::sync::Arc;

/// Formatted rows for one immutable ERC report and project snapshot, so consecutive frames
/// reuse them without re-querying components. They outlive the snapshot while the report is stale.
struct CachedRows {
    report: Arc<erc::Report>,
    project: Option<Arc<Project>>,
    rows: Vec<Row>,
    groups: Vec<Group>,
    lines: Vec<String>,
    /// The current row and where its finding is.
    current: Option<(usize, String)>,
}

impl CachedRows {
    /// Find the current row again by its key, which survives a rerun that still reports it.
    fn locate(&mut self, key: Option<&str>) {
        self.current = key.and_then(|key| {
            let index = self.rows.iter().position(|row| row.key == key)?;
            Some((index, self.rows[index].detail(self.project.as_deref())))
        });
    }
}

impl std::fmt::Debug for CachedRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedRows").field("revision", &self.report.revision).field("rows", &self.rows.len()).finish()
    }
}

/// The open ERC report window. It remembers the view that asked for it, the current row and the
/// formatted rows of the report it shows. Its findings are always the session's one ERC report,
/// the same results MCP reads, so the two cannot disagree.
#[derive(Debug)]
pub(super) struct Inspection {
    pub(super) source: ViewInput,
    project: Option<uuid::Uuid>,
    next_lone_label: Option<erc::Severity>,
    cached: Option<CachedRows>,
    /// Counts the row lists built, so the window measures each once.
    generation: u64,
    /// Key of the row last shown on the canvas.
    current: Option<String>,
    list: ListState,
    canceled_frame: Option<u64>,
    /// The person last worked in this window, so Escape is for it rather than the canvas.
    focused: bool,
    had_keyboard: bool,
    /// Bring the window to the front in the next painted frame.
    raise: bool,
    /// Escape was pressed for the window in this frame.
    dismiss: bool,
    painted: bool,
    rect: Rect,
    #[cfg(test)]
    pub(super) row_builds: usize,
}

/// Select the severity for the next run without changing the document or the kept report.
fn lone_label_severity_choice(ui: &mut Ui, severity: &mut erc::Severity) {
    use erc::Severity;
    let text = match *severity {
        Severity::Ignore => "Ignore",
        Severity::Warning => "Warning",
        Severity::Error => "Error",
    };
    let response = controls::Choice::from_label("Lone global label").selected_text(text).show_ui(ui, |ui| {
        for (value, label) in [(Severity::Ignore, "Ignore"), (Severity::Warning, "Warning"), (Severity::Error, "Error")] {
            if pcbcraft_chrome::MenuItem::new(label)
                .named(&format!("erc_report:lone_global_label:{}", value.label().unwrap_or("ignore")))
                .choice(*severity == value)
                .show(ui)
            {
                *severity = value;
            }
        }
    });
    automation::publish(ui, &response.response, "erc_report:lone_global_label");
}

impl Inspection {
    fn new(source: ViewInput, project: Option<uuid::Uuid>) -> Self {
        Self {
            source,
            project,
            next_lone_label: None,
            cached: None,
            generation: 0,
            current: None,
            list: ListState::default(),
            canceled_frame: None,
            focused: true,
            had_keyboard: false,
            raise: true,
            dismiss: false,
            painted: false,
            rect: Rect::NOTHING,
            #[cfg(test)]
            row_builds: 0,
        }
    }

    /// Whether the rows shown are those of the session's report, current or not.
    #[cfg(test)]
    pub(super) fn has_cached_rows(&self) -> bool {
        self.cached.is_some()
    }

    /// The text of the current row and where its finding is.
    #[cfg(test)]
    pub(super) fn current_row(&self) -> Option<(&str, &str)> {
        let cached = self.cached.as_ref()?;
        let (index, detail) = cached.current.as_ref()?;
        Some((&cached.rows[*index].summary, detail))
    }

    /// Make the rows those of `report`. A stale report keeps the rows it had when it was current,
    /// and has none if it was never shown while current.
    fn refresh(&mut self, report: Option<&Arc<erc::Report>>, current: bool, snapshot: Option<Arc<Project>>) {
        let same_report = |cached: &CachedRows| report.is_some_and(|report| Arc::ptr_eq(&cached.report, report));
        let same_project = |cached: &CachedRows| match (&cached.project, &snapshot) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if self.cached.as_ref().is_some_and(|cached| same_report(cached) && (!current || same_project(cached))) {
            return;
        }
        self.cached = None;
        let Some(report) = report.filter(|_| current) else { return };
        let rows = Rows::new(snapshot.as_deref()).of(report);
        // The report budget can drop even the last waived row, but never drops stale waivers.
        // Each waiver on this same snapshot is either stale or covers one finding.
        let waived = match &snapshot {
            Some(project) if report.waived_truncated => project.erc_waivers().len().saturating_sub(report.stale_waivers.len()),
            _ => report.waived.len(),
        };
        let mut cached = CachedRows {
            report: Arc::clone(report),
            groups: Section::groups(report, &rows, waived),
            lines: summary_lines(report, waived),
            project: snapshot,
            rows,
            current: None,
        };
        cached.locate(self.current.as_deref());
        self.cached = Some(cached);
        self.generation += 1;
        #[cfg(test)]
        {
            self.row_builds += 1;
        }
    }
}

/// Simulate the reply budget dropping the only waived row, without needing a huge schematic.
#[test]
fn erc_report_keeps_the_waived_count_when_no_detail_fits() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    app.run(erc::RUN, &json!({}));
    let (report, _) = app.session.erc_report().unwrap();
    let key = &report.no_connect().unwrap().findings[0].key;
    app.run(erc::waivers::WAIVE, &json!({"finding":{"key":key},"reason":"Fixture","expected_revision":app.session.revision()}));
    app.run(erc::RUN, &json!({}));
    let (mut report, _) = app.session.erc_report().unwrap();
    assert_eq!(report.waived.len(), 1);
    let shortened = Arc::make_mut(&mut report);
    shortened.waived.clear();
    shortened.waived_truncated = true;
    app.views.sync(&app.session);
    let source = app.views.active.input(&app.session).unwrap();
    let mut inspection = Inspection::new(source, Some(report.project));
    inspection.refresh(Some(&report), true, app.session.snapshot());
    let cached = inspection.cached.unwrap();
    let group = cached.groups.iter().find(|group| group.key == "waived").unwrap();
    assert_eq!(group.total, 1);
    assert_eq!(group.note.as_deref(), Some("Showing 0 of 1."));
    assert!(cached.lines.iter().any(|line| line.starts_with("Waived: 1 (detail shortened)")));
}

/// What the person asked of the report window in one frame.
#[derive(Default)]
struct Request {
    show: Option<usize>,
    remove: Option<Attachment>,
    waive: Option<erc_waivers::Draft>,
    unwaive: Option<FindingId>,
    rerun: bool,
    strict: bool,
    lone_label: erc::Severity,
    ratings: bool,
    close: bool,
}

/// The current findings a canvas marks, and the places of the report's current row.
#[derive(Debug)]
pub(crate) struct CanvasFindings {
    report: Arc<erc::Report>,
    current: Vec<(pcbcraft_engine::SheetTarget, Point)>,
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

impl Navigation {
    /// An unrecognized label ID still centres on the anchor.
    fn named(sheet: pcbcraft_engine::SheetTarget, at: Point, object: &str, power: bool) -> Self {
        let selection = if power {
            Selection::one_symbol(object.to_owned())
        } else {
            object.strip_prefix("net-label-").and_then(|id| id.parse::<u64>().ok()).map_or_else(Selection::default, Selection::one_net_label)
        };
        Self { sheet, selection, at }
    }
}

impl From<&erc::multiple_net_names::Anchor> for Navigation {
    fn from(anchor: &erc::multiple_net_names::Anchor) -> Self {
        Self::named(anchor.sheet, anchor.at, &anchor.object, anchor.kind == erc::multiple_net_names::AnchorKind::Power)
    }
}

impl From<&label_names::Placement> for Navigation {
    fn from(at: &label_names::Placement) -> Self {
        Self::named(at.sheet, at.at, &at.object, at.source == label_names::Source::Power)
    }
}

impl From<&erc::hierarchy_pairing::Appearance> for Navigation {
    fn from(at: &erc::hierarchy_pairing::Appearance) -> Self {
        Self { sheet: at.sheet, selection: Selection::default(), at: at.at }
    }
}

/// What a row offers for the project's waivers.
enum Waiver {
    /// Accept this finding with a reason.
    Add(FindingId),
    /// Drop the waiver of this finding, which has this reason.
    Remove(FindingId, String),
}

/// The report's groups of rows, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Errors,
    Warnings,
    Markers,
    NotChecked,
    Waived,
    Stale,
}

impl Section {
    const ALL: [Self; 6] = [Self::Errors, Self::Warnings, Self::Markers, Self::NotChecked, Self::Waived, Self::Stale];

    fn of(severity: &str) -> Self {
        if severity == "error" { Self::Errors } else { Self::Warnings }
    }

    /// Automation key, heading and the mark on each row.
    fn heading(self) -> (&'static str, &'static str, Kind) {
        match self {
            Self::Errors => ("errors", "Errors", Kind::Error),
            Self::Warnings => ("warnings", "Warnings", Kind::Warning),
            Self::Markers => ("markers", "No-connect markers", Kind::Info),
            Self::NotChecked => ("not_checked", "Not checked", Kind::Info),
            Self::Waived => ("waived", "Waived", Kind::Info),
            Self::Stale => ("stale_waivers", "Stale waivers", Kind::Info),
        }
    }

    /// Group the rows under exact totals, saying so where the report lists fewer.
    fn groups(report: &erc::Report, rows: &[Row], waived: usize) -> Vec<Group> {
        let errors = report.total_errors();
        Self::ALL
            .into_iter()
            .map(|section| {
                let (key, title, kind) = section.heading();
                let listed: Vec<usize> = rows.iter().enumerate().filter(|(_, row)| row.section == section).map(|(index, _)| index).collect();
                let shown = listed.len();
                let (total, note) = match section {
                    Self::Errors => (errors, None),
                    Self::Warnings => (report.total_findings - errors, None),
                    Self::NotChecked => {
                        let ratings = report.voltage_rating().map_or(0, |report| report.total_not_checked);
                        (ratings + report.capacitor_polarity().map_or(0, |report| report.total_not_checked), None)
                    }
                    // How many of the markers left out have a problem is not known, so all count.
                    Self::Markers => match report.no_connect() {
                        Some(check) if check.markers.len() + check.wire_markers.len() < check.total_markers => {
                            (check.total_markers, Some("This list is shortened. The count includes markers with a problem.".to_owned()))
                        }
                        _ => (shown, None),
                    },
                    Self::Waived => (waived, (report.waived_truncated && shown == waived).then(|| "Some locations are omitted.".to_owned())),
                    Self::Stale => (shown, None),
                };
                let note = note.or_else(|| (shown < total).then(|| format!("Showing {shown} of {total}.")));
                Group { key, title, kind, total, note, rows: listed }
            })
            .collect()
    }
}

/// The net, component and pins a finding is about, as far as its rule names them.
#[derive(Default)]
struct Subject {
    net: Option<String>,
    component: Option<String>,
    pin: Option<String>,
    /// The endpoint still identifies a net when a waived row has no marker removal action.
    wire_end: Option<WireEndpoint>,
    /// Several pins or interface ends, the first [`MAX_MEMBERS`] by name.
    members: Vec<String>,
    total_members: usize,
}

/// How many pins the current row names before it counts the rest.
const MAX_MEMBERS: usize = 8;

/// One bounded display row uses an optional marker target for removal and sheet positions for navigation.
struct Row {
    /// Identifies the row across runs of the check.
    key: String,
    section: Section,
    target: Option<Attachment>,
    label: String,
    summary: String,
    subject: Subject,
    positions: Vec<Navigation>,
    issue: Option<&'static str>,
    waiver: Option<Waiver>,
}

impl Row {
    /// Name the row's net, component, pin and sheet in the snapshot the report describes.
    fn detail(&self, project: Option<&Project>) -> String {
        let Subject { net, component, pin, wire_end, members, total_members } = &self.subject;
        let net = net.clone().or_else(|| {
            // The snapshot's displayed sheet can differ from the finding's sheet.
            let project = project?;
            if let Some(end) = wire_end {
                let graph = project.borrowed_electrical_connectivity();
                return graph.net_index_for_endpoint(*end).map(|index| graph.net_name(index));
            }
            let pin = pin.as_ref()?;
            let graph = project.borrowed_electrical_connectivity();
            self.positions.iter().find_map(|at| {
                let symbol = at.selection.symbols.iter().next()?;
                let index = graph.net_index_for(Terminal::parse(&json!({"symbol":symbol,"terminal":pin}))?)?;
                Some(graph.net_name(index))
            })
        });
        let mut parts = Vec::new();
        parts.extend(net.map(|net| format!("Net {net}")));
        parts.extend(component.as_ref().map(|component| format!("Component {component}")));
        parts.extend(pin.as_ref().map(|pin| format!("Pin {pin}")));
        if !members.is_empty() {
            let more = total_members.saturating_sub(members.len());
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            parts.push(format!("{}{more}", members.join(", ")));
        }
        match self.positions.first() {
            Some(at) => {
                let name = project.and_then(|project| project.sheets().find(|sheet| sheet.target == at.sheet).map(|sheet| sheet.name));
                parts.extend(name.map(|name| format!("Sheet {name}")));
                if self.positions.len() > 1 {
                    parts.push(format!("first of {} places", self.positions.len()));
                }
            }
            None => parts.push("No place on a sheet".into()),
        }
        parts.join(" · ")
    }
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
    /// Announce the mark without stealing hover from a finding at the same location.
    pub(super) fn announce(self, ui: &mut Ui) {
        let (center, size, id) = match self {
            Self::Pin { symbol, terminal, center, .. } => (center, 12., ui.scope_id().with(("no_connect", symbol.id(), terminal))),
            Self::WireEnd { target, center } => (center, 20., ui.scope_id().with(("no_connect_end", &target.junction))),
        };
        register_marker_label(ui, Rect::from_center_size(center, vec2(size, size)), id, || match self {
            Self::Pin { symbol, terminal, project, .. } => format!("No connect {} pin {terminal}", project.reference(symbol)),
            Self::WireEnd { .. } => "No connect wire end".to_owned(),
        });
    }
}

/// Draw one non-interactive diamond indicator for a current ERC finding, distinct from authored
/// no-connect X crosses and junction dots while leaving pin tips visible.
fn erc_diamond(painter: &Painter, center: Pos2, radius: f32, fill: egui::Color32, ink: egui::Color32) {
    let points = vec![center + vec2(0., -radius), center + vec2(radius, 0.), center + vec2(0., radius), center + vec2(-radius, 0.)];
    painter.add(egui::Shape::convex_polygon(points, fill, Stroke::new(1.75, ink)));
}

/// Register an accessible canvas label without placing a hit-testable widget over the pin or wire
/// end, so canvas hover, picking, and ERC tooltips stay completely unobstructed.
fn register_marker_label(ui: &mut Ui, marker_rect: Rect, id: egui::Id, label: impl Fn() -> String) {
    let previous_clip = ui.clip_rect();
    ui.set_clip_rect(Rect::NOTHING);
    let response = ui.interact(marker_rect, id, egui::Sense::hover());
    ui.set_clip_rect(previous_clip);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label()));
}

/// Every place a report's listed findings give, with the address that keeps its canvas marker
/// apart from others and the marker's name.
fn located(report: &erc::Report, project: &Project, mut mark: impl FnMut(egui::Id, pcbcraft_engine::SheetTarget, Point, &dyn Fn() -> String)) {
    let mut pins = |key: &str, rule: &str, net: &str, pins: &[erc::undriven_input::ReceiverPin]| {
        for pin in pins {
            for at in &pin.appearances {
                let id = egui::Id::unique(("erc_finding_net", key, &pin.target.part, &pin.target.terminal, &at.symbol));
                mark(id, at.sheet, at.at, &|| format!("ERC: {} pin {} · {} · {net}", pin.reference, pin.target.terminal, rule_label(rule)));
            }
        }
    };
    for finding in report.undriven_input().into_iter().flat_map(|check| &check.findings) {
        pins(&finding.key, finding.rule, &finding.net_name, &finding.receivers);
    }
    for finding in report.multiply_driven().into_iter().flat_map(|check| &check.findings) {
        pins(&finding.key, finding.rule, &finding.net_name, &finding.drivers);
    }
    for finding in report.missing_pull().into_iter().flat_map(|check| &check.findings) {
        pins(&finding.key, finding.rule, &finding.net_name, &finding.open_pins);
    }
    for finding in [report.single_pin_net(), report.passive_only_net()].into_iter().flatten().flat_map(|check| &check.findings) {
        pins(&finding.key, finding.rule, &finding.net_name, &finding.pins);
    }
    for finding in report.multiple_net_names().into_iter().flat_map(|check| &check.findings) {
        for anchor in &finding.anchors {
            let id = egui::Id::unique(("erc_finding_net_name", &finding.key, &anchor.object, anchor.at.x_nm, anchor.at.y_nm));
            mark(id, anchor.sheet, anchor.at, &|| format!("ERC: {} · {}", finding.names.join(" / "), rule_label(finding.rule)));
        }
    }
    for finding in report.label_names().into_iter().flat_map(|check| &check.findings) {
        for usage in &finding.names {
            for at in &usage.placements {
                let id = egui::Id::unique(("erc_finding_label_name", &finding.key, &usage.name, &at.object, at.at.x_nm, at.at.y_nm));
                mark(id, at.sheet, at.at, &|| format!("ERC: {} · {}", usage.name, rule_label(finding.rule)));
            }
        }
    }
    for finding in report.no_connect().into_iter().flat_map(|check| &check.findings) {
        for at in &finding.appearances {
            let id = egui::Id::unique(("erc_finding_pin", &finding.key, &at.symbol, at.at.x_nm, at.at.y_nm));
            mark(id, at.sheet, at.at, &|| {
                let name = project.component_by_id(&finding.target.part).map_or(finding.target.part.as_str(), PartInstance::reference);
                format!("ERC: {name} pin {} · {}", finding.target.terminal, rule_label(finding.rule))
            });
        }
    }
    for finding in report.no_connect().into_iter().flat_map(|check| &check.wire_findings) {
        let id = egui::Id::unique(("erc_finding_wire", finding.rule, &finding.target.junction));
        mark(id, finding.appearance.sheet, finding.appearance.at, &|| format!("ERC: wire end · {}", rule_label(finding.rule)));
    }
    for finding in report.pin_conflict().into_iter().flat_map(|check| &check.findings) {
        for (index, member) in finding.members.iter().enumerate() {
            for (sheet, at, symbol) in member_positions(member) {
                let id = egui::Id::unique(("erc_finding_conflict", &finding.key, index, symbol));
                mark(id, sheet, at, &|| format!("ERC: {} · {} · {}", member_name(member), rule_label(finding.rule), finding.net));
            }
        }
    }
    for finding in report.bus().into_iter().flat_map(|check| &check.findings) {
        let id = egui::Id::unique(("erc_finding_bus", &finding.key, finding.sheet.id()));
        mark(id, finding.sheet, finding.at, &|| format!("ERC: {}", rule_label(finding.rule)));
    }
    for finding in report.hierarchy_pairing().into_iter().flat_map(|check| &check.findings) {
        let id = egui::Id::unique(("erc_finding_label", &finding.key));
        mark(id, finding.appearance.sheet, finding.appearance.at, &|| format!("ERC: {} · {}", finding.name, rule_label(finding.rule)));
    }
    let ratings = report.voltage_rating().into_iter().flat_map(|check| &check.findings);
    let ratings = ratings.map(|finding| (&finding.key, finding.rule, &finding.reference, &finding.appearances));
    let polarity = report.capacitor_polarity().into_iter().flat_map(|check| &check.findings);
    let polarity = polarity.map(|finding| (&finding.key, finding.rule, &finding.reference, &finding.appearances));
    for (key, rule, reference, appearances) in ratings.chain(polarity) {
        for at in appearances {
            let id = egui::Id::unique(("erc_finding_part", key, &at.symbol));
            mark(id, at.sheet, at.at, &|| format!("ERC: {reference} · {}", rule_label(rule)));
        }
    }
}

/// Keep the report's order and only its retained places. A shared pin is one member but can
/// appear on several units. Borrow the symbol so painting doesn't build selections each frame.
fn member_positions(member: &erc::pin_conflict::Member) -> impl Iterator<Item = (pcbcraft_engine::SheetTarget, Point, Option<&str>)> {
    let (pins, interface) = match &member.endpoint {
        Endpoint::Pin { appearances, .. } => (appearances.as_slice(), None),
        Endpoint::SheetPin { sheet, at, .. } | Endpoint::HierarchicalLabel { sheet, at, .. } => (&[][..], Some((*sheet, *at, None))),
    };
    pins.iter().map(|pin| (pin.sheet, pin.at, Some(pin.symbol.as_str()))).chain(interface)
}

/// How the report and the canvas name a pin conflict's endpoint.
fn member_name(member: &erc::pin_conflict::Member) -> String {
    match &member.endpoint {
        Endpoint::Pin { reference, terminal, .. } => format!("{reference} pin {terminal}"),
        Endpoint::SheetPin { name, .. } => format!("sheet pin {name}"),
        Endpoint::HierarchicalLabel { name, .. } => format!("label {name}"),
    }
}

/// Paint canvas markers for the located findings of a current ERC report on the displayed sheet,
/// and a ring around the places of the report window's current row. Never draws stale findings,
/// scans only the bounded report lists, keeps pointer hit-testing clear of pins and wire ends,
/// and shows a non-blocking tooltip only on idle canvas hover. Findings at one place share a
/// diamond; each keeps its own accessible label.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_erc_markers(
    ui: &mut Ui,
    painter: &Painter,
    canvas: &egui::Response,
    project: &Project,
    revision: u64,
    camera: &Camera,
    rect: Rect,
    findings: &CanvasFindings,
    show_tooltips: bool,
) {
    let report = &*findings.report;
    if report.status(project.id(), revision) != erc::Status::Current {
        return;
    }
    let sheet = project.sheet_target();
    let ink = Tokens::get().error;
    let fill = ink.gamma_multiply(0.18);
    let r = (camera.unit_step() * 0.42).clamp(4.5, 9.0);
    let hover_pos = if show_tooltips { canvas.hover_pos() } else { None };
    let mut drawn = std::collections::BTreeSet::new();
    let mut hovered_tip: Option<(f32, Rect, String)> = None;
    located(report, project, |id, on, at, label| {
        let center = camera.screen(at, rect);
        if on != sheet || !rect.contains(center) {
            return;
        }
        if drawn.insert((at.x_nm, at.y_nm)) {
            erc_diamond(painter, center, r, fill, ink);
        }
        let marker_rect = Rect::from_center_size(center, vec2(16., 16.));
        register_marker_label(ui, marker_rect, ui.scope_id().with(id), label);
        if let Some(pointer) = hover_pos
            && marker_rect.contains(pointer)
        {
            let distance = center.distance_sq(pointer);
            match &mut hovered_tip {
                Some((best, at, text)) if *at == marker_rect && *best == distance => {
                    text.push('\n');
                    text.push_str(&label());
                }
                Some((best, ..)) if *best <= distance => {}
                _ => hovered_tip = Some((distance, marker_rect, label())),
            }
        }
    });
    for (_, at) in findings.current.iter().filter(|(on, _)| *on == sheet) {
        let center = camera.screen(*at, rect);
        if rect.contains(center) {
            painter.circle_stroke(center, r * 2.0, Stroke::new(2.5, Tokens::drawing().schematic_highlight));
        }
    }
    if let Some((_, mut tip_rect, tip_label)) = hovered_tip
        && egui::Tooltip::should_show_tooltip(canvas, false)
    {
        if let Some(to_global) = ui.ctx().layer_transform_to_global(canvas.layer_id) {
            tip_rect = to_global * tip_rect;
        }
        egui::Tooltip::always_open(ui.ctx().clone(), canvas.layer_id, canvas.id, egui::PopupAnchor::ParentRect(tip_rect)).show(|ui| {
            let max_width = ui.spacing().tooltip_width;
            ui.set_max_width(max_width);
            let color = ui.visuals().text_color();
            let font = egui::TextStyle::Body.resolve(ui.style());
            let galley = ui.painter().layout(tip_label, font, color, max_width);
            let (_, rect) = ui.allocate_space(galley.size());
            ui.painter().galley(rect.min, galley, color);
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
        erc::hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL => "Hierarchical label has no parent sheet placement",
        erc::undriven_input::RULE_ID => "Net with inputs has no driver",
        erc::multiply_driven::RULE_ID => "Net has conflicting drivers",
        erc::pin_conflict::RULE_ID => "Connection types conflict",
        erc::voltage_rating::VOLTAGE_RATING_EXCEEDED => "Voltage rating exceeded",
        erc::capacitor_polarity::RULE_ID => "Reversed capacitor",
        erc::multiple_net_names::RULE_ID => "Net has more than one name",
        label_names::CASE_ONLY => "Names differ only in case",
        label_names::LOCAL_GLOBAL => "Same name used by local and global labels",
        label_names::LONE_GLOBAL => "Global label used only once",
        erc::missing_pull::RULE_ID => "Open-collector/emitter net has no pull resistor",
        "single_pin_net" => "Net has only one pin",
        "passive_only_net" => "Net has only passive pins",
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

/// Formats report records as rows, naming parts by their references.
struct Rows<'a> {
    project: Option<&'a Project>,
}

impl<'a> Rows<'a> {
    fn new(project: Option<&'a Project>) -> Self {
        Self { project }
    }

    fn reference<'b>(&self, part: &'b str) -> &'b str
    where
        'a: 'b,
    {
        self.project.and_then(|project| component_reference(project, part)).unwrap_or(part)
    }

    /// A pin finding, or a marker that agrees with the circuit when there is no `issue`.
    fn pin(&self, target: &no_connect::Target, appearances: &[Appearance], issue: Option<&'static str>) -> Row {
        let reference = self.reference(&target.part);
        let label = format!("{reference} pin {}", target.terminal);
        Row {
            key: format!("marker:{}/{}", target.part, target.terminal),
            section: Section::Markers,
            subject: Subject { component: Some(reference.to_owned()), pin: Some(target.terminal.clone()), ..Default::default() },
            target: Some(Attachment::Pin(target.clone())),
            summary: format!("{label} · {}", issue.map_or("Intentionally unconnected", rule_label)),
            label,
            positions: appearances.iter().map(Navigation::from).collect(),
            issue,
            waiver: None,
        }
    }

    /// The same for a wire end.
    fn wire_end(target: &WireTarget, appearance: &WireAppearance, issue: Option<&'static str>) -> Row {
        Row {
            key: format!("marker:{target:?}"),
            section: Section::Markers,
            subject: Subject { wire_end: target.endpoint(), ..Default::default() },
            target: Some(Attachment::WireEnd(target.clone())),
            label: "wire end".into(),
            summary: format!("wire end · {}", issue.map_or("Intentionally unconnected", rule_label)),
            positions: vec![Navigation::from(appearance)],
            issue,
            waiver: None,
        }
    }

    /// A part whose rating or polarity could not be compared.
    fn unchecked(rule: &str, part: &str, reference: &str, message: &str, appearances: &[Appearance]) -> Row {
        Row {
            // References can repeat before annotation or after merging two schematics.
            key: format!("unchecked:{rule}/{part}"),
            section: Section::NotChecked,
            target: None,
            label: reference.to_owned(),
            summary: message.to_owned(),
            subject: Subject { component: Some(reference.to_owned()), ..Default::default() },
            positions: appearances.iter().map(Navigation::from).collect(),
            issue: None,
            waiver: None,
        }
    }

    /// Describe one finding of any rule, without an action for waivers.
    fn finding(&self, finding: &Finding) -> Row {
        let row = |severity: &str, label: String, summary: String, subject, positions, rule| Row {
            key: String::new(),
            section: Section::of(severity),
            target: None,
            label,
            summary,
            subject,
            positions,
            issue: Some(rule),
            waiver: None,
        };
        let component = |reference: &str| Subject { component: Some(reference.to_owned()), ..Default::default() };
        let on_net = |net: &str, pins: &[erc::undriven_input::ReceiverPin], total_members| Subject {
            net: Some(net.to_owned()),
            members: pins.iter().take(MAX_MEMBERS).map(|pin| format!("{} pin {}", pin.reference, pin.target.terminal)).collect(),
            total_members,
            ..Default::default()
        };
        match finding {
            Finding::Pin(finding) => {
                Row { section: Section::of(finding.severity), ..self.pin(&finding.target, &finding.appearances, Some(finding.rule)) }
            }
            Finding::WireEnd(finding) => {
                Row { section: Section::of(finding.severity), ..Self::wire_end(&finding.target, &finding.appearance, Some(finding.rule)) }
            }
            Finding::Bus(finding) => {
                let label = if finding.rule.starts_with("bus_entry") { "bus entry" } else { "bus" };
                // A label conflict lists the labels by identity, which says nothing here.
                let named = !finding.names.is_empty() && finding.rule != "bus_label_conflict";
                let names = if named { format!(" ({})", finding.names.join(", ")) } else { String::new() };
                let position = Navigation { sheet: finding.sheet, selection: Selection::default(), at: finding.at };
                let summary = format!("{label} · {}{names}", rule_label(finding.rule));
                row(finding.severity, label.into(), summary, Subject::default(), vec![position], finding.rule)
            }
            Finding::HierarchyPairing(finding) => {
                let label = format!("{} ({})", finding.name, finding.child.sheet.path);
                let summary = format!("{label} · {}", rule_label(finding.rule));
                row(finding.severity, label, summary, Subject::default(), vec![Navigation::from(&finding.appearance)], finding.rule)
            }
            Finding::UndrivenInput(finding) => {
                let label = finding.net_name.clone();
                let summary = format!("{label} · No driver for {} input pin(s) (warning)", finding.total_receivers);
                let positions = finding.receivers.iter().flat_map(|pin| &pin.appearances).map(Navigation::from).collect();
                let subject = on_net(&finding.net_name, &finding.receivers, finding.total_receivers);
                row(finding.severity, label, summary, subject, positions, finding.rule)
            }
            Finding::MultiplyDriven(finding) => {
                let label = finding.net_name.clone();
                let severity = finding.severity.as_str();
                let summary = format!("{label} · {} conflicting drivers ({severity})", finding.total_drivers);
                let positions = finding.drivers.iter().flat_map(|pin| &pin.appearances).map(Navigation::from).collect();
                row(severity, label, summary, on_net(&finding.net_name, &finding.drivers, finding.total_drivers), positions, finding.rule)
            }
            Finding::PinConflict(finding) => {
                let positions = finding
                    .members
                    .iter()
                    .flat_map(member_positions)
                    .map(|(sheet, at, symbol)| Navigation {
                        sheet,
                        at,
                        selection: symbol.map(|id| Selection::one_symbol(id.to_owned())).unwrap_or_default(),
                    })
                    .collect();
                let reason = finding.reason.unwrap_or("Conflicting connection types");
                let severity = finding.severity.as_str();
                let summary = format!("{severity} · {} · {} · {} endpoints · {reason}", finding.cell, finding.net, finding.total_members);
                let subject = Subject {
                    net: Some(finding.net.clone()),
                    members: finding.members.iter().take(MAX_MEMBERS).map(member_name).collect(),
                    total_members: finding.total_members,
                    ..Default::default()
                };
                row(severity, "pin conflict".into(), summary, subject, positions, finding.rule)
            }
            Finding::CapacitorPolarity(finding) => {
                let positions = finding.appearances.iter().map(Navigation::from).collect();
                let (reference, message) = (finding.reference.clone(), finding.message.clone());
                row(finding.severity, reference, message, component(&finding.reference), positions, finding.rule)
            }
            Finding::VoltageRating(finding) => {
                let positions = finding.appearances.iter().map(Navigation::from).collect();
                let (reference, message) = (finding.reference.clone(), finding.message.clone());
                row(finding.severity, reference, message, component(&finding.reference), positions, finding.rule)
            }
            Finding::MultipleNetNames(finding) => {
                let label = finding.names.join(" / ");
                let summary = format!(
                    "{label} · resolved as {} ({}) · {} ({})",
                    finding.net_name,
                    finding.resolution,
                    rule_label(finding.rule),
                    finding.severity
                );
                let subject = Subject { net: Some(finding.net_name.clone()), ..Default::default() };
                row(finding.severity, label, summary, subject, finding.anchors.iter().map(Navigation::from).collect(), finding.rule)
            }
            Finding::LabelNames(finding) => {
                let names = finding.names.iter().map(|usage| usage.name.as_str()).collect::<Vec<_>>().join(", ");
                let summary = format!("{names} · {} ({})", rule_label(finding.rule), finding.severity);
                let label = finding.names.first().map(|usage| usage.name.clone()).unwrap_or_default();
                let positions = finding.names.iter().flat_map(|usage| &usage.placements).map(Navigation::from).collect();
                row(finding.severity, label, summary, Subject::default(), positions, finding.rule)
            }
            Finding::MissingPull(finding) => {
                let label = finding.net_name.clone();
                let summary = format!("{label} · {} open-collector/emitter pin(s) without a pull resistor (warning)", finding.total_open_pins);
                let positions = finding.open_pins.iter().flat_map(|pin| &pin.appearances).map(Navigation::from).collect();
                let subject = on_net(&finding.net_name, &finding.open_pins, finding.total_open_pins);
                row(finding.severity, label, summary, subject, positions, finding.rule)
            }
            Finding::NetPopulation(finding) => {
                let label = finding.net_name.clone();
                let summary = if finding.rule == erc::SINGLE_PIN_NET.id {
                    format!("{label} · Only one pin (warning)")
                } else {
                    format!("{label} · {} passive pins only (warning)", finding.total_pins)
                };
                let positions = finding.pins.iter().flat_map(|pin| &pin.appearances).map(Navigation::from).collect();
                let subject = on_net(&finding.net_name, &finding.pins, finding.total_pins);
                row(finding.severity, label, summary, subject, positions, finding.rule)
            }
        }
    }

    /// A finding that counts, which can be waived.
    fn open(&self, key: &str, sheet: Option<uuid::Uuid>, finding: &Finding) -> Row {
        let id = FindingId { key: key.into(), sheet };
        Row { key: row_key("finding", &id), waiver: Some(Waiver::Add(id)), ..self.finding(finding) }
    }

    /// An accepted finding with its reason.
    fn waived(&self, Waived { id, reason, finding }: &Waived) -> Row {
        let row = self.finding(finding);
        Row {
            key: row_key("waived", id),
            section: Section::Waived,
            target: None,
            summary: format!("Waived · {}", row.summary),
            waiver: Some(Waiver::Remove(id.clone(), reason.clone())),
            ..row
        }
    }

    /// A waiver that does not apply. Its finding may be gone, so the key alone says what it was.
    fn stale(&self, StaleWaiver { status, waiver }: &StaleWaiver) -> Row {
        let status = match status {
            Stale::Changed => "Circuit changed since the waiver",
            Stale::NotFound => "Waived finding no longer found",
        };
        let mut key = waiver.finding.key.splitn(3, '/');
        let rule = rule_label(key.next().unwrap_or_default());
        let part = key.next().and_then(|part| self.project.and_then(|project| component_reference(project, part)));
        let subject = match (part, key.next()) {
            (Some(part), Some(pin)) => format!("{part} pin {pin} · "),
            (Some(part), None) => format!("{part} · "),
            (None, _) => String::new(),
        };
        let summary = format!("{status} · {subject}{rule}");
        Row {
            key: row_key("stale", &waiver.finding),
            section: Section::Stale,
            target: None,
            label: String::new(),
            summary,
            subject: Subject::default(),
            positions: Vec::new(),
            issue: None,
            waiver: Some(Waiver::Remove(waiver.finding.clone(), waiver.reason.clone())),
        }
    }

    /// Every row of a report: the findings and markers of each rule, parts whose rating could not
    /// be compared, then the waived findings and the waivers that do not apply.
    fn of(&self, report: &erc::Report) -> Vec<Row> {
        let mut rows = Vec::new();
        if let Some(conflicts) = report.pin_conflict() {
            rows.extend(conflicts.findings.iter().enumerate().map(|(index, found)| Row {
                label: format!("pin conflict {}", index + 1),
                ..self.open(&found.key, None, &Finding::PinConflict(found.clone()))
            }));
        }
        if let Some(buses) = report.bus() {
            rows.extend(buses.findings.iter().map(|found| self.open(&found.key, Some(found.sheet.id()), &Finding::Bus(found.clone()))));
        }
        if let Some(check) = report.no_connect() {
            let confirmed = check.markers.iter().filter(|marker| marker.issues.is_empty());
            let confirmed_ends = check.wire_markers.iter().filter(|marker| marker.issues.is_empty());
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::Pin(found.clone()))));
            rows.extend(confirmed.map(|marker| self.pin(&marker.target, &marker.appearances, None)));
            rows.extend(check.wire_findings.iter().map(|found| self.open(&found.key, None, &Finding::WireEnd(found.clone()))));
            rows.extend(confirmed_ends.map(|marker| Self::wire_end(&marker.target, &marker.appearance, None)));
        }
        if let Some(pairing) = report.hierarchy_pairing() {
            rows.extend(pairing.findings.iter().map(|found| self.open(&found.key, None, &Finding::HierarchyPairing(found.clone()))));
        }
        if let Some(check) = report.undriven_input() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::UndrivenInput(found.clone()))));
        }
        if let Some(check) = report.multiply_driven() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::MultiplyDriven(found.clone()))));
        }
        if let Some(check) = report.multiple_net_names() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::MultipleNetNames(found.clone()))));
        }
        if let Some(check) = report.missing_pull() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::MissingPull(found.clone()))));
        }
        for check in [report.single_pin_net(), report.passive_only_net()].into_iter().flatten() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::NetPopulation(found.clone()))));
        }
        if let Some(check) = report.label_names() {
            rows.extend(check.findings.iter().map(|found| self.open(&found.key, None, &Finding::LabelNames(found.clone()))));
        }
        if let Some(ratings) = report.voltage_rating() {
            rows.extend(ratings.findings.iter().map(|found| self.open(&found.key, None, &Finding::VoltageRating(found.clone()))));
            rows.extend(ratings.not_checked.iter().map(|p| Self::unchecked("rating", &p.part, &p.reference, &p.message, &p.appearances)));
        }
        if let Some(polarity) = report.capacitor_polarity() {
            rows.extend(polarity.findings.iter().map(|found| self.open(&found.key, None, &Finding::CapacitorPolarity(found.clone()))));
            rows.extend(polarity.not_checked.iter().map(|p| Self::unchecked("polarity", &p.part, &p.reference, &p.message, &p.appearances)));
        }
        rows.extend(report.waived.iter().map(|waived| self.waived(waived)));
        rows.extend(report.stale_waivers.iter().map(|stale| self.stale(stale)));
        rows
    }
}

/// Identify a row by the finding it is about and the group it belongs to.
fn row_key(group: &str, FindingId { key, sheet }: &FindingId) -> String {
    format!("{group}:{key}@{}", sheet.unwrap_or_default())
}

/// The counts above the groups: what ran, what it found and what the lists leave out.
fn summary_lines(ran: &erc::Report, waived: usize) -> Vec<String> {
    let (no_connect, conflicts, polarity) = (ran.no_connect(), ran.pin_conflict(), ran.capacitor_polarity());
    // Without a part to compare, the report does not claim that ratings were checked.
    let ratings = ran.voltage_rating().filter(|report| report.total_within_limit + report.total_findings + report.total_not_checked > 0);
    let rule_titles = ran
        .rules
        .iter()
        .filter(|rule| match &rule.result {
            erc::RuleResult::VoltageRating(_) => ratings.is_some(),
            erc::RuleResult::PassiveOnlyNetCheck(report) => report.enabled,
            _ => true,
        })
        .map(|rule| rule.title)
        .collect::<Vec<_>>()
        .join(" · ");
    let total_markers = no_connect.map_or(0, |report| report.total_markers);
    let mut lines =
        vec![format!("Revision {} · {rule_titles}", ran.revision), format!("No-connect markers: {total_markers} · Findings: {}", ran.total_findings)];
    if let Some(conflicts) = conflicts {
        lines.push(format!("Pin conflicts · Errors: {} · Warnings: {}", conflicts.error_count, conflicts.warning_count));
        if conflicts.findings.len() < conflicts.total_findings {
            lines.push(format!("Showing {} of {} pin conflicts.", conflicts.findings.len(), conflicts.total_findings));
        }
    }
    let labels = ran.label_names();
    if let Some(labels) = labels.filter(|report| report.total_findings > 0) {
        lines.push(format!("{}: {}", erc::LABEL_NAMES.title, labels.total_findings));
    }
    let omitted = |finding: &label_names::Finding| {
        finding.names.len() < finding.total_names || finding.names.iter().any(|u| u.placements.len() < u.total_placements)
    };
    let waived_omitted = ran.waived.iter().any(|w| matches!(&w.finding, Finding::LabelNames(finding) if omitted(finding)));
    if labels.is_some_and(|report| report.truncated || report.findings.iter().any(omitted)) || waived_omitted {
        lines.push("Some label findings, names or placements are omitted.".into());
    }
    let not_checked = ratings.map_or(0, |report| report.total_not_checked);
    if let Some(ratings) = ratings {
        let (within, over) = (ratings.total_within_limit, ratings.total_findings);
        lines.push(format!("Voltage ratings: {within} within limit · {over} over · {not_checked} not checked"));
    }
    let unchecked_polarity = polarity.map_or(0, |report| report.total_not_checked);
    if let Some(report) = polarity.filter(|report| report.total_not_checked > 0 || report.total_findings > 0) {
        let (reversed, shown) = (report.total_findings, report.not_checked.len());
        lines.push(format!("Capacitor polarity: {reversed} reversed · {unchecked_polarity} not checked ({shown} shown)"));
    }
    // Accepted findings and waivers that no longer apply are not "no problems".
    let stale = ran.stale_waivers.len();
    if waived + stale > 0 {
        let shortened = if ran.waived_truncated { " (detail shortened)" } else { "" };
        lines.push(format!("Waived: {waived}{shortened} · Stale waivers: {stale}"));
    }
    if ran.total_findings + total_markers + not_checked + unchecked_polarity + waived + stale == 0 {
        lines.push("No problems found.".into());
    }
    if ran.rules.iter().any(|rule| rule.truncated) {
        let shown_markers = no_connect.map_or(0, |report| report.markers.len() + report.wire_markers.len());
        let shown_findings = no_connect.map_or(0, |report| report.findings.len() + report.wire_findings.len())
            + ran.bus().map_or(0, |report| report.findings.len())
            + ran.hierarchy_pairing().map_or(0, |report| report.findings.len())
            + conflicts.map_or(0, |report| report.findings.len())
            + ran.multiply_driven().map_or(0, |report| report.findings.len())
            + ran.undriven_input().map_or(0, |report| report.findings.len())
            + polarity.map_or(0, |report| report.findings.len())
            + ran.multiple_net_names().map_or(0, |report| report.findings.len())
            + ran.label_names().map_or(0, |report| report.findings.len())
            + ratings.map_or(0, |report| report.findings.len())
            + ran.missing_pull().map_or(0, |report| report.findings.len())
            + ran.single_pin_net().map_or(0, |report| report.findings.len())
            + ran.passive_only_net().map_or(0, |report| report.findings.len());
        lines.push(format!("Showing {shown_markers} marker records and {shown_findings} findings."));
        // Unchecked parts are not findings, so their own list says when it is cut short.
        if let Some(ratings) = ratings.filter(|report| report.not_checked.len() < report.total_not_checked) {
            lines.push(format!("Showing {} of {} parts not checked.", ratings.not_checked.len(), ratings.total_not_checked));
        }
    }
    lines
}

/// The live target of a row's waiver button. A bus finding needs its sheet to be unique.
fn waiver_target(action: &str, FindingId { key, sheet }: &FindingId) -> String {
    let sheet = sheet.map(|sheet| format!("@{sheet}")).unwrap_or_default();
    format!("{}:{action}:{key}{sheet}", crate::dialog_target!("no_connect_check"))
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

    /// Current ERC findings to show as canvas markers. Returns `None` while stale or when Live ERC
    /// is off and the report window is closed, so old findings never appear as current.
    pub(crate) fn erc_canvas_report(&self) -> Option<CanvasFindings> {
        if !self.preferences.live_erc && self.erc_report.is_none() {
            return None;
        }
        let (report, status) = self.session.erc_report()?;
        if status != erc::Status::Current {
            return None;
        }
        let cached = self.erc_report.as_ref().and_then(|window| window.cached.as_ref()).filter(|cached| Arc::ptr_eq(&cached.report, &report));
        let row = cached.and_then(|cached| cached.rows.get(cached.current.as_ref()?.0));
        let current = row.map(|row| row.positions.iter().map(|at| (at.sheet, at.at)).collect()).unwrap_or_default();
        Some(CanvasFindings { report, current })
    }

    /// Start ERC as a background snapshot run and show the report window at once. The run changes
    /// no project data, history or revision; when it finishes on an unchanged schematic its report
    /// is the session's, the one MCP's `schematic.erc_report` returns.
    pub(super) fn run_erc(&mut self) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        self.run_erc_with(source, false, erc::Severity::Ignore);
    }

    /// Start ERC with the requested strict-mode setting and lone-label severity and show the
    /// report window at once.
    pub(super) fn run_erc_with(&mut self, source: ViewInput, strict: bool, severity: erc::Severity) {
        self.message = self.erc.start_with(&self.session, strict, erc::Severities { lone_global_label: severity }).err();
        if self.message.is_none() {
            if let Some(report) = self.erc_report.as_mut() {
                report.next_lone_label = None;
            }
            self.show_erc_report(source);
        }
    }

    /// Open the report window for a sheet view, or bring the open one forward as it is.
    pub(super) fn show_erc_report(&mut self, source: ViewInput) {
        let project = self.session.project().map(Project::id);
        let report = self.erc_report.get_or_insert_with(|| Box::new(Inspection::new(source, project)));
        report.source = source;
        report.raise = true;
        report.focused = true;
    }

    /// Where the report window covers the main host's canvases, as last drawn.
    pub(super) fn erc_report_rect(&self) -> Option<Rect> {
        let report = self.erc_report.as_ref().filter(|_| !self.home && self.views.host == self.views.main)?;
        report.rect.is_positive().then_some(report.rect)
    }

    /// Whether the report window takes input: nothing modal is open over it.
    fn erc_report_enabled(&self) -> bool {
        matches!(self.dialog, Dialog::None) && !self.parts.is_modal() && !self.project_action_pending()
    }

    /// Take Escape for the report window when the person last worked there. A menu, text field,
    /// drag or canvas tool in use keeps it. Call before the canvas reads its keys.
    pub(super) fn take_erc_escape(&mut self, ctx: &egui::Context) {
        let active = &self.views.active;
        let busy = active.schematic.tool.is_some()
            || active.schematic.text_edit.is_some()
            || active.schematic.clipboard.active()
            || (active.workspace == Workspace::Board && (crate::board_clipboard::busy(&active.board) || active.board.drc.pending()))
            || self.parts.is_dragging()
            || ctx.dragged_id().is_some();
        if self.home || self.views.host != self.views.main || busy || !self.erc_report_enabled() {
            return;
        }
        let Some(report) = self.erc_report.as_mut().filter(|report| report.focused) else { return };
        if ctx.input(|input| input.focused) && !egui::Popup::is_any_open(ctx) && !ctx.text_edit_focused() {
            report.dismiss |= ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        }
    }

    /// Draw the open report window over the main host, leaving the schematic usable beside it.
    /// Rows and wording follow only the report's status, as MCP's `schematic.erc_report` does: a
    /// report from an older revision keeps its rows for reading, dimmed and without actions, and
    /// asks for a rerun. Show, Remove marker and Run again require current sheet input, preferring
    /// the source, then the active view, then another open schematic. Navigation focuses the target
    /// host and leaves the window open; nothing here edits the document except the explicit Remove
    /// marker and waiver actions, ordinary revision-checked edits.
    /// Waived findings and stale waivers are counted apart; "No problems found." needs none of them.
    pub(super) fn erc_report_window(&mut self, ctx: &egui::Context) {
        if self.home || self.erc_report.is_none() {
            return;
        }
        if self.views.host != self.views.main {
            // A detached window asked for the report, which belongs to the main one.
            if self.erc_report.as_ref().is_some_and(|report| report.raise) {
                let main = crate::editor_windows::viewport(self.views.main);
                ctx.send_viewport_cmd_to(main, egui::ViewportCommand::Focus);
                ctx.request_repaint_of(main);
            }
            return;
        }
        let Some(mut inspection) = self.erc_report.take() else { return };
        if inspection.project != self.session.project().map(Project::id) {
            self.erc.clear_notice();
            return;
        }
        let input = self
            .views
            .view(inspection.source.view())
            .and_then(|view| view.sheet_input(&self.session))
            .or_else(|| self.views.active.sheet_input(&self.session))
            .or_else(|| self.views.hosts.values().find_map(|host| host.layout.find_view(&mut |id| self.views.view(id)?.sheet_input(&self.session))));
        if let Some(source) = input {
            inspection.source = source;
        }
        let ran = self.session.erc_report();
        let current = ran.as_ref().is_some_and(|(_, status)| *status == erc::Status::Current);
        let used_lone_label = ran.as_ref().map_or(erc::Severity::Ignore, |(report, _)| report.severities.lone_global_label);
        inspection.refresh(ran.as_ref().map(|(report, _)| report), current, self.session.snapshot());
        let pending = self.erc.pending();
        let ready = input.is_some() && pending.is_none();
        let enabled = self.erc_report_enabled();
        let raise = inspection.raise;
        let request = Request {
            strict: ran.as_ref().is_some_and(|(report, _)| report.strict),
            lone_label: inspection.next_lone_label.unwrap_or(used_lone_label),
            ..Default::default()
        };
        let mut state = (inspection, request);
        let shown = report_window::show(
            ctx,
            "erc_report",
            "Electrical rules check",
            enabled,
            raise,
            &mut state,
            |ui, (inspection, request)| {
                // Reserve a steady status line so starting, canceling or finishing a run does not
                // move the rows under the pointer.
                let status_height = ui.text_style_height(&egui::TextStyle::Body);
                let status = egui::Layout::left_to_right(egui::Align::Center);
                ui.allocate_ui_with_layout(vec2(ui.available_width(), status_height), status, |ui| {
                    ui.set_min_height(status_height);
                    if let Some(revision) = pending {
                        let text = match self.erc.progress() {
                            Some(p) => format!("Checking revision {revision} · {} {}/{}", p.stage, p.completed, p.total),
                            None => format!("Checking revision {revision}"),
                        };
                        ui.add(egui::Label::new(shell::dim(text)).truncate());
                    } else if let Some(notice) = self.erc.notice() {
                        ui.add(egui::Label::new(shell::dim(notice)).truncate());
                    }
                });
                match &ran {
                    Some((ran, _)) if !current => {
                        let rerun = if pending.is_none() { " Run again to refresh." } else { "" };
                        ui.add(egui::Label::new(shell::error(format!("The schematic changed since this check.{rerun}"))).wrap());
                        let now = self.session.revision();
                        ui.add(egui::Label::new(shell::dim(format!("Checked revision {} · current revision {now}", ran.revision))).wrap());
                    }
                    Some(_) => {}
                    None => {
                        ui.label(shell::dim("Not run"));
                    }
                }
                if input.is_none() {
                    ui.label(shell::dim("Open a schematic view to navigate."));
                }
                let Inspection { cached, list, generation, .. } = &mut **inspection;
                let Some(cached) = cached else { return };
                let CachedRows { report, rows, groups, lines, current: selected, .. } = &*cached;
                let rows_shown = List {
                    scope: "erc_report",
                    // Counts of an older check would read as the state of this schematic.
                    lines: if current { lines.as_slice() } else { &[] },
                    groups,
                    rows: rows.len(),
                    generation: *generation,
                    current: selected.as_ref().map(|(index, _)| *index),
                    enabled: current && ready,
                };
                let entry = |index: usize| {
                    let row = &rows[index];
                    Entry {
                        text: &row.summary,
                        note: match &row.waiver {
                            Some(Waiver::Remove(_, reason)) => Some(reason.as_str()),
                            _ => None,
                        },
                        detail: selected.as_ref().filter(|(at, _)| *at == index).map(|(_, detail)| detail.as_str()),
                        selectable: !row.label.is_empty(),
                        actions: true,
                    }
                };
                let clicked = report_window::list(ui, list, rows_shown, entry, |ui, index| {
                    row_actions(ui, report, &rows[index], index, current, input.filter(|_| ready), request);
                });
                request.show = request.show.or(clicked);
            },
            |ui, (_, request)| {
                ui.add_enabled_ui(ready, |ui| lone_label_severity_choice(ui, &mut request.lone_label));
                if request.lone_label != used_lone_label {
                    ui.label(shell::dim("Run again to apply the selected severity."));
                }
                request.rerun = controls::named_button(ui, ready, "Run again", "erc_report:run_again").clicked();
                request.rerun |= ui.add_enabled_ui(ready, |ui| controls::checkbox(ui, &mut request.strict, "Strict (passive-only nets)").changed()).inner;
                let ratings = crate::dialog_target!("no_connect_check", "voltage_ratings");
                request.ratings = controls::named_button(ui, ready, "Voltage ratings…", ratings).clicked();
                request.close = controls::named_button(ui, true, "Close", "erc_report:close").clicked();
            },
        );
        let (mut inspection, request) = state;
        self.erc.set_sizing_pass(shown.sizing);
        inspection.rect = shown.rect;
        if !shown.sizing {
            inspection.raise = false;
        }
        if enabled {
            inspection.focused = shown.pressed.unwrap_or(inspection.focused || (shown.focused && !inspection.had_keyboard));
            inspection.had_keyboard = shown.focused;
        }
        // An Escape from before the window was first painted was not meant for it.
        let escape = std::mem::take(&mut inspection.dismiss) && inspection.painted;
        inspection.painted |= !shown.sizing;
        let frame = ctx.cumulative_frame_nr();
        if escape || shown.close || request.close {
            if pending.is_some() {
                // The first Close or Escape stops the run; the window stays to say so, even if
                // egui replays this frame on a second pass.
                self.erc.cancel();
                inspection.canceled_frame = Some(frame);
            } else if inspection.canceled_frame != Some(frame) {
                self.erc.clear_notice();
                self.repaint_editors(ctx);
                return;
            }
            self.erc_report = Some(inspection);
            self.repaint_editors(ctx);
            return;
        }
        inspection.next_lone_label = (request.lone_label != used_lone_label && !(request.rerun && ready)).then_some(request.lone_label);
        let place = request.show.and_then(|index| {
            let cached = inspection.cached.as_mut()?;
            let key = cached.rows.get(index)?.key.clone();
            cached.locate(Some(&key));
            inspection.current = Some(key);
            cached.rows.get(index)?.positions.first().cloned()
        });
        self.erc_report = Some(inspection);
        self.act_on_erc_report(ctx, input.filter(|_| pending.is_none()), current, used_lone_label, place, request);
    }

    /// Carry out what was asked in the report window for a sheet view with current input.
    /// The window stays open, and the main host keeps or restores its focused pane.
    fn act_on_erc_report(
        &mut self,
        ctx: &egui::Context,
        source: Option<ViewInput>,
        current: bool,
        used_lone_label: erc::Severity,
        place: Option<Navigation>,
        request: Request,
    ) {
        let Request { show, remove, waive, unwaive, rerun, strict, lone_label, ratings, .. } = request;
        let Some(source) = source.filter(|_| {
            let edits = remove.is_some() || waive.is_some() || unwaive.is_some();
            rerun || ratings || (current && (show.is_some() || edits))
        }) else {
            return;
        };
        let previous = self.views.active.id();
        let focus = |app: &Self| app.views.hosts.values().map(|host| host.focused).collect::<Vec<_>>();
        let before = focus(self);
        if rerun {
            self.message = self.erc.start_with(&self.session, strict, erc::Severities { lone_global_label: lone_label }).err();
        } else if ratings {
            self.begin_rating_rules(source);
        } else if let Some(draft) = waive {
            self.message = None;
            self.dialog = Dialog::WaiveErc(Box::new(draft));
        } else if let Some(finding) = unwaive {
            self.run(REMOVE, &json!({"finding":finding,"expected_revision":self.session.revision()}));
            if self.message.is_none() {
                self.message = self.erc.start_with(&self.session, strict, erc::Severities { lone_global_label: used_lone_label }).err();
            }
        } else if let Some(target) = remove {
            self.erc.clear_notice();
            self.set_no_connect(source, target, false);
        } else if let Some(at) = place {
            self.erc.clear_notice();
            self.show_erc_place(ctx, source, at);
        }
        if focus(self) == before {
            self.views.bind(previous);
        } else {
            self.views.bind_main();
        }
        self.views.sync(&self.session);
        self.repaint_editors(ctx);
    }

    /// Open the finding's sheet beside the source view, select what it is about and center it in
    /// the part of the canvas the window leaves clear. A tool in progress ends first.
    fn show_erc_place(&mut self, ctx: &egui::Context, source: ViewInput, at: Navigation) {
        let Some(id) = self.views.open_document(source.view(), DocumentTarget::Sheet(at.sheet), &self.session) else { return };
        let Some(view) = self.views.view_mut(id) else { return };
        view.cancel_gesture();
        view.schematic.selection = at.selection;
        view.camera.request_center(at.at);
        // The report's own window keeps the keyboard; another window comes forward to show it.
        if let Some(host) = self.views.owner(id) {
            ctx.send_viewport_cmd_to(crate::editor_windows::viewport(host), egui::ViewportCommand::Focus);
        }
    }
}

/// A row's buttons. Without a current report they stay in place, disabled and unpublished, so
/// nothing can act on an outdated target. `source` is the sheet input they act for.
fn row_actions(ui: &mut Ui, report: &Arc<erc::Report>, row: &Row, index: usize, current: bool, source: Option<ViewInput>, request: &mut Request) {
    let Row { target, label, summary, positions, issue, waiver, .. } = row;
    let mut button = |name: &'static str, enabled: bool, handle: String| {
        if current { controls::named_button(ui, enabled, name, handle) } else { controls::enabled_button(ui, false, name) }
    };
    let handle = |action: &str| format!("erc_report:report:{}:row:{index}:{action}", report.revision);
    if !label.is_empty() {
        let text = format!("Show {label}");
        let show = if matches!(issue, Some(label_names::CASE_ONLY | label_names::LOCAL_GLOBAL | label_names::LONE_GLOBAL)) {
            let show = controls::enabled_button(ui, current && source.is_some() && !positions.is_empty(), "Show")
                .on_hover_text(&text)
                .on_disabled_hover_text(&text);
            if current {
                let target = match waiver {
                    Some(Waiver::Add(id)) => report
                        .label_names()
                        .and_then(|labels| labels.findings.binary_search_by(|finding| finding.key.cmp(&id.key)).ok())
                        .map(|i| format!("erc_report:report:{}:label:{i}:show", report.revision))
                        .unwrap_or_else(|| handle("show")),
                    _ => handle("show"),
                };
                automation::publish(ui, &show, target);
            }
            show
        } else {
            button("Show", source.is_some() && !positions.is_empty(), handle("show"))
        };
        // The visible name is short; the accessible one says which finding it shows.
        show.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, show.enabled(), text));
        if show.clicked() {
            request.show = Some(index);
        }
    }
    if let Some(target) = target
        && !matches!(issue, Some("unconnected_pin" | "dangling_wire"))
        && button("Remove marker", source.is_some(), handle("remove")).clicked()
    {
        request.remove = Some(target.clone());
    }
    match waiver {
        Some(Waiver::Add(id)) => {
            if button("Waive…", source.is_some(), waiver_target("waive", id)).clicked()
                && let Some(source) = source
            {
                request.waive = Some(erc_waivers::Draft::new(source, report, id.clone(), summary.clone()));
            }
        }
        Some(Waiver::Remove(id, _)) if button("Remove waiver", source.is_some(), waiver_target("remove_waiver", id)).clicked() => {
            request.unwaive = Some(id.clone());
        }
        _ => {}
    }
}
