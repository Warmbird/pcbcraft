//! Designer editor for board-owned target declarations (not an impedance solver).
use std::time::Duration;

use pcbcraft_engine::{
    CommandError, Session,
    board::{
        impedance::{self, Dimensions, Layer, Mode, Profile, ProfileJob, Target},
        view::BoardTarget,
    },
};
use serde_json::json;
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
    copper: Vec<(Uuid, String)>,
    profiles: Vec<Profile>,
    selected: usize,
    pending: Queue<ProfileJob>,
    notice: Option<String>,
    error: Option<String>,
}

impl Draft {
    /// Keep the containing window bound to its captured board view while this modal is open.
    pub(super) fn source(&self) -> ViewInput {
        self.source
    }

    fn capture(session: &Session, source: ViewInput, board: BoardTarget) -> Option<Self> {
        let project = session.project()?;
        let setup = project.board_view(board)?.setup()?;
        Some(Self {
            source,
            board,
            opening: session.history_root_revision(),
            revision: session.revision(),
            copper: setup
                .copper_stack()
                .filter_map(|row| {
                    let index = setup.layers().binary_search_by_key(&row.layer, |layer| layer.id).ok()?;
                    Some((row.layer, setup.layers()[index].name.clone()))
                })
                .collect(),
            profiles: project.impedance_profiles().to_vec(),
            selected: 0,
            pending: Queue::default(),
            notice: None,
            error: None,
        })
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
        let name = (1..=impedance::MAX_PROFILES)
            .map(|i| format!("Profile {i}"))
            .find(|name| !self.profiles.iter().any(|profile| profile.name.eq_ignore_ascii_case(name)))
            .ok_or("No unused default profile name")?;
        let profile = Profile::new_target(name, Target { mode: Mode::SingleEnded, nominal_milliohm: 50_000, tolerance_milliohm: 5_000 })
            .map_err(|error| error.to_string())?;
        self.profiles.push(profile);
        self.selected = self.profiles.len() - 1;
        Ok(())
    }

    fn fields(&mut self, ui: &mut egui::Ui) {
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
                self.error = self.add().err();
            }
            if ui.add_enabled(!self.profiles.is_empty(), egui::Button::new("Remove profile")).clicked() {
                self.profiles.remove(self.selected);
                self.selected = self.selected.min(self.profiles.len().saturating_sub(1));
            }
        });
        let Some(profile) = self.profiles.get_mut(self.selected) else { return };
        ui.horizontal(|ui| {
            let label = ui.label("Profile name");
            ui.text_edit_singleline(&mut profile.name).labelled_by(label.id);
        });
        let previous_mode = profile.target.mode;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut profile.target.mode, Mode::SingleEnded, "Single-ended");
            ui.selectable_value(&mut profile.target.mode, Mode::Differential, "Differential");
        });
        if previous_mode != profile.target.mode {
            for row in &mut profile.layers {
                if let Some(dims) = &mut row.dimensions {
                    dims.gap_nm = (profile.target.mode == Mode::Differential).then_some(150_000);
                }
            }
        }
        ui.horizontal(|ui| {
            number(ui, "Nominal (mΩ)", &mut profile.target.nominal_milliohm, 1..=u32::MAX);
            number(ui, "Tolerance (mΩ)", &mut profile.target.tolerance_milliohm, 0..=u32::MAX / 2);
        });
        let used: std::collections::BTreeSet<_> = profile.layers.iter().map(|row| row.signal).collect();
        let next = self.copper.iter().find(|(id, _)| !used.contains(id)).map(|(id, _)| *id);
        if let Some(signal) = next.filter(|_| profile.layers.len() < impedance::MAX_LAYERS)
            && ui.button("Add signal layer").clicked()
        {
            profile.layers.push(Layer { signal, reference_above: None, reference_below: None, dimensions: None });
        }
        egui::ScrollArea::vertical().max_height(310.0).show(ui, |ui| {
            let mut remove = None;
            for (i, row) in profile.layers.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        let mut signal = Some(row.signal);
                        layer_choice(ui, "Signal", &mut signal, &self.copper, false);
                        if let Some(signal) = signal {
                            row.signal = signal;
                        }
                        let position = self.copper.iter().position(|(id, _)| *id == row.signal).unwrap_or(0);
                        layer_choice(ui, "Above", &mut row.reference_above, &self.copper[..position], true);
                        layer_choice(ui, "Below", &mut row.reference_below, self.copper.get(position + 1..).unwrap_or_default(), true);
                        if ui.button("Remove layer").clicked() {
                            remove = Some(i);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let mut has_dimensions = row.dimensions.is_some();
                        if ui.checkbox(&mut has_dimensions, "Declare dimensions").changed() {
                            row.dimensions = has_dimensions
                                .then_some(Dimensions { width_nm: 150_000, gap_nm: (profile.target.mode == Mode::Differential).then_some(150_000) });
                        }
                        if let Some(dims) = &mut row.dimensions {
                            number(ui, "Width (nm)", &mut dims.width_nm, 1..=impedance::MAX_DIMENSION_NM);
                            if let Some(gap) = &mut dims.gap_nm {
                                number(ui, "Gap (nm)", gap, 1..=impedance::MAX_DIMENSION_NM);
                            }
                        }
                    });
                });
            }
            if let Some(i) = remove {
                profile.layers.remove(i);
            }
        });
    }
}

fn number(ui: &mut egui::Ui, label: &str, value: &mut u32, range: std::ops::RangeInclusive<u32>) {
    let label = ui.label(label);
    ui.add(egui::DragValue::new(value).range(range)).labelled_by(label.id);
}

fn layer_choice(ui: &mut egui::Ui, caption: &str, current: &mut Option<Uuid>, layers: &[(Uuid, String)], optional: bool) {
    ui.label(caption);
    let label = current.as_ref().map_or("None", |id| layers.iter().find(|(layer, _)| layer == id).map_or("Not on this side", |(_, name)| name));
    let label = label.to_owned();
    egui::ComboBox::from_id_salt(caption)
        .selected_text(&label)
        .show_ui(ui, |ui| {
            if optional {
                ui.selectable_value(current, None, "None");
            }
            for (id, name) in layers {
                ui.selectable_value(current, Some(*id), name).on_hover_text(name);
            }
        })
        .response
        .on_hover_text(label);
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
            return;
        }
        let current = draft.current(&self.session) && self.views.view(draft.source.view()).is_some_and(|v| v.accepts(draft.source, &self.session));
        let mut submit = None;
        let mut cancel = false;
        let closing = shell::dialog(ctx, "impedance_profiles", "Impedance Profiles", |ui| {
            ui.label("Board-owned target declarations. No calculation or electrical verification.");
            let previous_profiles = draft.profiles.clone();
            ui.add_enabled_ui(current && !draft.pending.busy(), |ui| draft.fields(ui));
            if draft.profiles != previous_profiles {
                draft.notice = None;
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
                let enabled = current && !draft.pending.busy();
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
            return;
        }
        if !current {
            draft.pending.cancel();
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
        if draft.pending.busy() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
        self.dialog = Dialog::ImpedanceProfiles(draft);
    }
}
