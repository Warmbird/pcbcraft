//! Review of Remove Loops: inspect parallel paths, choose retained routes, check reviewed
//! selections, and apply them in one Undo step.
//!
//! Previews and applies run on a background [`Queue<CopperEditJob>`] bound to the originating
//! board snapshot and revision so the UI stays responsive and Cancel drops unfinished work
//! without touching bytes or history.

use crate::{
    Dialog, PcbApp,
    board_drc::jobs::{Queue, Request},
    editor_view::ViewId,
    live_editor::LiveEditor,
};
use egui::{Pos2, Rect, Shape, Stroke, Vec2};
use pcbcraft_chrome::{
    controls, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    REMOVE_LOOPS,
    board::{
        arc::{Direction, geometry::ArcGeometry},
        track::{
            MIN_WIDTH_NM,
            preparation::{CopperEditJob, PreparedCopperEdit},
        },
        view::BoardView,
        work,
    },
    schematic::{GRID_NM, Point},
};
use pcbcraft_mcp::live::Editor as _;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Maximum height of the candidate loops list before scrolling.
const CANDIDATES_HEIGHT: f32 = 240.0;
/// Maximum height of the exclusions list before scrolling.
const EXCLUSIONS_HEIGHT: f32 = 120.0;
/// Chords per full circle when drawing circular tracks in the review overlay.
const CHORDS_PER_TURN: f64 = 48.0;
/// Shown when the board or revision changed after the preview opened.
const STALE: &str = "Board or revision changed. Cancel and run Remove Loops again.";

/// Which kind of background job is currently running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    Preview,
    Apply,
}

/// Surviving path reported for one candidate loop.
#[derive(Clone, Debug, Default, Deserialize)]
struct RetainedPath {
    #[serde(default)]
    tracks: Vec<Uuid>,
    #[serde(default)]
    arcs: Vec<Uuid>,
    #[serde(default)]
    vias: Vec<Uuid>,
    #[serde(default)]
    length_nm: u64,
}

/// One candidate loop row from `loop_removal.loops`.
#[derive(Clone, Debug, Deserialize)]
struct LoopRow {
    #[serde(default)]
    selection: Option<Uuid>,
    #[serde(default)]
    exclusion: Option<String>,
    #[serde(default)]
    retained: RetainedPath,
    #[serde(default)]
    net: Option<String>,
    #[serde(default)]
    tracks: Vec<Uuid>,
    #[serde(default)]
    arcs: Vec<Uuid>,
    #[serde(default)]
    vias: Vec<Uuid>,
    #[serde(default)]
    length_nm: u64,
}

/// Parsed `loop_removal` preview payload.
#[derive(Clone, Debug, Deserialize)]
struct Preview {
    #[serde(default)]
    loops: Vec<LoopRow>,
    #[serde(default)]
    exclusions: BTreeMap<Uuid, String>,
}

/// User-initiated action inside the review dialog.
enum Action {
    KeepRetained(usize),
    KeepAlternate(usize),
    UseCanvasSelection,
    ClearKeep,
    Apply,
}

/// Active Remove Loops review bound to one board snapshot and revision.
pub(super) struct Edit {
    pub(super) view: ViewId,
    board: Uuid,
    snapshot: work::Source,
    unit: Unit,
    /// Optional `nets` scope carried from the initial command invocation.
    nets: Option<Value>,
    /// Explicit retained-path segment IDs (`keep_tracks`).
    keep_tracks: BTreeSet<Uuid>,
    /// Reviewed `selection` UUIDs checked by the user for Apply.
    selected: BTreeSet<Uuid>,
    queue: Queue<CopperEditJob>,
    next_request: u64,
    pending: Option<(u64, PendingKind)>,
    preview: Option<Preview>,
    error: Option<String>,
}

impl std::fmt::Debug for Edit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoveLoops")
            .field("view", &self.view)
            .field("board", &self.board)
            .field("revision", &self.snapshot.revision())
            .field("selected", &self.selected.len())
            .finish_non_exhaustive()
    }
}

