//! The Parts Library review uses the same transactions and results as MCP.
use crate::PcbApp;
#[cfg(target_arch = "wasm32")]
use crate::adoption_work::BrowserPreparation as Preparation;
#[cfg(not(target_arch = "wasm32"))]
use crate::adoption_work::Preparation;
use pcbcraft_chrome::controls;
use pcbcraft_engine::{
    Project,
    library::sources::{APPLY_ADOPTION, AVAILABLE_REVISIONS, PREVIEW_ADOPTION},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{Arc, Weak},
};

/// A pane-local list and its current review. A new list never retains an old confirmation.
#[derive(Debug)]
pub(super) struct Review {
    baseline: Weak<Project>,
    revision: u64,
    generation: u64,
    list: Value,
    selected: BTreeSet<String>,
    preview: Option<Value>,
    result: Option<Value>,
    pending: Option<(bool, Preparation)>,
}

impl Clone for Review {
    /// Another pane may copy navigation but does not inherit a running publication.
    fn clone(&self) -> Self {
        Self {
            baseline: self.baseline.clone(),
            revision: self.revision,
            generation: self.generation,
            list: self.list.clone(),
            selected: self.selected.clone(),
            preview: self.preview.clone(),
            result: self.result.clone(),
            pending: None,
        }
    }
}

/// Open a fresh list from the live project. This is a query, not an authored edit.
pub(super) fn discover(app: &mut PcbApp) -> Result<Review, String> {
    let project = app.session.snapshot().ok_or("No project is open.")?;
    let list = app.session.execute(AVAILABLE_REVISIONS, &Value::Null).map_err(|error| error.to_string())?;
    Ok(Review {
        baseline: Arc::downgrade(&project),
        revision: app.session.revision(),
        generation: app.session.libraries().generation(),
        list,
        selected: BTreeSet::new(),
        preview: None,
        result: None,
        pending: None,
    })
}

/// Display the selectable instances, exact review and confirmation inside the library pane.
/// Returns true when review owns the remaining pane instead of the browser.
pub(super) fn panel(ui: &mut egui::Ui, app: &mut PcbApp, state: &mut Option<Review>) -> bool {
    let project = app.session.snapshot();
    if state.as_ref().is_some_and(|review| {
        review.revision != app.session.revision()
            || review.generation != app.session.libraries().generation()
            || !project.as_ref().is_some_and(|project| review.baseline.ptr_eq(&Arc::downgrade(project)))
    }) {
        *state = None;
    }
    // The ribbon's Project › Updates opens the review and names any refusal; the browser
    // keeps the pane until then.
    if let Some(reason) = app.library_sources.command_refusal(AVAILABLE_REVISIONS) {
        if let Some(review) = state.as_mut()
            && review.cancel_pending()
        {
            app.message = Some(reason.into());
        }
        return state.is_some();
    }
    if state.is_none() {
        return false;
    }
    let mut close = false;
    let mut refresh = false;
    ui.horizontal(|ui| {
        close = controls::button(ui, "Back to Parts Library").clicked();
        refresh = controls::button(ui, "Reload available revisions").clicked();
    });
    if close {
        *state = None;
        app.message = None;
        return false;
    }
    if refresh {
        match discover(app) {
            Ok(review) => {
                *state = Some(review);
                app.message = None;
            }
            Err(error) => app.message = Some(error),
        }
    }
    let Some(review) = state else { return false };
    egui::ScrollArea::vertical().id_salt("library-adoption-review").show(ui, |ui| review.show(ui, app));
    true
}

fn refusal(app: &mut PcbApp, ctx: &egui::Context, command: &str) -> Option<String> {
    #[cfg(not(target_arch = "wasm32"))]
    return crate::live_control::adoption_refusal(app, ctx, command);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        app.library_sources.command_refusal(command).map(str::to_owned).or_else(|| {
            (!matches!(app.dialog, crate::Dialog::None) || app.files.busy() || app.project_action_pending() || app.parts.is_modal())
                .then(|| format!("Finish the current dialog or file operation in the editor before running `{command}`"))
        })
    }
}

impl Review {
    pub(super) fn cancel_pending(&mut self) -> bool {
        self.pending.take().is_some()
    }

