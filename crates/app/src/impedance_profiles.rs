//! Designer editor for board-owned target declarations (not an impedance solver).
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ops::Range,
    time::Duration,
};

use pcbcraft_engine::{
    CommandError, Session,
    board::{
        impedance::{self, Dimensions, Layer, Mode, Profile, ProfileJob, Target, WidthCheckJob},
        view::BoardTarget,
    },
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    Dialog, PcbApp, ViewId, ViewInput, Workspace,
    board_drc::jobs::{Queue, Request},
    shell,
};

#[derive(Debug)]
pub(super) struct Draft {
    source: ViewInput,
    board: BoardTarget,
    opening: u64,
    revision: u64,
    copper: CopperLayers,
    profiles: Vec<Profile>,
    saved_ids: BTreeSet<Uuid>,
    selected: usize,
    pending: Queue<ProfileJob>,
    notice: Option<String>,
    error: Option<String>,
    check_copper: String,
    check_pending: Queue<WidthCheckJob>,
    check_report: Option<Value>,
    check_error: Option<String>,
}

/// The physical order and ID index stay fixed for the lifetime of a captured draft.
#[derive(Debug)]
struct CopperLayers {
    ordered: Vec<(Uuid, String)>,
    positions: HashMap<Uuid, usize>,
}

impl CopperLayers {
    fn new(ordered: Vec<(Uuid, String)>) -> Self {
        let positions = ordered.iter().enumerate().map(|(i, (id, _))| (*id, i)).collect();
        Self { ordered, positions }
    }

    fn label(&self, current: Option<Uuid>, range: &Range<usize>) -> &str {
        current.map_or("None", |id| self.positions.get(&id).filter(|i| range.contains(i)).map_or("Not on this side", |&i| &self.ordered[i].1))
    }
}

impl Draft {
    /// Keep the containing window bound to its captured board view while this modal is open.
    pub(super) fn source(&self) -> ViewInput {
        self.source
    }

    fn capture(session: &Session, source: ViewInput, board: BoardTarget) -> Option<Self> {
        let project = session.project()?;
        let setup = project.board_view(board)?.setup()?;
        let profiles = project.impedance_profiles().to_vec();
        let saved_ids = profiles.iter().map(|profile| profile.id).collect();
        Some(Self {
            source,
            board,
            opening: session.history_root_revision(),
            revision: session.revision(),
            copper: CopperLayers::new(
                setup
                    .copper_stack()
                    .filter_map(|row| {
                        let index = setup.layers().binary_search_by_key(&row.layer, |layer| layer.id).ok()?;
                        Some((row.layer, setup.layers()[index].name.clone()))
                    })
                    .collect(),
            ),
            profiles,
            saved_ids,
            selected: 0,
            pending: Queue::default(),
            notice: None,
            error: None,
            check_copper: String::new(),
            check_pending: Queue::default(),
            check_report: None,
            check_error: None,
        })
    }

    fn selected_saved_profile(&self) -> Option<Uuid> {
        self.profiles.get(self.selected).map(|profile| profile.id).filter(|id| self.saved_ids.contains(id))
    }

    fn submit_width_check(&mut self, session: &Session, profile: Uuid) -> Result<(), CommandError> {
        let job = session.prepare_impedance_width_check(&json!({
            "board": self.board.board,
            "bindings": [{"copper": self.check_copper.trim(), "profile": profile}],
        }))?;
        self.check_pending.submit(Request { id: 0, job });
        Ok(())
    }

    fn current(&self, session: &Session) -> bool {
        session.history_root_revision() == self.opening
            && session.revision() == self.revision
            && session.project().and_then(|project| project.board_target()) == Some(self.board)
    }

    fn submit(&mut self, session: &Session, preview: bool) -> Result<(), CommandError> {
        let job = session.prepare_impedance_profiles(json!({
            "board": self.board.board, "expected_revision": self.revision, "profiles": self.profiles, "dry_run": preview
        }))?;
        self.pending.submit(Request { id: u64::from(preview), job });
        Ok(())
    }

    fn add(&mut self) -> Result<(), String> {
        let names: BTreeSet<_> = self.profiles.iter().map(|p| Profile::name_key(&p.name)).collect();
        let name = (1..=impedance::MAX_PROFILES)
            .map(|i| format!("Profile {i}"))
            .find(|name| !names.contains(&Profile::name_key(name)))
            .ok_or("No unused default profile name")?;
        let profile = Profile::new_target(name, Target { mode: Mode::SingleEnded, nominal_milliohm: 50_000, tolerance_milliohm: 5_000 })
            .map_err(|error| error.to_string())?;
        self.profiles.push(profile);
        self.selected = self.profiles.len() - 1;
        Ok(())
    }