impl Edit {
    /// Stable automation target prefix `remove_loops:<view>`.
    fn scope(&self) -> String {
        format!("remove_loops:{}", self.view.0)
    }

    /// The dialog's Cancel target reported by `editor.inspect`.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// Whether the board snapshot and revision match the preview's originating state.
    pub(super) fn current(&self, session: &pcbcraft_engine::Session) -> bool {
        self.snapshot.is_current(session)
    }

    /// Whether this review's canvas overlay should draw on `board` right now.
    pub(super) fn matches_board(&self, board: Uuid, session: &pcbcraft_engine::Session) -> bool {
        self.board == board && self.current(session)
    }

    /// Build `pcb.remove_loops` parameters for either a read-only preview or an explicit Apply.
    fn request_params(&self, apply: bool) -> Value {
        let mut object = serde_json::Map::new();
        object.insert("board".into(), json!(self.board));
        object.insert("expected_revision".into(), json!(self.snapshot.revision()));
        if let Some(nets) = &self.nets {
            object.insert("nets".into(), nets.clone());
        }
        if !self.keep_tracks.is_empty() {
            object.insert("keep_tracks".into(), json!(self.keep_tracks));
        }
        if apply {
            object.insert("selected".into(), json!(self.selected));
        } else {
            object.insert("dry_run".into(), json!(true));
        }
        Value::Object(object)
    }

    /// Count eligible candidate rows in the current preview.
    fn eligible_count(&self) -> usize {
        self.preview.as_ref().map_or(0, |preview| preview.loops.iter().filter(|row| row.selection.is_some()).count())
    }

    /// Count visible overlay items `(retained_copper, removed_copper, retained_vias, removed_vias)`.
    #[cfg(test)]
    pub(super) fn visible_counts(&self, board: BoardView<'_>, hidden: &BTreeSet<String>) -> (usize, usize, usize, usize) {
        let Some(preview) = &self.preview else { return (0, 0, 0, 0) };
        let mut retained_copper = BTreeSet::new();
        let mut removed_copper = BTreeSet::new();
        let mut retained_vias = BTreeSet::new();
        let mut removed_vias = BTreeSet::new();
        for row in &preview.loops {
            for &id in &row.retained.tracks {
                if board.tracks().binary_search_by_key(&id, |t| t.id).ok().is_some_and(|i| !hidden.contains(&board.tracks()[i].layer.to_string())) {
                    retained_copper.insert(id);
                }
            }
            for &id in &row.retained.arcs {
                let arcs = board.arc_tracks();
                if arcs.binary_search_by_key(&id, |a| a.id).ok().is_some_and(|i| !hidden.contains(&arcs[i].layer.to_string())) {
                    retained_copper.insert(id);
                }
            }
            for &id in &row.tracks {
                if board.tracks().binary_search_by_key(&id, |t| t.id).ok().is_some_and(|i| !hidden.contains(&board.tracks()[i].layer.to_string())) {
                    removed_copper.insert(id);
                }
            }
            for &id in &row.arcs {
                let arcs = board.arc_tracks();
                if arcs.binary_search_by_key(&id, |a| a.id).ok().is_some_and(|i| !hidden.contains(&arcs[i].layer.to_string())) {
                    removed_copper.insert(id);
                }
            }
            for &id in &row.retained.vias {
                if board.vias().binary_search_by_key(&id, |v| v.id).is_ok() {
                    retained_vias.insert(id);
                }
            }
            for &id in &row.vias {
                if board.vias().binary_search_by_key(&id, |v| v.id).is_ok() {
                    removed_vias.insert(id);
                }
            }
        }
        (retained_copper.len(), removed_copper.len(), retained_vias.len(), removed_vias.len())
    }

