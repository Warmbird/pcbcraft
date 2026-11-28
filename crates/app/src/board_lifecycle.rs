//! Presentation for snapshot lifecycle reports. These reports do not own checker or output work.

use egui::Ui;
use pcbcraft_engine::{
    Session,
    board::{
        lifecycle::{DependencyPath, Finding, Report},
        view::BoardTarget,
    },
    library::sources::{Key, lifecycle::Disposition},
};

/// A view-only report associated with the opening and revision that supplied its board.
#[derive(Debug)]
pub(super) struct Capture {
    opening: u64,
    revision: u64,
    report: Report,
}

impl Capture {
    /// Keep runtime provenance outside the electrical document and its undo history.
    pub(super) fn new(session: &Session, report: Report) -> Self {
        Self { opening: session.history_root_revision(), revision: session.revision(), report }
    }

    /// Never show a report for a different board or reopening, even if the UUID is reused.
    pub(super) fn belongs_to(&self, session: &Session, board: Option<BoardTarget>) -> bool {
        Some(self.report.board) == board && self.opening == session.history_root_revision()
    }

    /// Summarize the actual capture rather than implying a later edit was checked.
    pub(super) fn summary(&self, session: &Session) -> String {
        let count = self.report.warnings.len();
        let stale = if self.revision == session.revision() { "" } else { " (out of date)" };
        format!("{count} warning{}{stale}", if count == 1 { "" } else { "s" })
    }

    /// Render visible action rows with full accessible addresses, and show one selected warning's
    /// paths outside the virtualized list so expanding it never displaces the focused button.
    pub(super) fn show(&self, ui: &mut Ui) {
        if self.report.warnings.is_empty() {
            ui.label("No lifecycle warnings in this capture.");
            return;
        }
        let id = ui.make_persistent_id("board_lifecycle_details");
        let mut selected = ui
            .data(|data| data.get_temp::<(u64, u64, BoardTarget, usize)>(id))
            .filter(|&(opening, revision, board, _)| (opening, revision, board) == (self.opening, self.revision, self.report.board))
            .map(|(_, _, _, index)| index);
        let height = pcbcraft_chrome::Tokens::get().control_height;
        egui::ScrollArea::vertical().id_salt("board_lifecycle_warnings").max_height(124.).show_rows(
            ui,
            height,
            self.report.warnings.len(),
            |ui, rows| {
                for index in rows {
                    let Some(finding) = self.report.warnings.get(index) else { continue };
                    let label = format!("{} · {} · {}", finding.reference(), exact(finding.target()), classification(finding));
                    if pcbcraft_chrome::controls::bounded_button(ui, index, &label, ui.available_width(), true).clicked() {
                        selected = (selected != Some(index)).then_some(index);
                    }
                }
            },
        );
        if let Some((index, finding)) = selected.and_then(|index| self.report.warnings.get(index).map(|row| (index, row))) {
            ui.data_mut(|data| data.insert_temp(id, (self.opening, self.revision, self.report.board, index)));
            ui.separator();
            egui::ScrollArea::vertical().id_salt("selected_lifecycle_warning").max_height(154.).show(ui, |ui| explain(ui, finding));
        } else {
            ui.data_mut(|data| data.remove::<(u64, u64, BoardTarget, usize)>(id));
        }
    }
}

/// No disposition is inferred from a state ID, label or source availability.
fn classification(finding: &Finding) -> &'static str {
    match finding.assessment() {
        None => "No adopted assessment",
        Some(pin) => match pin.disposition {
            None => "No policy mapping for the adopted state",
            Some(Disposition::Draft) => "Draft",
            Some(Disposition::Deprecated) => "Deprecated",
            Some(Disposition::Obsolete) => "Obsolete",
            Some(Disposition::Released) => "Released",
        },
    }
}

/// Present each exact path and distinguish desired use from accepted board state.
fn explain(ui: &mut Ui, finding: &Finding) {
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
    ui.label(format!("{} · {}", finding.instance(), exact(finding.target())));
    ui.label(format!("{} · {}", finding.code(), classification(finding)));
    if let Some(pin) = finding.assessment() {
        ui.label(format!("Assessment {}/{} r{}", pin.assertion.library, pin.assertion.id, pin.assertion.revision));
        ui.label(format!("Scheme {}/{} r{} · {}", pin.scheme.library, pin.scheme.id, pin.scheme.revision, pin.state));
    }
    for path in &finding.paths {
        let via = match path {
            DependencyPath::DesiredSymbol => "Desired · direct symbol".into(),
            DependencyPath::DesiredPart => "Desired · native part".into(),
            DependencyPath::DesiredPartSymbol { part } => format!("Desired · symbol from {}", exact(part)),
            DependencyPath::DesiredFootprint => "Desired · direct footprint assignment".into(),
            DependencyPath::DesiredPartPackage { part, package } => format!("Desired · package {package} of {}", exact(part)),
            DependencyPath::AcceptedSymbol => "Accepted board · symbol".into(),
            DependencyPath::AcceptedFootprint { footprint } => format!("Accepted board · {footprint}"),
        };
        ui.label(via);
    }
}

/// Use exact identities rather than treating display names as addresses.
fn exact(key: &Key) -> String {
    format!("{:?} {}/{} r{}", key.kind, key.library, key.id, key.revision)
}
