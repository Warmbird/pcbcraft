//! Cross-sheet schematic search-results view backed by the engine's `schematic.search` engine.
//!
//! Covers designators, values, visible and hidden component fields, net labels, hierarchical
//! ports, sheet symbols and free text notes across every sheet. Jumping to a hit opens its sheet
//! through upstream's `open_document` (syncing Browser and breadcrumb), frames it through
//! `Camera::request_frame` / `schematic_selection_bounds`, and selects it if the view allows.

use std::collections::BTreeSet;
use std::sync::Arc;

use egui::Key;
use pcbcraft_chrome::{
    controls,
    library_workspace::{self as tables, ItemAction, TableEntry},
    properties, shell,
};
use pcbcraft_engine::{
    Project,
    schematic::{
        navigation,
        search::{Hit, MAX_RESULTS, MatchDetail, Mode, ParsedMode, Report, Request},
    },
};

use crate::{Dialog, PcbApp, ViewId};

/// Cached result for one immutable project snapshot, revision and query configuration.
#[derive(Debug)]
struct Cached {
    project: Arc<Project>,
    revision: u64,
    query: String,
    mode: Mode,
    case_sensitive: bool,
    outcome: Result<Report, String>,
}

/// Interactive state of the design-wide schematic search view.
#[derive(Debug)]
pub(super) struct Search {
    pub(crate) query: String,
    pub(crate) mode: Mode,
    pub(crate) case_sensitive: bool,
    pub(crate) selected: usize,
    focus: bool,
    reveal_row: bool,
    source: ViewId,
    cached: Option<Cached>,
    notice: Option<String>,
}

impl Search {
    fn new(source: ViewId) -> Self {
        Self {
            query: String::new(),
            mode: Mode::Auto,
            case_sensitive: false,
            selected: 0,
            focus: true,
            reveal_row: false,
            source,
            cached: None,
            notice: None,
        }
    }

    /// Re-run the read-only engine search only when the snapshot, revision or query inputs change.
    /// Returns `true` when the query inputs changed and a new result set was computed.
    fn refresh(&mut self, project: &Arc<Project>, revision: u64) -> bool {
        let trimmed = self.query.trim();
        if trimmed.is_empty() {
            let changed = self.cached.is_some();
            self.cached = None;
            self.selected = 0;
            return changed;
        }
        let fresh = self.cached.as_ref().is_some_and(|cached| {
            Arc::ptr_eq(&cached.project, project)
                && cached.revision == revision
                && cached.query == self.query
                && cached.mode == self.mode
                && cached.case_sensitive == self.case_sensitive
        });
        if fresh {
            return false;
        }
        let inputs_changed = self
            .cached
            .as_ref()
            .is_some_and(|cached| cached.query != self.query || cached.mode != self.mode || cached.case_sensitive != self.case_sensitive);
        let request = Request { query: self.query.clone(), mode: self.mode, case_sensitive: self.case_sensitive, limit: MAX_RESULTS };
        let outcome = project.search_schematic(revision, &request).map_err(|err| err.to_string());
        let hit_count = outcome.as_ref().map_or(0, |report| report.hits.len());
        if inputs_changed || hit_count == 0 || self.selected >= hit_count {
            self.selected = 0;
        }
        self.cached = Some(Cached {
            project: Arc::clone(project),
            revision,
            query: self.query.clone(),
            mode: self.mode,
            case_sensitive: self.case_sensitive,
            outcome,
        });
        self.notice = None;
        true
    }

    pub(crate) fn report(&self) -> Option<&Report> {
        self.cached.as_ref().and_then(|cached| cached.outcome.as_ref().ok())
    }

    fn error(&self) -> Option<&str> {
        self.cached.as_ref().and_then(|cached| cached.outcome.as_ref().err()).map(String::as_str)
    }
}

/// Format match details concisely for the Matched column, explicitly marking hidden fields.
fn format_matches(matches: &[MatchDetail]) -> String {
    matches
        .iter()
        .map(
            |detail| {
                if detail.hidden { format!("{} (hidden): {}", detail.label, detail.value) } else { format!("{}: {}", detail.label, detail.value) }
            },
        )
        .collect::<Vec<_>>()
        .join(" · ")
}

impl PcbApp {
    /// Resolve a non-auxiliary project view to target when opening Find in schematic.
    /// Auxiliary workspaces (Library, Definition editor, Manufacturing, 3D Render) are never valid
    /// schematic-search sources; when Home is shown over a split main window whose active pane is
    /// auxiliary, pick a non-auxiliary project pane on the main host instead.
    pub(super) fn schematic_search_source(&self) -> Option<ViewId> {
        self.session.project()?;
        if !self.views.active.auxiliary() {
            return Some(self.views.active.id());
        }
        if !self.home || self.views.host != self.views.main {
            return None;
        }
        let host = self.views.hosts.get(&self.views.main)?;
        let non_aux = |id: ViewId| self.views.view(id).filter(|view| !view.auxiliary());
        let visible = host.layout.visible_views();
        visible
            .iter()
            .copied()
            .find(|&id| non_aux(id).is_some_and(|view| view.workspace == crate::Workspace::Schematic))
            .or_else(|| visible.iter().copied().find(|&id| non_aux(id).is_some()))
            .or_else(|| host.layout.views().into_iter().find(|&id| non_aux(id).is_some_and(|view| view.workspace == crate::Workspace::Schematic)))
            .or_else(|| host.layout.views().into_iter().find(|&id| non_aux(id).is_some()))
    }