    /// Paint solid retained copper, dashed proposed removed copper, and distinct via markers
    /// over the board canvas on visible layers.
    pub(super) fn paint_canvas(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        camera: &crate::canvas_camera::Camera,
        board: BoardView<'_>,
        hidden: &BTreeSet<String>,
    ) {
        let Some(preview) = &self.preview else { return };
        let tokens = pcbcraft_chrome::Tokens::get();
        let retained_color = tokens.schematic_wire;
        let removed_color = tokens.error;
        let scale = camera.unit_step() / GRID_NM as f32;
        let screen = |points: &[Point]| -> Vec<Pos2> { points.iter().map(|&point| camera.screen(point, rect)).collect() };

        let paint_path = |points: Vec<Pos2>, width_nm: i64, color: egui::Color32, dashed: bool, chosen: bool| {
            let bounds = Rect::from_points(&points);
            let stroke = Stroke::new(if chosen { 3.0 } else { 2.0 }, color);
            let width = width_nm as f32 * scale;
            if width > stroke.width && rect.intersects(bounds.expand(width)) {
                painter.add(Shape::line(points.clone(), Stroke::new(width, color.gamma_multiply(if chosen { 0.45 } else { 0.25 }))));
            }
            let collapsed = !points.is_empty() && bounds.width().max(bounds.height()) < 1.0;
            let margin = if collapsed && dashed { 2.5 * stroke.width } else { stroke.width };
            if !rect.intersects(bounds.expand(margin)) {
                return;
            }
            if collapsed {
                if dashed {
                    painter.circle_stroke(bounds.center(), 2.0 * stroke.width, stroke);
                } else {
                    painter.circle_filled(bounds.center(), stroke.width, color);
                }
                return;
            }
            if dashed {
                painter.extend(Shape::dashed_line(&points, stroke, 6.0, 4.0));
            } else {
                painter.add(Shape::line(points, stroke));
            }
        };

        let paint_via = |id: Uuid, color: egui::Color32, removed: bool, chosen: bool| {
            let Ok(index) = board.vias().binary_search_by_key(&id, |v| v.id) else { return };
            let via = &board.vias()[index];
            let center = camera.screen(via.at, rect);
            let radius = (via.diameter_nm as f32 * scale * 0.5).max(4.0);
            let stroke = Stroke::new(if chosen { 2.5 } else { 1.75 }, color);
            if !rect.intersects(Rect::from_center_size(center, Vec2::splat(2.0 * radius + stroke.width))) {
                return;
            }
            painter.circle_filled(center, radius, color.gamma_multiply(if chosen { 0.45 } else { 0.25 }));
            if removed {
                // Distinct dashed outer ring + cross marker for proposed removed vias.
                let edge: Vec<Pos2> = (0..=24).map(|step| center + radius * Vec2::angled(step as f32 * std::f32::consts::TAU / 24.0)).collect();
                painter.extend(Shape::dashed_line(&edge, stroke, 4.0, 3.0));
                let arm = radius * 0.65;
                painter.line_segment([center + Vec2::new(-arm, -arm), center + Vec2::new(arm, arm)], stroke);
                painter.line_segment([center + Vec2::new(-arm, arm), center + Vec2::new(arm, -arm)], stroke);
            } else {
                // Solid outer ring for retained vias.
                painter.circle_stroke(center, radius, stroke);
            }
        };

        for row in &preview.loops {
            let chosen = row.selection.is_some_and(|id| self.selected.contains(&id));
            // Retained copper: solid lines and solid via rings.
            for &id in &row.retained.tracks {
                if let Ok(index) = board.tracks().binary_search_by_key(&id, |t| t.id) {
                    let track = &board.tracks()[index];
                    if !hidden.contains(&track.layer.to_string()) {
                        paint_path(screen(&[track.start, track.end]), track.width_nm, retained_color, false, chosen);
                    }
                }
            }
            for &id in &row.retained.arcs {
                if let Ok(index) = board.arc_tracks().binary_search_by_key(&id, |a| a.id) {
                    let arc = &board.arc_tracks()[index];
                    if !hidden.contains(&arc.layer.to_string()) {
                        paint_path(screen(&arc_chords(arc.center, arc.start, arc.end, arc.direction)), arc.width_nm, retained_color, false, chosen);
                    }
                }
            }
            for &id in &row.retained.vias {
                paint_via(id, retained_color, false, chosen);
            }
            // Proposed removed copper: dashed lines and dashed-cross via markers.
            for &id in &row.tracks {
                if let Ok(index) = board.tracks().binary_search_by_key(&id, |t| t.id) {
                    let track = &board.tracks()[index];
                    if !hidden.contains(&track.layer.to_string()) {
                        paint_path(screen(&[track.start, track.end]), track.width_nm, removed_color, true, chosen);
                    }
                }
            }
            for &id in &row.arcs {
                if let Ok(index) = board.arc_tracks().binary_search_by_key(&id, |a| a.id) {
                    let arc = &board.arc_tracks()[index];
                    if !hidden.contains(&arc.layer.to_string()) {
                        paint_path(screen(&arc_chords(arc.center, arc.start, arc.end, arc.direction)), arc.width_nm, removed_color, true, chosen);
                    }
                }
            }
            for &id in &row.vias {
                paint_via(id, removed_color, true, chosen);
            }
        }
    }
}

