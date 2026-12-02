//! Reference text selection, local print properties, shared reference proposals, and pin/gate terminal swap review.
use crate::{
    PcbApp, ViewInput,
    board_drc::jobs::{Queue, Request, Work},
};
use egui::Ui;
use pcbcraft_chrome::{
    properties,
    units::{self, Unit},
};
use pcbcraft_engine::board::back_annotation::{PreparedRename, RenameJob};
use pcbcraft_engine::{
    board::{
        reference::{Resolved, Size, Text},
        view::FootprintView,
    },
    schematic::{Point, TextAlign},
};
use serde_json::{Value, json};

mod swap;
use swap::SwapDraft;

impl Work for RenameJob {
    type Output = Result<PreparedRename, pcbcraft_engine::CommandError>;
    fn source(&self) -> &pcbcraft_engine::board::work::Source {
        self.source()
    }
    fn progress(&self) -> pcbcraft_engine::board::work::Progress {
        self.progress()
    }
    fn step(&mut self, budget: usize) -> bool {
        self.step(budget)
    }
    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.take_result().transpose())
    }
}

/// A reference is its own edit target; its owning footprint supplies correspondence only.
#[derive(Debug, Default)]
pub(super) struct State {
    pub(super) selected: Option<String>,
    draft: Option<Edit>,
}

#[derive(Debug)]
struct Edit {
    source: ViewInput,
    footprint: String,
    appearance: Text,
    x: String,
    y: String,
    height: String,
    stroke: String,
    unit: Unit,
    dirty: bool,
    rename: Option<String>,
    rename_preview: Option<RenamePreview>,
    checked: Option<Box<PreparedRename>>,
    queue: Queue<RenameJob>,
    generation: u64,
    swap: Option<SwapDraft>,
    error: Option<String>,
}

#[derive(Debug)]
enum RenamePreview {
    Change { before: String, after: String },
    Unchanged,
}

pub(super) enum Action {
    Appearance { source: ViewInput, footprint: String, appearance: Option<Text>, offset: Point },
    Rename { source: ViewInput, checked: Box<PreparedRename> },
    PreviewRename { source: ViewInput, footprint: String, reference: String },
    PreviewSwap { source: ViewInput, footprint: String, gate: bool, from: String, to: String },
    ApplySwap { source: ViewInput, token: String },
    CancelSwap { token: String },
}

impl Edit {
    /// Capture one placement and its resolved defaults without freezing inherited print settings.
    fn new(footprint: &FootprintView<'_>, source: ViewInput, unit: Unit) -> Self {
        Self {
            source,
            footprint: footprint.id.clone(),
            appearance: footprint.reference_text.clone().unwrap_or_default(),
            x: units::edit_label(footprint.reference_offset.x_nm, unit),
            y: units::edit_label(footprint.reference_offset.y_nm, unit),
            height: units::edit_label(footprint.reference_appearance.size.height_nm, unit),
            stroke: units::edit_label(footprint.reference_appearance.size.stroke_width_nm, unit),
            unit,
            dirty: false,
            rename: None,
            rename_preview: None,
            checked: None,
            queue: Queue::default(),
            generation: 0,
            swap: None,
            error: None,
        }
    }

    /// Reformat valid dimensions on a display-unit change while retaining invalid typed input.
    fn set_units(&mut self, unit: Unit) {
        if self.unit != unit {
            for value in [&mut self.x, &mut self.y, &mut self.height, &mut self.stroke] {
                if let Ok(nm) = units::parse_length(value, self.unit) {
                    *value = units::edit_label(nm, unit);
                }
            }
            self.unit = unit;
        }
    }