    /// Open the design-wide schematic search view over the current project.
    pub(super) fn open_schematic_search(&mut self) {
        // Asking again while Find is open returns keyboard focus to its query, keeping the results.
        if let Dialog::SchematicSearch(search) = &mut self.dialog {
            search.focus = true;
            return;
        }
        if let Some(source) = self.schematic_search_source() {
            self.dialog = Dialog::SchematicSearch(Box::new(Search::new(source)));
        }
    }

    /// Jump to one search hit by switching to its sheet (syncing Browser & breadcrumb) and
    /// framing it through upstream's framing path. Previews repaint the destination host
    /// without stealing native keyboard focus from the modal; final activation transfers focus.
    /// Successful GUI navigation on the main host leaves Home so the selected sheet is visible.
    pub(super) fn jump_to_search_hit(&mut self, ctx: &egui::Context, source: ViewId, hit: &Hit, focus: bool) -> Result<(), String> {
        let project = self.session.snapshot().ok_or_else(|| "No project is open.".to_owned())?;
        let dest = navigation::locate_object(&project, hit.sheet_target(&project), &hit.target)
            .ok_or_else(|| "This search hit no longer exists in the schematic.".to_owned())?;
        let host = self.open_search_destination(ctx, source, &dest, true, focus)?;
        if host == Some(self.views.main) {
            self.home = false;
        }
        Ok(())
    }

    /// Explicit Find and live navigation supersede any older Follow queued for the opened view,
    /// even when the requested sheet was already visible and no tab switch suspended Follow.
    pub(super) fn open_search_destination(
        &mut self,
        ctx: &egui::Context,
        source: ViewId,
        dest: &navigation::Destination,
        frame: bool,
        focus: bool,
    ) -> Result<Option<crate::editor_layout::HostId>, String> {
        let target = crate::editor_view::DocumentTarget::Sheet(dest.sheet);
        let opened = self.views.open_document(source, target, &self.session).ok_or("The originating pane is no longer available.")?;
        self.views.drop_pending_reveal(opened);
        self.views.bind(opened);
        self.reveal_schematic_target(ctx, dest, frame);
        self.views.bind_main();
        let host = self.views.owner(opened);
        if let Some(host) = host {
            let viewport = crate::editor_windows::viewport(host);
            ctx.request_repaint_of(viewport);
            if focus {
                ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
            }
        }
        Ok(host)
    }

