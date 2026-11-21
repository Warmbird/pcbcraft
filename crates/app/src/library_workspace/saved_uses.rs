//! Native picker and view-local presentation for the shared saved-project query.

use super::{Key, State, controls, menu};
use pcbcraft_engine::library::sources::where_used::MAX_PROJECT_PATHS;
use pcbcraft_storage::where_used::{Outcome, Query, Report};
use std::{
    sync::{Arc, Mutex},
    thread,
};

type ReportResult = Result<Option<Arc<Report>>, String>;
type Answer = Option<ReportResult>;

/// Only one native chooser may be open at a time, even across copied library panes.
static PICKER: Mutex<()> = Mutex::new(());

/// The worker holds a weak result slot; dropping the pane or changing item cancels delivery.
#[derive(Clone, Debug)]
enum Search {
    Pending(Arc<Mutex<Answer>>),
    Complete(ReportResult),
}

/// Disposable UI state is never written to project files, history, settings or Recent Projects.
#[derive(Clone, Debug, Default)]
pub(super) struct SavedUses(Option<Search>);

impl SavedUses {
    /// Detect completion without waiting for a filesystem operation or keeping the window awake.
    fn poll(&mut self) {
        let Some(Search::Pending(slot)) = &self.0 else { return };
        let answer = slot.try_lock().ok().and_then(|answer| answer.clone());
        if let Some(answer) = answer {
            self.0 = Some(Search::Complete(answer));
        }
    }

    /// Pick one explicit set for this query. A dismissed native dialog starts no read; a pane
    /// that no longer owns the request drops its result and stops before the next project file.
    fn start(&mut self, ctx: &egui::Context, key: Key, folders: bool) {
        let slot = Arc::new(Mutex::new(None));
        let weak = Arc::downgrade(&slot);
        let ctx = ctx.clone();
        let started = thread::Builder::new().name("pcbcraft-pick-saved-projects".into()).spawn(move || {
            let result = pick_and_search(key, folders, || weak.strong_count() == 0).map(|report| report.map(Arc::new));
            if let Some(slot) = weak.upgrade()
                && let Ok(mut answer) = slot.lock()
            {
                *answer = Some(result);
            }
            ctx.request_repaint();
        });
        self.0 = Some(match started {
            Ok(_) => Search::Pending(slot),
            Err(error) => Search::Complete(Err(format!("Could not start project selection: {error}"))),
        });
    }
}

/// A canceled dialog has no report; no loading path runs without the person's explicit choice.
fn pick_and_search(key: Key, folders: bool, cancelled: impl Fn() -> bool) -> Result<Option<Report>, String> {
    let paths = {
        let _picker = PICKER.try_lock().map_err(|_| "A saved-project picker is already open")?;
        if cancelled() {
            return Ok(None);
        }
        let dialog = rfd::FileDialog::new().set_title(format!("Select up to {MAX_PROJECT_PATHS} saved projects"));
        if folders { dialog.pick_folders() } else { dialog.add_filter("PCBCraft project", &["pc", "zip", "json"]).pick_files() }
    };
    let Some(paths) = paths else { return Ok(None) };
    let paths = paths
        .into_iter()
        .map(|path| path.into_os_string().into_string().map_err(|_| "Project paths must be UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    Query::new(key, paths).and_then(|query| query.search(cancelled)).map(Some).map_err(|error| error.to_string())
}

/// Present saved project queries independently of the open-project where-used report. Only ordinary
/// human input may open a native file chooser; external clients supply paths to MCP instead.
pub(super) fn show(ui: &mut egui::Ui, state: &mut State, key: &Key) {
    let saved = &mut state.saved_where_used;
    saved.poll();
    let pending = matches!(&saved.0, Some(Search::Pending(_)));
    let human = pcbcraft_chrome::automation::human_input(ui.ctx());
    let response = controls::enabled_button(ui, human && !pending, "Where used in saved projects…");
    egui::Popup::menu(&response).frame(menu::frame()).show(|ui| {
        for (label, folders) in [("Choose project files…", false), ("Choose project folders…", true)] {
            if menu::MenuItem::new(label).enabled(!pending && human).show(ui) && pcbcraft_chrome::automation::human_input(ui.ctx()) {
                saved.start(ui.ctx(), key.clone(), folders);
            }
        }
    });
    if saved.0.is_some() && controls::small_button(ui, if pending { "Cancel saved-project search" } else { "Clear saved-project results" }).clicked()
    {
        saved.0 = None;
        return;
    }
    match &saved.0 {
        Some(Search::Pending(_)) => {
            ui.label("Selecting or reading saved projects…");
        }
        Some(Search::Complete(Err(error))) => {
            ui.label(crate::shell::error(error.as_str()));
        }
        Some(Search::Complete(Ok(Some(report)))) => show_report(ui, report),
        None | Some(Search::Complete(Ok(None))) => {}
    }
}

/// Keep one visible summary for every input, including empty and unreadable projects. Expand
/// the searched project to see exact references and board names, as in the open-project query.
fn show_report(ui: &mut egui::Ui, report: &Report) {
    ui.label(format!("Instances in saved projects: {}", report.instance_count));
    for (index, input) in report.inputs.iter().enumerate() {
        ui.push_id(index, |ui| match &input.outcome {
            Outcome::Searched { name, instance_count, instances, .. } => {
                egui::CollapsingHeader::new(format!("{name} · {instance_count} instances")).show(ui, |ui| {
                    let height = ui.text_style_height(&egui::TextStyle::Body);
                    egui::ScrollArea::vertical().id_salt("saved_uses_instances").max_height(144.).show_rows(
                        ui,
                        height,
                        instances.len(),
                        |ui, range| {
                            for row in &instances[range] {
                                let label = super::project::use_label(row);
                                ui.add(egui::Label::new(&label).truncate()).on_hover_text(label);
                            }
                        },
                    );
                });
            }
            Outcome::Unreadable { reason } => {
                ui.label(crate::shell::error(reason.as_str()));
            }
            Outcome::Duplicate { searched_input } => {
                ui.label(format!("Already searched as selection {}", searched_input + 1));
            }
        });
        ui.add(egui::Label::new(&input.path).truncate()).on_hover_text(&input.path);
    }
}
