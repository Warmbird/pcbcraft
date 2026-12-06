//! Pin- and wire-attached original schematic marks and the read-only ERC report dialog.
use crate::{Dialog, PcbApp, Selection, Tool, ViewInput, Workspace, editor_view::DocumentTarget, schematic_canvas::Camera};
use egui::{Painter, Pos2, Rect, Stroke, StrokeKind, Ui, vec2};
use pcbcraft_chrome::{Tokens, controls, shell, units};
use pcbcraft_engine::{
    Project,
    erc::{self, label_names, net_names},
    no_connect::{Appearance, Attachment, Report, WireAppearance},
    schematic::{Point, Shape, Terminal},
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// Cached formatted rows for one immutable ERC report and project snapshot.
struct CachedRows {
    report: Arc<erc::Report>,
    project: Option<Arc<Project>>,
    rows: Vec<Row>,
}

impl std::fmt::Debug for CachedRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedRows").field("revision", &self.report.revision).field("rows", &self.rows.len()).finish()
    }
}

/// Findings always come from the session's report, the same results MCP reads. The dialog
/// keeps a source view, caches formatted rows and the net-name row index for the current
/// report snapshot, and holds an optional severity for its next run.
#[derive(Debug)]
pub(super) struct Inspection {
    pub(super) source: ViewInput,
    cached: Option<CachedRows>,
    #[cfg(test)]
    pub(super) row_builds: usize,
    name_rows: Option<(Arc<erc::Report>, NetNameIndex)>,
    next_lone_label: Option<erc::Severity>,
}

impl Inspection {
    pub(super) fn new(source: ViewInput) -> Self {
        Self {
            source,
            cached: None,
            #[cfg(test)]
            row_builds: 0,
            name_rows: None,
            next_lone_label: None,
        }
    }

    #[cfg(test)]
    pub(super) fn has_cached_rows(&self) -> bool {
        self.cached.is_some()
    }

    /// Build at most once for each current report; reruns can replace it at the same revision.
    fn sync_name_index(&mut self, report: Option<&Arc<erc::Report>>) {
        let Some(report) = report else {
            self.name_rows = None;
            return;
        };
        if !self.name_rows.as_ref().is_some_and(|(previous, _)| Arc::ptr_eq(previous, report)) {
            self.name_rows = report.net_names().map(|names| (Arc::clone(report), NetNameIndex::new(names)));
        }
    }
}

/// Select the severity for the next run without changing the document or the kept report.
fn lone_label_severity_choice(ui: &mut Ui, severity: &mut erc::Severity) {
    use erc::Severity;
    let text = match *severity {
        Severity::Ignore => "Ignore",
        Severity::Warning => "Warning",
        Severity::Error => "Error",
    };
    controls::Choice::from_label("Lone global label").selected_text(text).show_ui(ui, |ui| {
        for (value, label) in [(Severity::Ignore, "Ignore"), (Severity::Warning, "Warning"), (Severity::Error, "Error")] {
            if pcbcraft_chrome::MenuItem::new(label).choice(*severity == value).show(ui) {
                *severity = value;
            }
        }
    });
}

/// Report navigation carries a sheet-local selection, independently of which marker kind owns it.
#[derive(Clone)]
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

impl From<&net_names::Placement> for Navigation {
    /// Select the label, or the power symbol, that carries the name.
    fn from(at: &net_names::Placement) -> Self {
        let selection = match at.source {
            net_names::Source::Power => Selection::one_symbol(at.object.clone()),
            net_names::Source::Local | net_names::Source::Global => Selection { net_labels: [at.object.clone()].into(), ..Selection::default() },
        };
        Self { sheet: at.sheet, selection, at: at.at }
    }
}

/// A no-connect row uses the same stable target for navigation and removal.
struct Row {
    target: Attachment,
    label: String,
    summary: String,
    positions: Vec<Navigation>,
    issue: Option<&'static str>,
}

/// Net-name findings have a heading and one read-only navigation row per retained placement.
enum NetNameRow<'a> {
    Finding(&'a net_names::Finding),
    Placement { usage: &'a net_names::NameUse, index: usize, at: &'a net_names::Placement },
}

/// One span per heading or nonempty name, not one entry per placement. Visible rows
/// can jump to any offset without visiting the preceding findings or placements.
#[derive(Debug)]
struct NetNameIndex {
    spans: Vec<NetNameSpan>,
    len: usize,
}

#[derive(Debug)]
struct NetNameSpan {
    start: usize,
    finding: usize,
    name: Option<usize>,
}