/// Tessellate a circular arc into chords for canvas overlay painting.
fn arc_chords(center: Point, start: Point, end: Point, direction: Direction) -> Vec<Point> {
    let Ok(geometry) = ArcGeometry::from_stroke(center, start, end, direction, MIN_WIDTH_NM) else { return vec![start, end] };
    let turn = match direction {
        Direction::Clockwise => geometry.sweep(),
        Direction::Counterclockwise => -geometry.sweep(),
    };
    let pieces = ((turn.abs() / std::f64::consts::TAU * CHORDS_PER_TURN).ceil() as usize).max(1);
    let between = (1..pieces).map(|piece| {
        let angle = geometry.start_angle() + turn * piece as f64 / pieces as f64;
        let along = |from: i64, part: f64| (from as f64 + geometry.radius() * part).round() as i64;
        Point { x_nm: along(center.x_nm, angle.cos()), y_nm: along(center.y_nm, angle.sin()) }
    });
    std::iter::once(start).chain(between).chain([end]).collect()
}

/// Compact item summary for a retained or proposed-removed path.
fn item_summary(tracks: usize, arcs: usize, vias: usize) -> String {
    let mut parts = Vec::new();
    if tracks > 0 {
        parts.push(if tracks == 1 { "1 track".to_owned() } else { format!("{tracks} tracks") });
    }
    if arcs > 0 {
        parts.push(if arcs == 1 { "1 arc".to_owned() } else { format!("{arcs} arcs") });
    }
    if vias > 0 {
        parts.push(if vias == 1 { "1 via".to_owned() } else { format!("{vias} vias") });
    }
    if parts.is_empty() { "0 items".to_owned() } else { parts.join(", ") }
}

/// Parse an optional UUID array parameter (`keep_tracks`) into a set.
fn parse_uuid_set(value: Option<&Value>) -> BTreeSet<Uuid> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().and_then(|s| Uuid::parse_str(s).ok()))
        .collect()
}