    fn fields(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            let label = self.profiles.get(self.selected).map_or("No profiles", |p| p.name.as_str());
            egui::ComboBox::from_id_salt("impedance-profile")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    for (i, profile) in self.profiles.iter().enumerate() {
                        ui.selectable_value(&mut self.selected, i, &profile.name).on_hover_text(&profile.name);
                    }
                })
                .response
                .on_hover_text(label);
            if ui.add_enabled(self.profiles.len() < impedance::MAX_PROFILES, egui::Button::new("Add profile")).clicked() {
                match self.add() {
                    Ok(()) => changed = true,
                    Err(error) => self.error = Some(error),
                }
            }
            if ui.add_enabled(!self.profiles.is_empty(), egui::Button::new("Remove profile")).clicked() {
                self.profiles.remove(self.selected);
                changed = true;
                self.selected = self.selected.min(self.profiles.len().saturating_sub(1));
            }
        });
        let Some(profile) = self.profiles.get_mut(self.selected) else { return changed };
        ui.horizontal(|ui| {
            let label = ui.label("Profile name");
            changed |= ui.text_edit_singleline(&mut profile.name).labelled_by(label.id).changed();
        });
        let previous_mode = profile.target.mode;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut profile.target.mode, Mode::SingleEnded, "Single-ended");
            ui.selectable_value(&mut profile.target.mode, Mode::Differential, "Differential");
        });
        if previous_mode != profile.target.mode {
            changed = true;
            for row in &mut profile.layers {
                if let Some(dims) = &mut row.dimensions {
                    dims.gap_nm = (profile.target.mode == Mode::Differential).then_some(150_000);
                }
            }
        }
        ui.horizontal(|ui| {
            changed |= number(ui, "Nominal (mΩ)", &mut profile.target.nominal_milliohm, 1..=u32::MAX);
            changed |= number(ui, "Tolerance (mΩ)", &mut profile.target.tolerance_milliohm, 0..=u32::MAX / 2);
        });
        let used: HashSet<_> = profile.layers.iter().map(|row| row.signal).collect();
        let next = self.copper.ordered.iter().find(|(id, _)| !used.contains(id)).map(|(id, _)| *id);
        if let Some(signal) = next.filter(|_| profile.layers.len() < impedance::MAX_LAYERS)
            && ui.button("Add signal layer").clicked()
        {
            changed = true;
            profile.layers.push(Layer { signal, reference_above: None, reference_below: None, dimensions: None });
        }
        egui::ScrollArea::vertical().max_height(310.0).show(ui, |ui| {
            let mut remove = None;
            for (i, row) in profile.layers.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        let mut signal = Some(row.signal);
                        let count = self.copper.ordered.len();
                        changed |= layer_choice(ui, "Signal", &mut signal, &self.copper, 0..count, false);
                        if let Some(signal) = signal {
                            row.signal = signal;
                        }
                        let position = self.copper.positions.get(&row.signal).copied();
                        changed |= layer_choice(ui, "Above", &mut row.reference_above, &self.copper, 0..position.unwrap_or(0), true);
                        changed |= layer_choice(ui, "Below", &mut row.reference_below, &self.copper, position.map_or(count, |i| i + 1)..count, true);
                        if ui.button("Remove layer").clicked() {
                            remove = Some(i);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let mut has_dimensions = row.dimensions.is_some();
                        if ui.checkbox(&mut has_dimensions, "Declare dimensions").changed() {
                            changed = true;
                            row.dimensions = has_dimensions
                                .then_some(Dimensions { width_nm: 150_000, gap_nm: (profile.target.mode == Mode::Differential).then_some(150_000) });
                        }
                        if let Some(dims) = &mut row.dimensions {
                            changed |= number(ui, "Width (nm)", &mut dims.width_nm, 1..=impedance::MAX_DIMENSION_NM);
                            if let Some(gap) = &mut dims.gap_nm {
                                changed |= number(ui, "Gap (nm)", gap, 1..=impedance::MAX_DIMENSION_NM);
                            }
                        }
                    });
                });
            }
            if let Some(i) = remove {
                profile.layers.remove(i);
                changed = true;
            }
        });
        changed
    }
}

fn number(ui: &mut egui::Ui, label: &str, value: &mut u32, range: std::ops::RangeInclusive<u32>) -> bool {
    let label = ui.label(label);
    ui.add(egui::DragValue::new(value).range(range)).labelled_by(label.id).changed()
}