impl NetNameIndex {
    /// Index only retained details; omitted placements have no navigation row.
    fn new(report: &net_names::Report) -> Self {
        let mut spans = Vec::new();
        let mut len = 0;
        for (finding, details) in report.findings.iter().enumerate() {
            spans.push(NetNameSpan { start: len, finding, name: None });
            len += 1;
            for (name, usage) in details.names.iter().enumerate().filter(|(_, usage)| !usage.placements.is_empty()) {
                spans.push(NetNameSpan { start: len, finding, name: Some(name) });
                len += usage.placements.len();
            }
        }
        Self { spans, len }
    }

    /// Find the last span starting at or before the requested row; count probes in scale tests.
    fn span(&self, row: usize, mut probe: impl FnMut()) -> Option<&NetNameSpan> {
        if row >= self.len {
            return None;
        }
        let after = self.spans.partition_point(|span| {
            probe();
            span.start <= row
        });
        self.spans.get(after.checked_sub(1)?)
    }

    /// Binary-search the span and address its placement directly.
    fn row<'a>(&self, report: &'a net_names::Report, row: usize) -> Option<NetNameRow<'a>> {
        let span = self.span(row, || {})?;
        let finding = &report.findings[span.finding];
        Some(match span.name {
            None => NetNameRow::Finding(finding),
            Some(name) => {
                let usage = &finding.names[name];
                let index = row - span.start;
                NetNameRow::Placement { usage, index, at: &usage.placements[index] }
            }
        })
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
fn cross(painter: &Painter, center: Pos2, step: f32, color: egui::Color32) {
    let radius = radius(step);
    for direction in [-1., 1.] {
        let offset = vec2(radius, direction * radius);
        painter.line_segment([center - offset, center + offset], Stroke::new(2., color));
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

/// Paint only authored markers on this projection, resolving coordinates from current
/// terminal and endpoint geometry. Connected flags stay visible in error ink instead of hiding the wire.
/// The connectivity projection retains logical aliases wired on another sheet, so repeated
/// appearances of the same pin share their conflict color.
pub(super) fn paint(ui: &mut Ui, painter: &Painter, project: &Project, camera: &Camera, rect: Rect, selected: &Selection, highlighted: &Selection) {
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
            cross(
                painter,
                center,
                camera.unit_step(),
                if connected || incompatible { Tokens::get().error } else { Tokens::get().schematic_no_connect },
            );
            let target = Attachment::Pin(pcbcraft_engine::no_connect::Target { part: symbol.component_id(), terminal: terminal.number().into() });
            if selected.no_connects.contains(&target) {
                selection_outline(painter, center, camera.unit_step(), Tokens::get().accent);
            } else if highlighted.no_connects.contains(&target) {
                selection_outline(painter, center, camera.unit_step(), Tokens::get().schematic_highlight);
            }
            ui.interact(
                Rect::from_center_size(center, vec2(12., 12.)),
                ui.scope_id().with(("no_connect", symbol.id(), terminal.number())),
                egui::Sense::hover(),
            )
            .widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Label, true, format!("No connect {} pin {}", project.reference(symbol), terminal.number()))
            });
        }
    }
    for (target, at, conflict) in project.wire_end_marks() {
        let center = camera.screen(at, rect);
        if !rect.contains(center) {
            continue;
        }
        cross(painter, center, camera.unit_step(), if conflict { Tokens::get().error } else { Tokens::get().schematic_no_connect });
        if selected.no_connects.contains(&Attachment::WireEnd(target.clone())) {
            selection_outline(painter, center, camera.unit_step(), Tokens::get().accent);
        } else if highlighted.no_connects.contains(&Attachment::WireEnd(target.clone())) {
            selection_outline(painter, center, camera.unit_step(), Tokens::get().schematic_highlight);
        }
        ui.interact(Rect::from_center_size(center, vec2(20., 20.)), ui.scope_id().with(("no_connect_end", &target.junction)), egui::Sense::hover())
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "No connect wire end"));
    }
}

/// Replace the system arrow with the no-connect cursor at the pointer or its exact attachment target.
/// The cross center is the click point; moving the cursor never authors a detached marker.
pub(super) fn preview(painter: &Painter, project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, selected: &Selection) -> Option<Attachment> {
    let target = target_at(project, camera, rect, pointer, selected);
    let center = target.as_ref().map_or(pointer, |pick| camera.screen(pick.at, rect));
    painter.ctx().set_cursor_icon(egui::CursorIcon::None);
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
        net_names::MULTIPLE_NAMES => "Net has more than one name",
        label_names::CASE_ONLY => "Names differ only in case",
        label_names::LOCAL_GLOBAL => "Same name used by local and global labels",
        label_names::LONE_GLOBAL => "Global label used only once",
        _ => "Unconnected pin",
    }
}