    /// Draw the cross-sheet schematic search dialog and handle live query updates and jump-to-hit.
    pub(super) fn schematic_search_dialog(&mut self, ctx: &egui::Context, mut search: Box<Search>) {
        let Some(project) = self.session.snapshot() else {
            self.message = Some("The searched project was closed.".into());
            return;
        };
        let revision = self.session.revision();
        if search.cached.as_ref().is_some_and(|cached| cached.revision != revision || !Arc::ptr_eq(&cached.project, &project))
            || self.views.view(search.source).is_none_or(|view| view.auxiliary())
        {
            self.message = Some("The searched project or pane changed. Open Find again to refresh the results.".into());
            return;
        }
        search.refresh(&project, revision);
        // `shortcuts` stands down while a dialog is open, so the open Find takes its own chord:
        // Ctrl+F again returns keyboard focus to the query and keeps the results. While the query
        // owns the keyboard only command chords are taken, so a rebound plain key (End, Home)
        // still reaches the text field.
        if self.keymap.consume_unless_typing(ctx, crate::keymap::SCHEMATIC_SEARCH, ctx.egui_wants_keyboard_input()) {
            search.focus = true;
        }

        let mode_options = [("auto", "Auto (query or text)".to_owned()), ("text", "Plain text".to_owned()), ("query", "Object query".to_owned())];
        let mut mode_key = search.mode.as_str().to_owned();
        let mut activate_selected = false;
        let mut step_delta = 0isize;
        let mut close = false;
        let mut clicked = None::<usize>;

        let report_summary = search.report().map(|report| {
            let sheet_count = report.hits.iter().map(|hit| hit.sheet).collect::<BTreeSet<_>>().len();
            let mode_label = match report.parsed_mode {
                ParsedMode::Text => "text search",
                ParsedMode::Query => "object query",
            };
            if report.truncated {
                format!(
                    "Showing {} of {} hits · {} sheet{} shown · {} · refine query",
                    report.hits.len(),
                    report.total_hits,
                    sheet_count,
                    if sheet_count == 1 { "" } else { "s" },
                    mode_label
                )
            } else {
                format!(
                    "{} hit{} across {} sheet{} · {}",
                    report.total_hits,
                    if report.total_hits == 1 { "" } else { "s" },
                    sheet_count,
                    if sheet_count == 1 { "" } else { "s" },
                    mode_label
                )
            }
        });

        let hit_count = search.report().map_or(0, |report| report.hits.len());
        let entries: Vec<TableEntry> = search
            .report()
            .map(|report| {
                report
                    .hits
                    .iter()
                    .enumerate()
                    .map(|(index, hit)| TableEntry {
                        key: format!("{}:{}", hit.sheet, hit.object_id),
                        cells: vec![hit.sheet_name.clone(), hit.kind.display_name().to_owned(), hit.label.clone(), format_matches(&hit.matches)],
                        selected: index == search.selected,
                        branch: None,
                        nested: false,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let handles: Vec<String> = (0..entries.len()).map(|index| format!("dialog:schematic_search:hit:{index}")).collect();
        let reveal_row = std::mem::take(&mut search.reveal_row);
        let can_jump = hit_count > 0;

        let closing = shell::dialog_width(ctx, "schematic_search", "Find in schematic", 860., |ui| {
            let search_id = ui.make_persistent_id("schematic_search_query");
            let response = controls::search(
                ui,
                search_id,
                &mut search.query,
                "Find text or query (e.g. 10k, value = \"10k\", field(\"manufacturer\") = \"Yageo\")",
                "Find in schematic",
            );
            if search.focus {
                response.request_focus();
                search.focus = false;
            }
            if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                activate_selected = true;
            }
            if response.has_focus() {
                if ui.input(|i| i.key_pressed(Key::ArrowDown)) {
                    step_delta = 1;
                } else if ui.input(|i| i.key_pressed(Key::ArrowUp)) {
                    step_delta = -1;
                }
            }
            // The shared choice fills its row. Keep Match case visible even in a narrow dialog.
            properties::named_choice(ui, "Mode", "schematic_search_mode", &mut mode_key, &mode_options, "dialog:schematic_search:mode");
            if search.mode != Mode::Query {
                controls::named_checkbox(ui, &mut search.case_sensitive, "Match case", "dialog:schematic_search:case_sensitive");
            }
            if let Some(error) = search.error() {
                ui.label(shell::error(error));
            } else if let Some(summary) = &report_summary {
                ui.label(summary.as_str());
            } else {
                ui.label(shell::dim("Search designators, values, hidden fields, net names and free text notes across all sheets."));
            }
            if let Some(notice) = &search.notice {
                ui.label(shell::error(notice.as_str()));
            }
            if !entries.is_empty() {
                ui.allocate_ui(egui::vec2(ui.available_width(), 320.), |ui| {
                    tables::table_with_reveal(ui, &["Sheet", "Kind", "Item", "Matched"], &entries, reveal_row, &handles, |action| {
                        if let ItemAction::Select(index) = action {
                            clicked = Some(index);
                        }
                    });
                });
            } else if search.error().is_none() && !search.query.trim().is_empty() {
                ui.label(shell::dim("No matching schematic objects across any sheet."));
            }
            ui.horizontal(|ui| {
                if controls::named_button(ui, can_jump, "Jump to hit", "dialog:schematic_search:jump").clicked() {
                    activate_selected = true;
                }
                if controls::named_button(ui, can_jump && hit_count > 1, "Previous", "dialog:schematic_search:prev").clicked() {
                    step_delta = -1;
                }
                if controls::named_button(ui, can_jump && hit_count > 1, "Next", "dialog:schematic_search:next").clicked() {
                    step_delta = 1;
                }
                close |= controls::named_button(ui, true, "Close", crate::dialog_target!("schematic_search", "close")).clicked();
            });
        });

        if let Ok(next_mode) = Mode::parse(&mode_key) {
            search.mode = next_mode;
        }
        // Input and activation may arrive together. Refresh first so keyboard activation and
        // stepping always resolve against the current query's rows and never dismiss without a hit.
        let refreshed = search.refresh(&project, revision);
        let current_hit_count = search.report().map_or(0, |report| report.hits.len());
        if current_hit_count == 0 || search.selected >= current_hit_count {
            search.selected = 0;
        }
        let mut jump_index = None::<usize>;
        let mut close_after_jump = false;
        if !refreshed
            && let Some(index) = clicked
            && index < current_hit_count
        {
            search.selected = index;
            jump_index = Some(index);
        }
        if step_delta != 0 && current_hit_count > 0 {
            let next = (search.selected as isize + step_delta).rem_euclid(current_hit_count as isize) as usize;
            search.selected = next;
            search.reveal_row = true;
            jump_index = Some(next);
        }
        if activate_selected && current_hit_count > 0 {
            let index = search.selected.min(current_hit_count - 1);
            search.selected = index;
            jump_index = Some(index);
            close_after_jump = true;
        }
        if let Some(index) = jump_index
            && let Some(hit) = search.report().and_then(|report| report.hits.get(index)).cloned()
        {
            match self.jump_to_search_hit(ctx, search.source, &hit, close_after_jump) {
                Ok(()) => {
                    search.notice = None;
                    if close_after_jump {
                        close = true;
                    }
                }
                Err(error) => {
                    search.notice = Some(error);
                }
            }
        }
        if !close && !closing {
            self.dialog = Dialog::SchematicSearch(search);
        }
    }
}