impl PcbApp {
    /// Open the Remove Loops review from Command Search using the supplied preview parameters.
    /// Validation errors return immediately to Command Search without opening the dialog.
    pub(super) fn begin_remove_loops_from_command(&mut self, ctx: &egui::Context, mut params: Value) -> Result<(), String> {
        if let Some(reason) = (LiveEditor { app: self, ctx }).refusal(REMOVE_LOOPS) {
            return Err(reason);
        }
        if let Some(object) = params.as_object_mut() {
            if !object.contains_key("board")
                && let Some(target) = self.views.active.board.target
            {
                object.insert("board".into(), json!(target.board));
            }
            object.insert("dry_run".into(), json!(true));
        }
        let nets = params.get("nets").cloned();
        let keep_tracks = parse_uuid_set(params.get("keep_tracks"));
        let job = self.session.prepare_copper_edit_owned(REMOVE_LOOPS, params).map_err(|error| error.to_string())?;
        let snapshot = job.source().clone();
        let board = snapshot.target().board;
        let mut queue = Queue::default();
        queue.submit(Request { id: 0, job });
        self.message = None;
        self.dialog = Dialog::RemoveLoops(Box::new(Edit {
            view: self.views.active.id(),
            board,
            snapshot,
            unit: self.preferences.units,
            nets,
            keep_tracks,
            selected: BTreeSet::new(),
            queue,
            next_request: 1,
            pending: Some((0, PendingKind::Preview)),
            preview: None,
            error: None,
        }));
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Selected straight and circular track IDs on the active board view, when showing `board`.
    fn selected_board_copper_for_keep(&self, board: Uuid) -> BTreeSet<Uuid> {
        let Some(target) = self.views.active.board.target.filter(|target| target.board == board) else {
            return BTreeSet::new();
        };
        let Some(view) = self.session.project().and_then(|project| project.board_view(target)) else {
            return BTreeSet::new();
        };
        self.views
            .active
            .board
            .tracks
            .selected
            .iter()
            .filter(|id| view.tracks().binary_search_by_key(*id, |t| t.id).is_ok() || view.arc_tracks().binary_search_by_key(*id, |a| a.id).is_ok())
            .copied()
            .collect()
    }

    /// Draw the Remove Loops review dialog, handle retained-path choices and subset selection,
    /// and apply only explicitly checked selections against the preview revision.
    pub(super) fn remove_loops_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = edit.current(&self.session);
        let mut ready: Option<PreparedCopperEdit> = None;
        if let Some(completion) = edit.queue.poll() {
            if let Some((pending_id, kind)) = edit.pending
                && completion.id == pending_id
            {
                edit.pending = None;
                match completion.report {
                    Ok(Some(Ok(prepared))) => match kind {
                        PendingKind::Preview => {
                            if let Some(loop_removal) = prepared.loop_removal() {
                                let report = loop_removal.report(edit.board, true);
                                match serde_json::from_value::<Preview>(report) {
                                    Ok(preview) => {
                                        let valid: BTreeSet<Uuid> = preview.loops.iter().filter_map(|row| row.selection).collect();
                                        edit.selected.retain(|id| valid.contains(id));
                                        edit.preview = Some(preview);
                                        edit.error = None;
                                    }
                                    Err(error) => edit.error = Some(error.to_string()),
                                }
                            } else {
                                edit.error = Some("Loop review returned no report.".into());
                            }
                        }
                        PendingKind::Apply => {
                            if prepared.is_effectful() && prepared.source().is_current(&self.session) {
                                ready = Some(prepared);
                            } else {
                                edit.error = Some(STALE.into());
                            }
                        }
                    },
                    Ok(Some(Err(error))) => edit.error = Some(error.to_string()),
                    Ok(None) => edit.error = Some("Loop review was canceled.".into()),
                    Err(message) => edit.error = Some(message),
                }
            }
            self.repaint_editors(ctx);
        }

        let busy = edit.queue.busy() || ready.is_some();
        let scope = edit.scope();
        let canvas_copper = self.selected_board_copper_for_keep(edit.board);
        let eligible = edit.eligible_count();
        let selected_count = edit.selected.len();
        let can_apply = current && !busy && selected_count > 0;
        let mut action: Option<Action> = None;
        let mut cancel = false;

        let closing = shell::dialog_width(ctx, "remove_loops_dialog", "Remove Loops", 620.0, |ui| {
            let net_scope = match edit.nets.as_ref().and_then(Value::as_array) {
                Some(nets) => format!("{} selected net{}", nets.len(), if nets.len() == 1 { "" } else { "s" }),
                None => "All nets".to_owned(),
            };
            let keep_note = if edit.keep_tracks.is_empty() {
                "no keep_tracks set".to_owned()
            } else {
                format!("keep_tracks: {}", edit.keep_tracks.len())
            };
            ui.label(format!("Revision {} · {net_scope} · {keep_note}", edit.snapshot.revision()));
            ui.label(shell::dim("Canvas: solid = retained copper, dashed = proposed removal, solid ring = retained via, dashed × = removed via."));
            if edit.preview.is_some() {
                ui.label(format!("Selected: {selected_count} of {eligible} eligible"));
            }

            if !canvas_copper.is_empty() || !edit.keep_tracks.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    if !canvas_copper.is_empty()
                        && controls::named_button(ui, current && !busy, "Use canvas selection as keep_tracks", format!("{scope}:use_selection"))
                            .clicked()
                    {
                        action = Some(Action::UseCanvasSelection);
                    }
                    if !edit.keep_tracks.is_empty()
                        && controls::named_button(ui, current && !busy, "Clear keep_tracks", format!("{scope}:clear_keep")).clicked()
                    {
                        action = Some(Action::ClearKeep);
                    }
                });
            }