impl PcbApp {
    /// Merge pin and wire-end report records without hiding either kind's addressed findings.
    fn no_connect_rows(&self, report: &Report) -> Vec<Row> {
        let references: HashMap<String, &str> =
            self.session.project().into_iter().flat_map(Project::components).map(|part| (part.id(), part.reference())).collect();
        let row_summary = |label: &str, issue: Option<&'static str>| format!("{label} · {}", issue.map_or("Intentionally unconnected", rule_label));
        let pin_row = |target: &pcbcraft_engine::no_connect::Target, appearances: &[Appearance], issue| {
            let name = references.get(target.part.as_str()).copied().unwrap_or(target.part.as_str());
            let label = format!("{name} pin {}", target.terminal);
            let summary = row_summary(&label, issue);
            Row { target: Attachment::Pin(target.clone()), label, summary, positions: appearances.iter().map(Navigation::from).collect(), issue }
        };
        let mut rows = Vec::with_capacity(report.findings.len() + report.markers.len() + report.wire_findings.len() + report.wire_markers.len());
        rows.extend(report.findings.iter().map(|finding| pin_row(&finding.target, &finding.appearances, Some(finding.rule))));
        rows.extend(report.markers.iter().filter(|marker| marker.issues.is_empty()).map(|marker| pin_row(&marker.target, &marker.appearances, None)));
        rows.extend(report.wire_findings.iter().map(|finding| {
            let label = "wire end".to_owned();
            let summary = row_summary(&label, Some(finding.rule));
            Row {
                target: Attachment::WireEnd(finding.target.clone()),
                label,
                summary,
                positions: vec![Navigation::from(&finding.appearance)],
                issue: Some(finding.rule),
            }
        }));
        rows.extend(report.wire_markers.iter().filter(|marker| marker.issues.is_empty()).map(|marker| {
            let label = "wire end".to_owned();
            let summary = row_summary(&label, None);
            Row {
                target: Attachment::WireEnd(marker.target.clone()),
                label,
                summary,
                positions: vec![Navigation::from(&marker.appearance)],
                issue: None,
            }
        }));
        rows
    }

    /// Draw the resolved name and rule, or a location with its own Show action. Neither edits the project.
    fn show_net_name_row(&self, ui: &mut Ui, row: NetNameRow<'_>, can_navigate: bool) -> Option<Navigation> {
        match row {
            NetNameRow::Finding(finding) => {
                let label = format!("{} · net {}", rule_label(finding.rule), finding.net);
                let rule = match finding.resolution {
                    net_names::RESOLUTION => "UTF-8 bytewise smallest name",
                    rule => rule,
                };
                let resolution = format!("Resolved name: {} · Rule: {rule}", finding.resolved_name);
                ui.add(egui::Label::new(&label).truncate().show_tooltip_when_elided(false)).on_hover_text(label);
                ui.add(egui::Label::new(&resolution).truncate().show_tooltip_when_elided(false)).on_hover_text(resolution);
                None
            }
            NetNameRow::Placement { usage, index, at } => {
                let sheet = self
                    .session
                    .project()
                    .and_then(|project| project.sheets().find(|sheet| sheet.target == at.sheet))
                    .map_or("Unknown sheet", |sheet| sheet.name);
                let unit = self.preferences.units;
                let x = units::readout(at.at.x_nm, unit);
                let y = units::readout(at.at.y_nm, unit);
                let location = format!("{} · {sheet} · ({x}, {y}) {}", usage.name, unit.symbol());
                ui.add(egui::Label::new(&location).truncate().show_tooltip_when_elided(false)).on_hover_text(location);
                let label = if usage.placements.len() == 1 { format!("Show {}", usage.name) } else { format!("Show {} ({})", usage.name, index + 1) };
                ui.add_enabled_ui(can_navigate, |ui| controls::button(ui, label)).inner.clicked().then(|| Navigation::from(at))
            }
        }
    }

    /// Draw one visible label finding. Show selects its first listed placement without editing it.
    fn show_label_name_row(ui: &mut Ui, finding: &label_names::Finding, can_navigate: bool) -> Option<Navigation> {
        let names = finding.names.iter().map(|usage| usage.name.as_str()).collect::<Vec<_>>().join(", ");
        let label = format!("{} {names}", if finding.names.len() > 1 { "names" } else { "name" });
        let rule = rule_label(finding.rule);
        let description = match (finding.rule, finding.severity) {
            (label_names::LONE_GLOBAL, "error") => format!("{label} · Error: {rule}"),
            (label_names::LONE_GLOBAL, _) => format!("{label} · Warning: {rule}"),
            _ => format!("{label} · {rule}"),
        };
        ui.add(egui::Label::new(&description).truncate().show_tooltip_when_elided(false)).on_hover_text(description);
        let at = finding.names.iter().find_map(|usage| usage.placements.first());
        let show = ui.add_enabled_ui(can_navigate && at.is_some(), |ui| controls::button(ui, format!("Show {label}"))).inner;
        if show.clicked() { at.map(Navigation::from) } else { None }
    }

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

