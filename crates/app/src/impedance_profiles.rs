//! Designer editor for board-owned target declarations (not an impedance solver).
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    time::Duration,
};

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
    copper: CopperLayers,
    classes: Vec<(Uuid, String)>,
    profiles: Vec<Profile>,
    reviewed: BTreeSet<Uuid>,
    selected: usize,
    pending: Queue<ProfileJob>,
    notice: Option<String>,
    error: Option<String>,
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

    fn label(&self, current: Uuid) -> &str {
        self.positions.get(&current).map_or("Unknown layer", |&i| &self.ordered[i].1)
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
            classes: {
                let mut classes: Vec<_> = project.net_classes().definitions.iter().map(|class| (class.id, class.name.clone())).collect();
                classes.sort_by_cached_key(|(id, name)| (name.to_lowercase(), *id));
                classes
            },
            profiles: project.impedance_profiles().to_vec(),
            reviewed: BTreeSet::new(),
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
        let mut params = json!({
            "board": self.board.board, "expected_revision": self.revision, "profiles": self.profiles, "dry_run": preview
        });
        if let Some(rows) = params["profiles"].as_array_mut() {
            for row in rows.iter_mut().filter_map(serde_json::Value::as_object_mut) {
                row.remove("status"); // Engine-owned; never submit it as an authored field.
                if let Some(layers) = row.get_mut("layers").and_then(serde_json::Value::as_array_mut) {
                    for layer in layers.iter_mut().filter_map(serde_json::Value::as_object_mut) {
                        if let Some(calc) = layer.get_mut("calculation").and_then(serde_json::Value::as_object_mut) {
                            calc.remove("stack_fingerprint");
                        }
                    }
                }
            }
        }
        let reviewed: Vec<Uuid> = self.profiles.iter().filter(|profile| self.reviewed.contains(&profile.id)).map(|profile| profile.id).collect();
        if !reviewed.is_empty() {
            params["review_profiles"] = json!(reviewed);
        }
        let job = session.prepare_impedance_profiles(params)?;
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
                let removed = self.profiles.remove(self.selected);
                self.reviewed.remove(&removed.id);
                changed = true;
                self.selected = self.selected.min(self.profiles.len().saturating_sub(1));
            }
        });
        let (before, rest) = self.profiles.split_at_mut(self.selected);
        let Some((profile, after)) = rest.split_first_mut() else { return changed };
        if profile.is_stale() {
            ui.label("Stale: stack or profile inputs changed. Review this profile's declared dimensions.");
            let mut reviewed = self.reviewed.contains(&profile.id);
            if ui.checkbox(&mut reviewed, "Mark reviewed for current stack").changed() {
                changed = true;
                if reviewed {
                    self.reviewed.insert(profile.id);
                } else {
                    self.reviewed.remove(&profile.id);
                }
            }
        }
        if !self.classes.is_empty() {
            let owners: HashMap<_, _> =
                before.iter().chain(after.iter()).flat_map(|p| p.bound_classes().iter().map(move |&id| (id, p.name.as_str()))).collect();
            let bound_classes: HashSet<_> = profile.bound_classes().iter().copied().collect();
            ui.label("Bound net classes");
            ui.horizontal_wrapped(|ui| {
                for (id, name) in &self.classes {
                    let mut bound = bound_classes.contains(id);
                    let response = ui.checkbox(&mut bound, name).on_hover_ui(|ui| {
                        if let Some(owner) = owners.get(id) {
                            ui.label(format!("{name} (bound to {owner})"));
                        } else {
                            ui.label(name);
                        }
                    });
                    if response.changed() {
                        changed = true;
                        let classes = profile.classes.get_or_insert_with(Vec::new);
                        if bound {
                            classes.push(*id);
                        } else {
                            classes.retain(|existing| existing != id);
                        }
                        if classes.is_empty() {
                            profile.classes = None;
                        }
                    }
                }
            });
        }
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
                row.calculation = None; // The stored topology belongs to the previous mode.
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
            profile.layers.push(Layer { signal, dimensions: None, calculation: None });
        }
        egui::ScrollArea::vertical().max_height(310.0).show(ui, |ui| {
            let mut remove = None;
            for (i, row) in profile.layers.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        if layer_choice(ui, &mut row.signal, &self.copper) {
                            changed = true;
                            row.calculation = None;
                        }
                        if ui.button("Remove layer").clicked() {
                            remove = Some(i);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let mut has_dimensions = row.dimensions.is_some();
                        if ui.checkbox(&mut has_dimensions, "Declare dimensions").changed() {
                            changed = true;
                            row.calculation = None;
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
                    if let Some(calc) = &row.calculation {
                        ui.label(format!("Saved calculation: {} ({:?})", calc.method, calc.status));
                        if ui.button("Unbind calculation").clicked() {
                            row.calculation = None;
                            changed = true;
                        }
                    }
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

fn layer_choice(ui: &mut egui::Ui, current: &mut Uuid, layers: &CopperLayers) -> bool {
    ui.label("Signal");
    let before = *current;
    let label = layers.label(before);
    egui::ComboBox::from_id_salt("Signal")
        .selected_text(label)
        .show_ui(ui, |ui| {
            for (id, name) in &layers.ordered {
                ui.selectable_value(current, *id, name).on_hover_text(name);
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
            return;
        }
        let current = draft.current(&self.session) && self.views.view(draft.source.view()).is_some_and(|v| v.accepts(draft.source, &self.session));
        let mut submit = None;
        let mut cancel = false;
        let closing = shell::dialog(ctx, "impedance_profiles", "Impedance Profiles", |ui| {
            ui.label("Declared dimensions are routing defaults, not electrical verification.");
            if ui.add_enabled_ui(current && !draft.pending.busy(), |ui| draft.fields(ui)).inner {
                draft.notice = None;
                draft.error = None;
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
                cancel = pcbcraft_chrome::controls::named_button(ui, true, "Close", crate::dialog_target!("impedance_profiles", "close")).clicked();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_labels_follow_the_captured_stack() {
        // Reverse UUID order to ensure lookup positions come from the captured stack.
        let layers = CopperLayers::new((1..=64).rev().map(|i| (Uuid::from_u128(i), format!("Copper {i}"))).collect());
        for (id, name) in &layers.ordered {
            assert_eq!(layers.label(*id), name);
        }
        assert_eq!(layers.label(Uuid::nil()), "Unknown layer");
    }
}