            if !current {
                ui.label(shell::error(STALE));
            }
            if busy {
                let status = match edit.pending {
                    Some((_, PendingKind::Apply)) => "Applying selected loops…",
                    _ => "Searching for loops…",
                };
                ui.label(status);
                let fraction = edit.queue.progress().map_or(0.0, |progress| progress.completed as f32 / progress.total.max(1) as f32);
                controls::progress(ui, "remove_loops", fraction);
            }
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }

            if let Some(preview) = &edit.preview {
                ui.add_space(4.0);
                if preview.loops.is_empty() {
                    ui.label("No redundant loops found.");
                } else {
                    egui::ScrollArea::vertical().id_salt("remove_loops_candidates").max_height(CANDIDATES_HEIGHT).auto_shrink([false, true]).show(
                        ui,
                        |ui| {
                            for (index, row) in preview.loops.iter().enumerate() {
                                let net = row.net.as_deref().unwrap_or("No net");
                                ui.group(|ui| {
                                    if let Some(selection_id) = row.selection {
                                        let mut checked = edit.selected.contains(&selection_id);
                                        ui.add_enabled_ui(current && !busy, |ui| {
                                            if controls::named_checkbox(
                                                ui,
                                                &mut checked,
                                                &format!("Loop {} · {net}", index + 1),
                                                format!("{scope}:select:{index}"),
                                            )
                                            .changed()
                                            {
                                                if checked {
                                                    edit.selected.insert(selection_id);
                                                } else {
                                                    edit.selected.remove(&selection_id);
                                                }
                                            }
                                        });
                                        ui.label(egui::RichText::new(format!("Selection ID: {selection_id}")).monospace());
                                    } else {
                                        ui.strong(format!("Loop {} · {net}", index + 1));
                                    }
                                    let retained_len = units::label(row.retained.length_nm as i64, edit.unit);
                                    let removed_len = units::label(row.length_nm as i64, edit.unit);
                                    ui.label(format!(
                                        "Retained (solid): {retained_len} ({})",
                                        item_summary(row.retained.tracks.len(), row.retained.arcs.len(), row.retained.vias.len())
                                    ));
                                    ui.label(format!(
                                        "Proposed removal (dashed): {removed_len} ({})",
                                        item_summary(row.tracks.len(), row.arcs.len(), row.vias.len())
                                    ));
                                    if let Some(reason) = &row.exclusion {
                                        ui.label(shell::error(format!("Excluded: {reason}")));
                                    }
                                    let has_retained = !row.retained.tracks.is_empty() || !row.retained.arcs.is_empty();
                                    let has_alternate = !row.tracks.is_empty() || !row.arcs.is_empty();
                                    if has_retained || has_alternate {
                                        ui.horizontal_wrapped(|ui| {
                                            if has_retained
                                                && controls::named_button(
                                                    ui,
                                                    current && !busy,
                                                    "Keep retained path",
                                                    format!("{scope}:keep_retained:{index}"),
                                                )
                                                .clicked()
                                            {
                                                action = Some(Action::KeepRetained(index));
                                            }
                                            if has_alternate
                                                && controls::named_button(
                                                    ui,
                                                    current && !busy,
                                                    "Keep alternate path",
                                                    format!("{scope}:keep_alternate:{index}"),
                                                )
                                                .clicked()
                                            {
                                                action = Some(Action::KeepAlternate(index));
                                            }
                                        });
                                    }
                                });
                            }
                        },
                    );
                }

                if !preview.exclusions.is_empty() {
                    ui.add_space(6.0);
                    ui.strong(format!("Exclusions ({})", preview.exclusions.len()));
                    egui::ScrollArea::vertical().id_salt("remove_loops_exclusions").max_height(EXCLUSIONS_HEIGHT).auto_shrink([false, true]).show(
                        ui,
                        |ui| {
                            for (id, reason) in &preview.exclusions {
                                ui.label(format!("{id}: {reason}"));
                            }
                        },
                    );
                }
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if controls::named_button(ui, can_apply, "Apply", format!("{scope}:apply")).clicked() {
                    action = Some(Action::Apply);
                }
                cancel = controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
            });
        });

        // Even on the frame Apply finishes, dismissal wins over publication.
        if closing || cancel {
            edit.queue.cancel();
            self.repaint_editors(ctx);
            return;
        }

        if current && let Some(prepared) = ready {
            match self.session.commit_copper_edit(prepared) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                    return;
                }
                Err(error) => edit.error = Some(error.to_string()),
            }
        } else if current && let Some(action) = action {
            match action {
                Action::KeepRetained(index) => {
                    if let Some(row) = edit.preview.as_ref().and_then(|p| p.loops.get(index)) {
                        for id in row.tracks.iter().chain(&row.arcs) {
                            edit.keep_tracks.remove(id);
                        }
                        edit.keep_tracks.extend(row.retained.tracks.iter().chain(&row.retained.arcs).copied());
                    }
                    self.submit_remove_loops_job(&mut edit, PendingKind::Preview);
                }
                Action::KeepAlternate(index) => {
                    if let Some(row) = edit.preview.as_ref().and_then(|p| p.loops.get(index)) {
                        for id in row.retained.tracks.iter().chain(&row.retained.arcs) {
                            edit.keep_tracks.remove(id);
                        }
                        edit.keep_tracks.extend(row.tracks.iter().chain(&row.arcs).copied());
                    }
                    self.submit_remove_loops_job(&mut edit, PendingKind::Preview);
                }
                Action::UseCanvasSelection => {
                    edit.keep_tracks = canvas_copper;
                    self.submit_remove_loops_job(&mut edit, PendingKind::Preview);
                }
                Action::ClearKeep => {
                    edit.keep_tracks.clear();
                    self.submit_remove_loops_job(&mut edit, PendingKind::Preview);
                }
                Action::Apply if can_apply => {
                    self.submit_remove_loops_job(&mut edit, PendingKind::Apply);
                }
                Action::Apply => {}
            }
        }

        if edit.queue.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(8));
        }
        self.dialog = Dialog::RemoveLoops(edit);
    }

    /// Submit a preview or apply job for the active Remove Loops review.
    fn submit_remove_loops_job(&self, edit: &mut Edit, kind: PendingKind) {
        let apply = kind == PendingKind::Apply;
        if !apply {
            edit.selected.clear();
            edit.preview = None;
        }
        edit.error = None;
        let params = edit.request_params(apply);
        match self.session.prepare_copper_edit_owned(REMOVE_LOOPS, params) {
            Ok(job) => {
                let id = edit.next_request;
                edit.next_request += 1;
                edit.pending = Some((id, kind));
                edit.queue.submit(Request { id, job });
            }
            Err(error) => edit.error = Some(error.to_string()),
        }
    }
}