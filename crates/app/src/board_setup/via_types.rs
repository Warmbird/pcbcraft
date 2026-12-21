//! Independent, revision-bound Board Setup page. Only the reviewed request may be applied.
use super::{BoardSetup, BoardTarget, Ui, form, properties};
use pcbcraft_chrome::catalog::button;
use pcbcraft_engine::{
    SET_VIA_TYPES, Session,
    board::{
        fabrication_profile::FabricationProfile,
        setup::via_types::{Kind, ViaType},
    },
};
use serde_json::{Value, json};

#[derive(Debug)]
pub(super) struct Draft {
    types: Vec<ViaType>,
    import: String,
    process: String,
    enforce: bool,
    detach_in_use: bool,
    preview: Option<Value>,
    message: String,
    pub(super) dirty: bool,
}
impl Draft {
    pub(super) fn new(setup: &BoardSetup) -> Self {
        Self {
            types: setup.stackup().via_types.clone(),
            import: String::new(),
            process: String::new(),
            enforce: false,
            detach_in_use: false,
            preview: None,
            message: String::new(),
            dirty: false,
        }
    }
    pub(super) fn ready(&self, revision: u64) -> bool {
        self.preview.as_ref().is_some_and(|p| p["expected_revision"] == revision)
    }
    pub(super) fn apply_params(&self) -> Option<Value> {
        let mut params = self.preview.clone()?;
        params["dry_run"] = json!(false);
        Some(params)
    }
    fn request(&self, board: BoardTarget, revision: u64) -> Result<Value, String> {
        let mut params = json!({"board":board.board,"expected_revision":revision,"dry_run":true,"enforce":self.enforce});
        if self.detach_in_use {
            params["detach_in_use"] = json!(true);
        }
        if self.import.trim().is_empty() {
            params["via_types"] = json!(self.types)
        } else {
            params["import_profile"] = json!(FabricationProfile::decode(self.import.as_bytes())?)
        }
        if !self.process.trim().is_empty() {
            params["profile"] = json!(FabricationProfile::decode(self.process.as_bytes())?)
        }
        Ok(params)
    }
    pub(super) fn show(&mut self, ui: &mut Ui, session: &mut Session, board: BoardTarget, revision: u64) {
        let Some(setup) = session.project().and_then(|p| p.board_setup()) else { return };
        form::heading(ui, "Via types");
        ui.label("Use the saved stack. Apply replaces definitions only; placed vias and board rules stay unchanged.");
        let mut changed = false;
        let mut remove = None;
        ui.add_enabled_ui(self.import.trim().is_empty(), |ui| {
            for (index, t) in self.types.iter_mut().enumerate() {
                ui.push_id(t.id, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        changed |= form::text(ui, "Name", &mut t.name).changed();
                        if ui.add(button("Remove", false)).clicked() {
                            remove = Some(index);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        for (label, kind) in [("Through", Kind::Through), ("Blind", Kind::Blind), ("Buried", Kind::Buried)] {
                            changed |= ui.selectable_value(&mut t.kind, kind, label).changed();
                        }
                    });
                    for (label, id) in [("Start", &mut t.start), ("End", &mut t.end)] {
                        let name = |id| setup.layers().iter().find(|l| l.id == id).map_or("Missing copper", |l| l.name.as_str());
                        properties::select(ui, label, ui.scope_id().with(label), name(*id), |ui| {
                            for c in setup.copper_stack() {
                                changed |= ui.selectable_value(id, c.layer, name(c.layer)).changed();
                            }
                        });
                    }
                    ui.horizontal_wrapped(|ui| {
                        let diameter = ui.label("Diameter (nm)");
                        changed |= ui.add(egui::DragValue::new(&mut t.diameter_nm)).labelled_by(diameter.id).changed();
                        let drill = ui.label("Drill (nm)");
                        changed |= ui.add(egui::DragValue::new(&mut t.drill_nm)).labelled_by(drill.id).changed();
                    });
                    changed |= form::text(ui, "Manufacturing requirements", &mut t.requirements).changed();
                    ui.separator();
                });
            }
            if ui.add_enabled(self.types.len() < 64, button("Add via type", false)).clicked() {
                match ViaType::draft(setup) {
                    Ok(t) => {
                        self.types.push(t);
                        changed = true;
                    }
                    Err(e) => self.message = e.to_string(),
                }
            }
        });
        if let Some(index) = remove {
            self.types.remove(index);
            changed = true;
        }
        ui.label("Optional: paste a fabrication profile to replace the list above, or check it against an independent active process.");
        changed |= properties::named_text_area(ui, "Import JSON", &mut self.import, "board_setup:via_types:import", 2, 1_048_576).changed();
        changed |= properties::named_text_area(ui, "Process JSON", &mut self.process, "board_setup:via_types:process", 2, 1_048_576).changed();
        changed |= ui.checkbox(&mut self.enforce, "Enforce supplied processes for this edit").changed();
        changed |= ui.checkbox(&mut self.detach_in_use, "Detach in-use placed vias on removal (keep geometry)").changed();
        if changed || self.preview.is_some() && !self.ready(revision) {
            self.dirty = true;
            self.preview = None;
            self.message.clear();
        }
        if ui.add(button("Preview via types", false)).clicked() {
            self.preview = None;
            self.message = match self.request(board, revision).and_then(|params| {
                let reply = session.execute(SET_VIA_TYPES, &params).map_err(|e| e.to_string())?;
                if reply["allowed"] == true {
                    self.preview = Some(params);
                }
                serde_json::to_string_pretty(&reply).map_err(|e| e.to_string())
            }) {
                Ok(text) | Err(text) => text,
            };
        }
        if !self.message.is_empty() {
            ui.monospace(&self.message);
        }
    }
}