fn layer_choice(ui: &mut egui::Ui, caption: &str, current: &mut Option<Uuid>, layers: &CopperLayers, range: Range<usize>, optional: bool) -> bool {
    ui.label(caption);
    let before = *current;
    let label = layers.label(before, &range);
    egui::ComboBox::from_id_salt(caption)
        .selected_text(label)
        .show_ui(ui, |ui| {
            if optional {
                ui.selectable_value(current, None, "None");
            }
            for (id, name) in &layers.ordered[range] {
                ui.selectable_value(current, Some(*id), name).on_hover_text(name);
            }
        })
        .response
        .on_hover_text(label);
    before != *current
}

impl PcbApp {
    pub(super) fn begin_impedance_profiles(&mut self, view: ViewId) {
        if !matches!(self.dialog, Dialog::None) || self.files.busy() || self.project_action_pending() {
            return;
        }
        let Some(editor) = self.views.view(view).filter(|v| v.workspace == Workspace::Board && v.definition.is_none()) else {
            return;
        };
        let Some(source) = editor.input(&self.session) else {
            return;
        };
        let Some(board) = editor.board.target else {
            return;
        };
        if let Some(draft) = Draft::capture(&self.session, source, board) {
            self.dialog = Dialog::ImpedanceProfiles(Box::new(draft));
        } else {
            self.message = Some("Initialize Board Setup before editing impedance profiles.".into());
        }
    }