    /// Run ERC through the shared read-only command and show its report. The run changes no
    /// project data, history or revision; MCP's `schematic.erc_report` then returns the same report.
    pub(super) fn run_erc(&mut self) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        self.run(erc::RUN, &json!({}));
        if self.message.is_none() {
            self.dialog = Dialog::NoConnects(Box::new(Inspection::new(source)));
        }
    }

    /// Shared modal chrome shows the session's ERC report. Rows and wording follow only the
    /// report's status, as MCP's `schematic.erc_report` does: a report from an older revision
    /// shows no rows and asks for a rerun. Show, Remove marker and Run again require current
    /// sheet input, preferring the source, then the active view, then another open schematic.
    /// The report stays visible even with no sheet input. Navigation focuses the target host; nothing here
    /// edits the document except the explicit Remove marker action, an ordinary revision-checked edit.
    pub(super) fn no_connect_dialog(&mut self, ctx: &egui::Context, mut inspection: Box<Inspection>) {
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
        let report = ran.as_ref().filter(|_| current).and_then(|(report, _)| report.no_connect());
        let current_run = ran.as_ref().filter(|_| current).map(|(report, _)| report);
        let names = current_run.and_then(|report| report.net_names());
        let labels = current_run.and_then(|report| report.label_names());
        let used_lone_label = ran.as_ref().map_or(erc::Severity::Ignore, |(report, _)| report.severities.lone_global_label);
        let mut next_lone_label = inspection.next_lone_label.unwrap_or(used_lone_label);
        let snapshot = self.session.snapshot();
        match (current_run, report) {
            (Some(ran_report), Some(nc_report)) => {
                let hit = inspection.cached.as_ref().is_some_and(|cached| {
                    Arc::ptr_eq(&cached.report, ran_report)
                        && match (&cached.project, &snapshot) {
                            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                            (None, None) => true,
                            _ => false,
                        }
                });
                if !hit {
                    let built = self.no_connect_rows(nc_report);
                    inspection.cached = Some(CachedRows { report: Arc::clone(ran_report), project: snapshot.clone(), rows: built });
                    #[cfg(test)]
                    {
                        inspection.row_builds += 1;
                    }
                }
            }
            _ => {
                inspection.cached = None;
            }
        }
        inspection.sync_name_index(current_run);
        let rows: &[Row] = inspection.cached.as_ref().map_or(&[], |cached| cached.rows.as_slice());
        let name_index = inspection.name_rows.as_ref().map(|(_, index)| index);
        let label_start = rows.len() + name_index.map_or(0, |index| index.len);
        let count = label_start + labels.map_or(0, |report| report.findings.len());
        let (mut navigate, mut remove, mut close, mut rerun) = (None::<Navigation>, None::<Attachment>, false, false);
        let closing = shell::dialog_width(ctx, "erc_report", "Electrical rules check", 540., |ui| {
            match (&ran, report) {
                (Some((ran, _)), Some(report)) => {
                    ui.label(shell::dim(format!("Revision {} · {}", ran.revision, erc::NO_CONNECT.title)));
                    ui.label(format!("No-connect markers: {} · Findings: {}", report.total_markers, report.total_findings));
                    if let Some(names) = names {
                        ui.label(format!("{}: {}", erc::NET_NAMES.title, names.total_findings));
                    }
                    if let Some(labels) = labels {
                        ui.label(format!("{}: {}", erc::LABEL_NAMES.title, labels.total_findings));
                    }
                    if ran.total_findings == 0 && report.total_markers == 0 {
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
            if let Some(report) = report
                && report.truncated
            {
                ui.label(format!(
                    "Showing {} marker records and {} findings.",
                    report.markers.len() + report.wire_markers.len(),
                    report.findings.len() + report.wire_findings.len()
                ));
            }
            if let Some(names) = names
                && names.truncated
            {
                ui.label(format!(
                    "Showing {} of {} net name findings; some names or placements are omitted.",
                    names.findings.len(),
                    names.total_findings
                ));
            }
            if let Some(labels) = labels
                && labels.truncated
            {
                ui.label(format!(
                    "Showing {} of {} label name findings; some names or placements are omitted.",
                    labels.findings.len(),
                    labels.total_findings
                ));
            }
            ui.add_enabled_ui(input.is_some(), |ui| {
                lone_label_severity_choice(ui, &mut next_lone_label);
            });
            if next_lone_label != used_lone_label {
                ui.label(shell::dim("Run again to apply the selected severity."));
            }
            let row_height = Tokens::get().control_height * 2. + Tokens::get().space_8;
            egui::ScrollArea::vertical().id_salt("no_connect_findings").max_height(420.).show_rows(ui, row_height, count, |ui, range| {
                let start = range.start.min(rows.len());
                let end = range.end.min(rows.len());
                for (index, Row { target, label, summary, positions, issue }) in (start..end).zip(&rows[start..end]) {
                    ui.push_id(index, |ui| {
                        ui.set_min_height(row_height);
                        ui.add(egui::Label::new(summary.as_str()).truncate().show_tooltip_when_elided(false)).on_hover_text(summary.as_str());
                        ui.horizontal(|ui| {
                            let show = input.is_some() && !positions.is_empty();
                            if ui.add_enabled_ui(show, |ui| controls::button(ui, format!("Show {label}"))).inner.clicked() {
                                navigate = positions.first().cloned();
                            }
                            if !matches!(issue, Some("unconnected_pin" | "dangling_wire"))
                                && ui.add_enabled_ui(input.is_some(), |ui| controls::button(ui, "Remove marker")).inner.clicked()
                            {
                                remove = Some(target.clone());
                            }
                        });
                    });
                }
                if let (Some(names), Some(name_index)) = (names, name_index) {
                    for index in range.start.max(rows.len())..range.end.min(label_start) {
                        let Some(row) = name_index.row(names, index - rows.len()) else { continue };
                        ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            if let Some(at) = self.show_net_name_row(ui, row, input.is_some()) {
                                navigate = Some(at);
                            }
                        });
                    }
                }
                if let Some(labels) = labels {
                    for index in range.start.max(label_start)..range.end {
                        let Some(finding) = labels.findings.get(index - label_start) else { continue };
                        ui.push_id(index, |ui| {
                            ui.set_min_height(row_height);
                            if let Some(at) = Self::show_label_name_row(ui, finding, input.is_some()) {
                                navigate = Some(at);
                            }
                        });
                    }
                }
            });
            ui.horizontal(|ui| {
                rerun = ui.add_enabled_ui(input.is_some(), |ui| controls::button(ui, "Run again")).inner.clicked();
                close = controls::named_button(ui, true, "Close", crate::dialog_target!("no_connect_check", "close")).clicked();
            });
        });
        inspection.next_lone_label = (next_lone_label != used_lone_label).then_some(next_lone_label);
        if rerun && input.is_some() {
            self.run(erc::RUN, &json!({"severities":{"lone_global_label":next_lone_label}}));
            inspection.next_lone_label = None;
            self.dialog = Dialog::NoConnects(inspection);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Seeking to the last visible report page never enumerates its preceding placements.
    #[test]
    fn deep_net_name_scroll_seeks_without_walking_the_preceding_rows() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let sheet = session.project().unwrap().sheet_target();
        let placement =
            net_names::Placement { source: net_names::Source::Local, sheet, object: "net-label-1".into(), at: Point { x_nm: 0, y_nm: 0 } };
        let findings = (0..16)
            .map(|finding| net_names::Finding {
                key: finding.to_string(),
                rule: net_names::MULTIPLE_NAMES,
                severity: "warning",
                net: "A".into(),
                resolved_name: "A".into(),
                resolution: net_names::RESOLUTION,
                total_names: 64,
                names: (0..64)
                    .map(|name| net_names::NameUse { name: name.to_string(), placements: vec![placement.clone(); 16], total_placements: 16 })
                    .collect(),
            })
            .collect();
        let report = net_names::Report { findings, total_findings: 16, truncated: false };
        let index = NetNameIndex::new(&report);
        assert_eq!(index.len, 16_400);
        assert_eq!(index.spans.len(), 1_040);
        assert!(matches!(index.row(&report, 1_025), Some(NetNameRow::Finding(finding)) if finding.key == "1"));
        let mut probes = 0;
        assert_eq!(index.span(16_399, || probes += 1).unwrap().finding, 15);
        assert!(probes <= 12, "{probes} comparisons for one deep row");
        assert!(matches!(index.row(&report, 16_399), Some(NetNameRow::Placement { usage, index: 15, .. }) if usage.name == "63"));
        assert!(index.row(&report, 16_400).is_none());
    }
}