    /// Take a ready result only while the pane and its command are still eligible.
    fn poll(&mut self, app: &mut PcbApp, ctx: &egui::Context) {
        let Some((apply, pending)) = &mut self.pending else { return };
        let apply = *apply;
        let command = if apply { APPLY_ADOPTION } else { PREVIEW_ADOPTION };
        if let Some(reason) = refusal(app, ctx, command) {
            self.pending = None;
            app.message = Some(reason);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let result = pending.poll();
        #[cfg(target_arch = "wasm32")]
        let result = pending.poll(ctx.cumulative_frame_nr());
        let Some(result) = result else {
            #[cfg(target_arch = "wasm32")]
            ctx.request_repaint();
            return;
        };
        self.pending = None;
        let report = result.map_err(|error| error.to_string()).and_then(|prepared| {
            app.session.commit_library_adoption::<pcbcraft_engine::CommandError>(prepared, || Ok(())).map_err(|error| error.to_string())
        });
        self.finish(app, ctx, apply, report);
        ctx.request_repaint();
    }

    /// Capture this pane's selection; preparation starts on a desktop worker or later web frames.
    fn start(&mut self, app: &mut PcbApp, ctx: &egui::Context, apply: bool, params: Value) {
        let command = if apply { APPLY_ADOPTION } else { PREVIEW_ADOPTION };
        if let Some(reason) = refusal(app, ctx, command) {
            app.message = Some(reason);
            return;
        }
        let pending = app.session.prepare_library_adoption(command, params).map_err(|error| error.to_string());
        #[cfg(not(target_arch = "wasm32"))]
        let pending = pending.and_then(|job| Preparation::start(ctx, job, |_| Ok(())).map_err(|error| error.to_string()));
        #[cfg(target_arch = "wasm32")]
        let pending = pending.map(|job| Preparation::start(ctx.cumulative_frame_nr(), job));
        match pending {
            Ok(pending) => {
                self.pending = Some((apply, pending));
                app.message = None;
                ctx.request_repaint();
            }
            Err(error) => app.message = Some(error),
        }
    }

    /// Keep the report tied to the revision it describes, and sync views only after an edit.
    fn finish(&mut self, app: &mut PcbApp, ctx: &egui::Context, apply: bool, report: Result<Value, String>) {
        match report {
            Ok(report) if apply => {
                if let Some(project) = app.session.snapshot() {
                    self.baseline = Arc::downgrade(&project);
                }
                self.revision = app.session.revision();
                self.preview = None;
                self.result = Some(report);
                app.file_notice = None;
                app.message = None;
                app.views.sync(&app.session);
                app.repaint_editors(ctx);
            }
            Ok(report) => {
                self.preview = Some(report);
                app.message = None;
            }
            Err(error) => {
                self.preview = None;
                app.message = Some(error);
            }
        }
    }

    /// Accumulate the chosen instance IDs, then require explicit review before Apply.
    fn show(&mut self, ui: &mut egui::Ui, app: &mut PcbApp) {
        if self.pending.is_some() {
            ui.label("Preparing library adoption…");
            if controls::button(ui, "Cancel preparation").clicked() {
                self.pending = None;
                ui.ctx().request_repaint();
            } else {
                self.poll(app, ui.ctx());
            }
            return;
        }
        if let Some(result) = &self.result {
            ui.heading("Library revisions adopted");
            show_changes(ui, result);
            // The pane closes when the revision changes, but a later local edit such as a color
            // change keeps it. Offer Undo only while the adoption is the next entry Undo restores.
            if !app.session.next_undo_is_authored() {
                ui.label("Undo the later edits first to undo this adoption.");
            } else if controls::enabled_button(ui, app.session.available("edit.undo"), "Undo adoption").clicked() {
                app.run("edit.undo", &Value::Null);
                app.repaint_editors(ui.ctx());
            }
            return;
        }
        ui.heading("Available library revisions");
        ui.label("Choose instances to review their non-geometric updates.");
        let mut count = 0;
        for entry in self.list["instances"].as_array().into_iter().flatten() {
            let supported = entry["items"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|item| item["status"] == "Update available" && matches!(item["pinned"]["kind"].as_str(), Some("symbol" | "part")));
            if !supported {
                continue;
            }
            let Some(id) = entry["part_instance"].as_str() else { continue };
            count += 1;
            let mut checked = self.selected.contains(id);
            let reference = entry["reference"].as_str().unwrap_or(id);
            if controls::checkbox(ui, &mut checked, format!("{reference} ({id})")).changed() {
                if checked {
                    self.selected.insert(id.to_owned());
                } else {
                    self.selected.remove(id);
                }
                self.preview = None;
            }
        }
        if count == 0 {
            ui.label("No supported updates from loaded sources.");
        }
        if controls::enabled_button(ui, !self.selected.is_empty(), "Preview selected updates").clicked() {
            let params = json!({"instances":self.selected,"expected_revision":self.list["revision"]});
            self.start(app, ui.ctx(), false, params);
            return;
        }
        let Some(preview) = &self.preview else { return };
        ui.separator();
        ui.heading("Review selected updates");
        show_changes(ui, preview);
        if controls::button(ui, "Apply reviewed updates").clicked() {
            let params = json!({"instances":self.selected,"expected_revision":preview["revision"],"preview":preview["preview"]});
            self.start(app, ui.ctx(), true, params);
        }
    }
}

/// Render exact pin changes and readable before/after fields from the command result.
fn show_changes(ui: &mut egui::Ui, report: &Value) {
    for row in report["changes"].as_array().into_iter().flatten() {
        let text = |key: &str| row[key].as_str().unwrap_or_default();
        let pin = &row["to"];
        ui.label(format!(
            "{}: {}/{} r{} → r{}",
            text("reference"),
            pin["library"].as_str().unwrap_or_default(),
            pin["id"].as_str().unwrap_or_default(),
            row["from"]["revision"],
            pin["revision"]
        ));
        for field in row["fields"].as_array().into_iter().flatten() {
            let text = |key: &str| field[key].as_str().unwrap_or_default();
            ui.label(format!("{}: {} → {}", text("field"), text("before"), text("after")));
        }
    }
}