    pub(super) fn impedance_profiles_dialog(&mut self, ctx: &egui::Context, mut draft: Box<Draft>) {
        if self.views.view(draft.source.view()).is_none() {
            draft.pending.cancel();
            draft.check_pending.cancel();
            return;
        }
        let current = draft.current(&self.session) && self.views.view(draft.source.view()).is_some_and(|v| v.accepts(draft.source, &self.session));
        let mut submit = None;
        let mut run_check = None;
        let mut cancel = false;
        let closing = shell::dialog(ctx, "impedance_profiles", "Impedance Profiles", |ui| {
            ui.label("Board-owned target declarations. No calculation or electrical verification.");
            let previous_profile = draft.selected_saved_profile();
            if ui.add_enabled_ui(current && !draft.pending.busy() && !draft.check_pending.busy(), |ui| draft.fields(ui)).inner {
                draft.notice = None;
                draft.error = None;
            }
            if !draft.saved_ids.is_empty() {
                ui.separator();
                ui.label("Check routed widths against the selected saved profile (read-only).");
                let selected_saved = draft.selected_saved_profile();
                if !current || previous_profile != selected_saved {
                    draft.check_report = None;
                    draft.check_error = None;
                }
                ui.horizontal(|ui| {
                    let label = ui.label("Copper object");
                    if ui
                        .add_enabled(
                            current && !draft.check_pending.busy(),
                            egui::TextEdit::singleline(&mut draft.check_copper).hint_text("Pad (footprint-1:1), track or via UUID"),
                        )
                        .labelled_by(label.id)
                        .on_hover_text("Enter a pad address (footprint-N:pad), track UUID or via UUID on the net to check")
                        .changed()
                    {
                        draft.check_report = None;
                        draft.check_error = None;
                    }
                    let can_check = current && !draft.pending.busy() && !draft.check_pending.busy() && selected_saved.is_some();
                    // egui shows `on_hover_text` only on enabled widgets; say why a disabled check is unavailable.
                    let unavailable = if selected_saved.is_none() {
                        "Apply this profile before checking routed widths against it"
                    } else if !current {
                        "Board changed. Close and reopen this editor."
                    } else {
                        "Wait for the current preview or width check to finish"
                    };
                    if ui
                        .add_enabled(can_check, egui::Button::new("Check widths"))
                        .on_hover_text("Compare routed track widths on the bound net with this saved profile's declared widths")
                        .on_disabled_hover_text(unavailable)
                        .clicked()
                    {
                        run_check = selected_saved;
                    }
                });
                if draft.check_pending.busy() {
                    ui.label("Checking routed widths…");
                }
                if let Some(error) = &draft.check_error {
                    ui.label(shell::error(error));
                }
                if let Some(report) = &draft.check_report {
                    let summary = report["summary"].as_str().unwrap_or("Width check complete.");
                    ui.label(summary).on_hover_text(summary);
                    let total_findings = report["total_findings"].as_u64().unwrap_or(0);
                    let counts = format!(
                        "Checked: {} | Conforming: {} | Findings: {}",
                        report["checked_tracks"].as_u64().unwrap_or(0),
                        report["conforming_tracks"].as_u64().unwrap_or(0),
                        total_findings,
                    );
                    ui.label(&counts).on_hover_text(&counts);
                    if let Some(findings) = report["findings"].as_array().filter(|items| !items.is_empty()) {
                        let shown = findings.len().min(50);
                        egui::ScrollArea::vertical().id_salt("impedance-width-findings").max_height(120.0).show(ui, |ui| {
                            for finding in findings.iter().take(shown) {
                                let kind = finding["kind"].as_str().unwrap_or("finding");
                                let msg = finding["message"].as_str().unwrap_or("");
                                let track = finding["track"].as_str().unwrap_or("");
                                let line = format!("{kind}: {msg}");
                                let tooltip = format!("{line}\nTrack: {track}");
                                ui.label(&line).on_hover_text(tooltip);
                            }
                            if total_findings > shown as u64 {
                                ui.label(format!("Showing first {shown} of {total_findings} findings."));
                            }
                        });
                    }
                }
            }
            if !current {
                ui.label(shell::error("Board changed. Close and reopen this editor."));
            }
            if let Some(error) = &draft.error {
                ui.label(shell::error(error));
            }
            if let Some(notice) = &draft.notice {
                ui.label(notice);
            }
            if draft.pending.busy() {
                ui.label("Validating the proposed catalog…");
            }
            ui.horizontal(|ui| {
                let enabled = current && !draft.pending.busy() && !draft.check_pending.busy();
                if ui.add_enabled(enabled, egui::Button::new("Preview")).clicked() {
                    submit = Some(true);
                }
                if ui.add_enabled(enabled, egui::Button::new("Apply profiles")).clicked() {
                    submit = Some(false);
                }
                cancel = ui.button("Close").clicked();
            });
        });
        if closing || cancel {
            draft.pending.cancel();
            draft.check_pending.cancel();
            return;
        }
        if !current {
            draft.pending.cancel();
            draft.check_pending.cancel();
        }
        if let Some(profile) = run_check {
            draft.check_report = None;
            draft.check_error = draft.submit_width_check(&self.session, profile).err().map(|error| error.to_string());
        }
        if let Some(done) = draft.check_pending.poll()
            && current
        {
            let result = done
                .report
                .and_then(|report| report.ok_or("Impedance width check canceled".into()))
                .and_then(|report| report.map_err(|error| error.to_string()));
            match result {
                Ok(report) => {
                    draft.check_report = Some(report["impedance_width_check"].clone());
                    draft.check_error = None;
                }
                Err(error) => {
                    draft.check_report = None;
                    draft.check_error = Some(error);
                }
            }
        }
        if let Some(preview) = submit {
            draft.notice = None;
            draft.error = draft.submit(&self.session, preview).err().map(|error| error.to_string());
        }
        if let Some(done) = draft.pending.poll()
            && current
        {
            let preview = done.id == 1;
            let result = done
                .report
                .and_then(|report| report.ok_or("Impedance profile preparation canceled".into()))
                .and_then(|report| report.map_err(|e| e.to_string()))
                .and_then(|prepared| self.session.commit_impedance_profiles(prepared, || Ok::<_, CommandError>(())).map_err(|e| e.to_string()));
            match result {
                Ok(report) if !preview => {
                    draft.check_pending.cancel();
                    self.views.sync(&self.session);
                    self.file_notice = Some(
                        if report["changed"] == true {
                            "Impedance profiles applied. Undo reverts the catalog."
                        } else {
                            "Impedance profiles unchanged."
                        }
                        .into(),
                    );
                    self.message = None;
                    self.repaint_editors(ctx);
                    return;
                }
                Ok(report) => {
                    draft.notice = Some(
                        if report["changed"] == true {
                            "Preview valid. Apply profiles to save this draft."
                        } else {
                            "Preview valid; catalog is unchanged."
                        }
                        .into(),
                    )
                }
                Err(error) => draft.error = Some(error),
            }
        }
        if draft.pending.busy() || draft.check_pending.busy() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
        self.dialog = Dialog::ImpedanceProfiles(draft);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_labels_follow_physical_order_and_exclude_the_signal() {
        // Reverse UUID order to ensure lookup positions come from the captured stack.
        let layers = CopperLayers::new((1..=64).rev().map(|i| (Uuid::from_u128(i), format!("Copper {i}"))).collect());
        for (i, (id, name)) in layers.ordered.iter().enumerate() {
            assert_eq!(layers.label(Some(*id), &(0..64)), name);
            assert_eq!(layers.label(Some(*id), &(0..i)), "Not on this side");
            assert_eq!(layers.label(Some(*id), &(i + 1..64)), "Not on this side");
            if i > 0 {
                let (above, label) = &layers.ordered[i - 1];
                assert_eq!(layers.label(Some(*above), &(0..i)), label);
            }
        }
        assert_eq!(layers.label(None, &(0..0)), "None");
        assert_eq!(layers.label(Some(Uuid::nil()), &(0..64)), "Not on this side");
    }
}