    /// Parse the whole draft before creating a command, including paired physical dimensions.
    fn action(&self) -> Result<Action, String> {
        let length = |name: &str, value: &str| units::parse_length(value, self.unit).map_err(|error| format!("{name}: {error}"));
        let mut appearance = self.appearance.clone();
        if appearance.size.is_some() {
            appearance.size =
                Some(Size { height_nm: length("Text height", &self.height)?, stroke_width_nm: length("Text stroke width", &self.stroke)? });
        }
        let appearance = (appearance != Text::default()).then_some(appearance);
        if let Some(appearance) = &appearance {
            appearance.validate()?;
        }
        Ok(Action::Appearance {
            source: self.source,
            footprint: self.footprint.clone(),
            appearance,
            offset: Point { x_nm: length("Text X offset", &self.x)?, y_nm: length("Text Y offset", &self.y)? },
        })
    }
}

impl State {
    #[cfg(test)]
    pub(crate) fn checking_rename(&self) -> bool {
        self.draft.as_ref().is_some_and(|edit| edit.queue.busy())
    }

    /// Preserve a draft for repeated selection of the same reference; changing targets drops its draft.
    pub(super) fn select(&mut self, footprint: String) {
        if self.selected.as_ref() != Some(&footprint) {
            self.selected = Some(footprint);
            self.draft = None;
        }
    }

    /// Keep errors editable after a refused command and reload resolved fields after success.
    fn completed(&mut self, error: Option<String>) {
        if let Some(error) = error {
            if let Some(edit) = &mut self.draft {
                edit.rename_preview = None;
                edit.error = Some(error);
            }
        } else {
            self.draft = None;
        }
    }

