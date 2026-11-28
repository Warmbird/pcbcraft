//! The Parts Library review uses the same transactions and results as MCP.
use crate::PcbApp;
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
#[derive(Clone, Debug)]
pub(super) struct Review {
    baseline: Weak<Project>,
    revision: u64,
    generation: u64,
    list: Value,
    selected: BTreeSet<String>,
    preview: Option<Value>,
    result: Option<Value>,
    change_page: usize,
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
        change_page: 0,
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
    if app.library_sources.command_refusal(AVAILABLE_REVISIONS).is_some() {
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

impl Review {
    /// Accumulate the chosen instance IDs, then require explicit review before Apply.
    fn show(&mut self, ui: &mut egui::Ui, app: &mut PcbApp) {
        if let Some(result) = &self.result {
            ui.heading("Library revisions adopted");
            show_changes(ui, result, &mut self.change_page);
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
            self.change_page = 0;
            let params = json!({"instances":self.selected,"expected_revision":self.list["revision"]});
            match app.session.execute(PREVIEW_ADOPTION, &params) {
                Ok(preview) => {
                    self.preview = Some(preview);
                    app.message = None;
                }
                Err(error) => {
                    self.preview = None;
                    app.message = Some(error.to_string());
                }
            }
        }
        let Some(preview) = &self.preview else { return };
        ui.separator();
        ui.heading("Review selected updates");
        show_changes(ui, preview, &mut self.change_page);
        if controls::button(ui, "Apply reviewed updates").clicked() {
            let params = json!({"instances":self.selected,"expected_revision":preview["revision"],"preview":preview["preview"]});
            // Keep the canonical engine history and refresh every project pane as for manual edits.
            match app.session.execute(APPLY_ADOPTION, &params) {
                Ok(result) => {
                    if let Some(project) = app.session.snapshot() {
                        self.baseline = Arc::downgrade(&project);
                    }
                    self.revision = app.session.revision();
                    self.result = Some(result);
                    self.change_page = 0;
                    app.file_notice = None;
                    app.message = None;
                    app.views.sync(&app.session);
                    app.repaint_editors(ui.ctx());
                }
                Err(error) => app.message = Some(error.to_string()),
            }
            self.preview = None;
        }
    }
}

// Rows have variable height because notes and field values wrap. Directly index a fixed-size
// page instead of laying out every change (including full notes) on each repaint.
const CHANGES_PER_PAGE: usize = 8;

/// Render one page of exact changes without truncating the source notes or field values.
fn show_changes(ui: &mut egui::Ui, report: &Value, page: &mut usize) {
    let Some(rows) = report["changes"].as_array().filter(|rows| !rows.is_empty()) else { return };
    let page_count = rows.len().div_ceil(CHANGES_PER_PAGE);
    *page = (*page).min(page_count - 1);
    if page_count > 1 {
        ui.horizontal(|ui| {
            if controls::enabled_button(ui, *page > 0, "Previous change page").clicked() {
                *page -= 1;
            }
            if controls::enabled_button(ui, *page + 1 < page_count, "Next change page").clicked() {
                *page += 1;
            }
            ui.label(format!("Change page {} of {page_count}", *page + 1));
        });
    }
    let start = *page * CHANGES_PER_PAGE;
    for row in &rows[start..(start + CHANGES_PER_PAGE).min(rows.len())] {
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
        let change = &row["change"];
        if let (Some(reason), Some(note)) = (change["reason"].as_str(), change["note"].as_str()) {
            let label = match reason {
                "specification" => "Specification",
                "customer" => "Customer",
                "obsolescence_sourcing" => "Obsolescence / sourcing",
                "error_fix" => "Error fix",
                "other" => "Other",
                _ => reason,
            };
            ui.label(format!("Change reason: {label}"));
            ui.label(note);
        }
        for field in row["fields"].as_array().into_iter().flatten() {
            let text = |key: &str| field[key].as_str().unwrap_or_default();
            ui.label(format!("{}: {} → {}", text("field"), text("before"), text("after")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    /// Exercise the shared preview/result renderer at the 4,096-instance limit with full notes.
    #[test]
    fn large_adoption_review_submits_only_the_current_page_of_notes() {
        let note = |i: usize| format!("{i:04} {}", "x".repeat(1019));
        let rows: Vec<_> = (0..4096)
            .map(|i| {
                json!({"reference":format!("R{i}"),"from":{"revision":1},"to":{"library":"demo","id":"resistor","revision":2},
                       "change":{"reason":"other","note":note(i)}})
            })
            .collect();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1600., 1800.))
            .build_ui_state(|ui, (report, page): &mut (Value, usize)| show_changes(ui, report, page), (json!({"changes":rows}), 0_usize));
        harness.run();
        let started = std::time::Instant::now();
        for _ in 0..8 {
            harness.run();
        }
        eprintln!("render 8 harness updates for 4,096 rows, 1,024 scalars per note: {:?}", started.elapsed());
        harness.get_by_label("Change page 1 of 512");
        for i in 0..8 {
            harness.get_by_label(&note(i));
        }
        assert!(harness.query_by_label(&note(8)).is_none());
        assert!(harness.query_by_label(&note(4095)).is_none());
        harness.get_by_label("Next change page").click();
        harness.run();
        harness.get_by_label("Change page 2 of 512");
        harness.get_by_label(&note(8));
        assert!(harness.query_by_label(&note(0)).is_none());
        harness.state_mut().1 = usize::MAX;
        harness.run();
        harness.get_by_label("Change page 512 of 512");
        harness.get_by_label(&note(4095));
        assert!(harness.get_by_label("Next change page").accesskit_node().is_disabled());
    }
}