    /// Present local print controls, an explicit shared-reference rename, and pin/gate terminal swap review, bound to this view/revision.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        footprint: &FootprintView<'_>,
        source: ViewInput,
        unit: Unit,
        enabled: bool,
        body_height: f32,
    ) -> Option<Action> {
        let replace = self.draft.as_ref().is_none_or(|edit| {
            edit.footprint != footprint.id || (edit.source != source && !edit.dirty && edit.rename.is_none() && edit.swap.is_none())
        });
        if replace {
            self.draft = Some(Edit::new(footprint, source, unit));
        }
        let edit = self.draft.as_mut()?;
        edit.set_units(unit);
        ui.strong("Silkscreen text");
        properties::field(ui, "Part", |ui| {
            ui.label(footprint.reference.as_ref());
            if !footprint.component.is_empty()
                && edit.rename.is_none()
                && edit.swap.is_none()
                && ui
                    .add_enabled(enabled && !edit.dirty && edit.source == source, egui::Button::new("Rename…").small())
                    .on_hover_text("Rename the component in the schematic, PCB and outputs. Apply or reset pending silkscreen edits first.")
                    .clicked()
            {
                edit.rename = Some(footprint.reference.to_string());
            }
        });
        if edit.source != source {
            ui.label("The board changed. Reload properties to continue.");
            if ui.button("Reload properties").clicked() {
                self.draft = None;
            }
            return None;
        }
        if edit.rename.is_some() {
            return egui::ScrollArea::vertical()
                .id_salt("reference_rename")
                .max_height(body_height)
                .show(ui, |ui| {
                    let reference = edit.rename.as_mut()?;
                    if properties::text(ui, "Reference", reference).changed() {
                        edit.generation += 1;
                        edit.queue.cancel();
                        edit.checked = None;
                        edit.rename_preview = None;
                        edit.error = None;
                    }
                    let reference = reference.clone();
                    if let Some(completion) = edit.queue.poll()
                        && completion.id == edit.generation
                    {
                        match completion.report {
                            Ok(Some(Ok(checked))) => {
                                let change = &checked.report()["back_annotation_preview"]["changes"][0];
                                edit.rename_preview = Some(match (change["before"].as_str(), change["after"].as_str()) {
                                    (Some(before), Some(after)) => RenamePreview::Change { before: before.to_owned(), after: after.to_owned() },
                                    _ => RenamePreview::Unchanged,
                                });
                                edit.checked = Some(Box::new(checked));
                            }
                            Ok(Some(Err(error))) => edit.error = Some(error.to_string()),
                            Err(message) => edit.error = Some(message),
                            Ok(None) => (),
                        }
                    }
                    if edit.queue.busy() {
                        ui.label("Checking project save limits…");
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(8));
                    }
                    let preview =
                        ui.add_enabled(enabled && !edit.queue.busy(), pcbcraft_chrome::settings::action_button("Preview rename", false)).clicked();
                    let reviewed = matches!(edit.rename_preview, Some(RenamePreview::Change { .. })) && edit.checked.is_some();
                    let apply = ui.add_enabled(enabled && reviewed, egui::Button::new("Rename part")).clicked();
                    if ui.button("Cancel rename").clicked() {
                        edit.generation += 1;
                        edit.queue.cancel();
                        edit.checked = None;
                        edit.rename = None;
                        edit.rename_preview = None;
                        edit.error = None;
                        return None;
                    }
                    match &edit.rename_preview {
                        Some(RenamePreview::Change { before, after }) => {
                            ui.label(format!("Shared reference: {before} → {after}"));
                        }
                        Some(RenamePreview::Unchanged) => {
                            ui.label("No reference change");
                        }
                        None => {
                            ui.label("Preview the reference change before applying.");
                        }
                    }
                    if let Some(error) = &edit.error {
                        ui.label(error);
                    }
                    if preview {
                        Some(Action::PreviewRename { source: edit.source, footprint: edit.footprint.clone(), reference })
                    } else {
                        edit.checked.take_if(|_| apply).map(|checked| Action::Rename { source: edit.source, checked })
                    }
                })
                .inner;
        }
        if edit.swap.is_some() {
            return swap::show(ui, edit, enabled, body_height);
        }
        if ui.add_enabled(enabled && !edit.dirty && !footprint.pending_removal, egui::Button::new("Swap pins or gates…")).clicked() {
            edit.error = None;
            edit.swap = Some(SwapDraft::default());
        }
        let mut action = None;
        ui.add_enabled_ui(enabled, |ui| {
            egui::ScrollArea::vertical().id_salt("reference_fields").max_height(body_height).show(ui, |ui| {
                appearance_fields(
                    ui,
                    edit,
                    &footprint.reference_appearance,
                    &footprint.reference,
                    footprint.pads.iter().any(|pad| pad.copper.is_some()),
                );
                egui::CollapsingHeader::new("Position").show(ui, |ui| {
                    if properties::text(ui, "X offset", &mut edit.x).changed() {
                        edit.dirty = true;
                    }
                    if properties::text(ui, "Y offset", &mut edit.y).changed() {
                        edit.dirty = true;
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.add_enabled(edit.dirty, pcbcraft_chrome::settings::action_button("Apply changes", true)).clicked() {
                    match edit.action() {
                        Ok(value) => action = Some(value),
                        Err(error) => edit.error = Some(error),
                    }
                }
                if ui
                    .add(pcbcraft_chrome::settings::action_button("Reset silkscreen", false))
                    .on_hover_text("Restore component reference text, default appearance and the library's reference position.")
                    .clicked()
                {
                    action = Some(Action::Appearance {
                        source: edit.source,
                        footprint: edit.footprint.clone(),
                        appearance: None,
                        offset: pcbcraft_engine::board::DEFAULT_REFERENCE_OFFSET,
                    });
                }
            });
        });
        if let Some(error) = &edit.error {
            ui.label(error);
        }
        action
    }
}

/// Edit sparse appearance values. Explicit values remain overrides until the user resets them.
fn appearance_fields(ui: &mut Ui, edit: &mut Edit, resolved: &Resolved, reference: &str, physical: bool) {
    ui.add_enabled_ui(physical, |ui| {
        let mut linked = edit.appearance.text.is_none();
        if ui.checkbox(&mut linked, "Use part reference").changed() {
            edit.appearance.text = (!linked).then(|| reference.to_owned());
            edit.dirty = true;
        }
        if !linked {
            let mut text = edit.appearance.text.clone().unwrap_or_else(|| reference.to_owned());
            if properties::text(ui, "Printed text", &mut text).changed() {
                edit.appearance.text = Some(text);
                edit.dirty = true;
            }
        }
        let original = edit.appearance.clone();
        let label = match edit.appearance.font.as_deref() {
            Some("pcbcraft-technical-1") => "Technical",
            Some(_) => "Legacy stroke",
            None => "Library default",
        };
        properties::select(ui, "Font", ui.scope_id().with("reference_font"), label, |ui| {
            ui.selectable_value(&mut edit.appearance.font, None, "Library default");
            ui.selectable_value(&mut edit.appearance.font, Some("pcbcraft-technical-1".into()), "Technical");
            ui.selectable_value(&mut edit.appearance.font, Some("pcbcraft-stroke-1".into()), "Legacy stroke");
        });
        let height = properties::text(ui, "Height", &mut edit.height).changed();
        let stroke = properties::text(ui, "Stroke", &mut edit.stroke).changed();
        if height || stroke {
            edit.appearance.size.get_or_insert(resolved.size);
            edit.dirty = true;
        }
        let mut rotation = edit.appearance.rotation.unwrap_or(0);
        if properties::angle(ui, "Rotation", &mut rotation).changed() {
            edit.appearance.rotation = Some(rotation);
        }
        let align = match edit.appearance.align {
            None => "Default",
            Some(TextAlign::Start) => "Left",
            Some(TextAlign::Middle) => "Center",
            Some(TextAlign::End) => "Right",
        };
        properties::select(ui, "Alignment", ui.scope_id().with("reference_align"), align, |ui| {
            ui.selectable_value(&mut edit.appearance.align, None, "Default");
            ui.selectable_value(&mut edit.appearance.align, Some(TextAlign::Start), "Left");
            ui.selectable_value(&mut edit.appearance.align, Some(TextAlign::Middle), "Center");
            ui.selectable_value(&mut edit.appearance.align, Some(TextAlign::End), "Right");
        });
        let mut visible = edit.appearance.visible.unwrap_or(resolved.visible);
        if ui.checkbox(&mut visible, "Show silkscreen text").changed() {
            edit.appearance.visible = Some(visible);
        }
        edit.dirty |= original != edit.appearance;
    });
}

impl PcbApp {
    /// Delete on reference selection hides its ink and retains the physical package and component.
    pub(super) fn hide_selected_reference(&mut self) -> bool {
        let Some(id) = self.views.active.board.reference.selected.clone() else { return false };
        let Some(source) = self.views.active.input(&self.session) else { return true };
        let footprint =
            self.session.project().and_then(|project| project.board_view(self.views.active.board.target?)).and_then(|board| board.footprint(&id));
        if let Some(footprint) = footprint {
            let mut appearance = footprint.reference_text.clone().unwrap_or_default();
            appearance.visible = Some(false);
            let offset = footprint.reference_offset;
            self.apply_reference_action(Action::Appearance { source, footprint: id, appearance: Some(appearance), offset });
        }
        true
    }

    /// Validate form authority before running an appearance edit, reference rename, terminal-swap apply, or read-only preview (`CancelSwap` discards its token directly without re-checking view authority).
    pub(super) fn apply_reference_action(&mut self, action: Action) {
        let source = match &action {
            Action::Appearance { source, .. }
            | Action::Rename { source, .. }
            | Action::PreviewRename { source, .. }
            | Action::PreviewSwap { source, .. }
            | Action::ApplySwap { source, .. } => *source,
            Action::CancelSwap { token } => {
                // Another client may already have replaced the discarded proposal.
                let _ = self.session.apply(pcbcraft_engine::CANCEL_SWAP, &json!({"plan_token":token}));
                return;
            }
        };
        if !self.views.active.accepts(source, &self.session) {
            self.views.active.board.reference.completed(Some("View or board changed; reload properties to continue.".into()));
            return;
        }
        match action {
            Action::Appearance { footprint, appearance, offset, .. } => {
                if let Some(target) = self.views.active.board.target {
                    self.run(pcbcraft_engine::SET_FOOTPRINT_REFERENCE_TEXT, &json!({"board":target.board,"footprint":footprint,"appearance":appearance,"offset":offset,"expected_revision":source.revision}));
                }
            }
            Action::PreviewRename { footprint, reference, .. } => {
                self.preview_reference_rename(source, footprint, reference);
                return;
            }
            Action::PreviewSwap { footprint, gate, from, to, .. } => {
                self.preview_terminal_swap(source, footprint, gate, from, to);
                return;
            }
            Action::ApplySwap { token, .. } => {
                if let Some(target) = self.views.active.board.target {
                    self.run(pcbcraft_engine::APPLY_SWAP, &json!({"board":target.board,"plan_token":token,"expected_revision":source.revision}));
                }
            }
            Action::CancelSwap { .. } => return,
            Action::Rename { checked, .. } => {
                self.file_notice = None;
                self.message = self.session.apply_reviewed_reference(*checked).err().map(|error| error.to_string());
                self.views.sync(&self.session);
            }
        }
        self.views.active.board.reference.completed(self.message.clone());
    }

    /// Capture the current form and queue the shared detached swap preparation.
    fn preview_terminal_swap(&mut self, source: ViewInput, footprint: String, gate: bool, from: String, to: String) {
        let Some(target) = self.views.active.board.target else { return };
        let kind = if gate { "gate" } else { "pin" };
        let result = self.session.prepare_terminal_swap(&json!({
            "board":target.board,"footprint":footprint,"kind":kind,"from":from,"to":to,"expected_revision":source.revision
        }));
        if let Some(edit) = &mut self.views.active.board.reference.draft
            && let Some(swap) = &mut edit.swap
        {
            swap.review = None;
            match result {
                Ok(job) => {
                    swap.queue.submit(crate::board_drc::jobs::Request { id: 0, job });
                    swap.pending = true;
                }
                Err(error) => edit.error = Some(error.to_string()),
            }
        }
    }

    /// Adopt completed reviews only if their form, board, and snapshot still own the request.
    pub(super) fn poll_reference_swaps(&mut self, ctx: &egui::Context) {
        let blocked = self.close_allowed
            || !matches!(self.dialog, crate::Dialog::None)
            || self.files.busy()
            || self.project_action_pending()
            || self.parts.is_modal();
        for view in self.views.all_mut() {
            let current = view.input(&self.session);
            let Some(edit) = &mut view.board.reference.draft else { continue };
            let Some(swap) = &mut edit.swap else { continue };
            if !swap.queue.busy() {
                continue;
            }
            if swap.pending && (blocked || current != Some(edit.source)) {
                swap.queue.cancel();
                swap.pending = false;
                edit.error = Some("View or board changed; reload properties to continue.".into());
            }
            if let Some(done) = swap.queue.poll() {
                if std::mem::take(&mut swap.pending) {
                    let result = done.report.and_then(|result| {
                        let review = result.ok_or_else(|| "Swap review canceled".to_owned())?.map_err(|error| error.to_string())?;
                        self.session.install_terminal_swap_preview(review).map_err(|error| error.to_string())
                    });
                    match result {
                        Ok(report) => swap.review = report.get("back_annotation_preview").cloned(),
                        Err(error) => edit.error = Some(error),
                    }
                }
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(8));
            }
        }
    }

    /// Show only the response to this form's proposal; preserve input on errors and no-ops.
    fn preview_reference_rename(&mut self, source: ViewInput, footprint: String, reference: String) {
        let Some(target) = self.views.active.board.target else { return };
        let result = self.session.prepare_reference_rename(
            pcbcraft_engine::PREVIEW_REFERENCE_RENAME,
            &json!({"board":target.board,"footprint":footprint,"reference":reference,"expected_revision":source.revision}),
        );
        if let Some(edit) = &mut self.views.active.board.reference.draft {
            edit.rename_preview = None;
            edit.error = None;
            edit.checked = None;
            match result {
                Ok(job) => {
                    edit.generation += 1;
                    edit.queue.submit(Request { id: edit.generation, job });
                }
                Err(error) => edit.error = Some(error.to_string()),
            }
        }
    }
}
