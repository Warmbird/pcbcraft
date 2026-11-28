//! Explicit project lifecycle inspection and adoption; nothing is fetched or applied on a canvas frame.

use crate::{Dialog, PcbApp};
use pcbcraft_chrome::{controls, shell};
use pcbcraft_engine::{
    Session,
    library::sources::lifecycle::{self, Assertion, OnPlace, PlacedRevisionState, Policy},
};
use serde_json::{Value, json};

pub(super) fn placement_notice(findings: &[PlacedRevisionState]) -> String {
    let details = findings
        .iter()
        .map(|row| format!("{}: {} / {} r{} — {}", row.reference, row.revision.library, row.revision.id, row.revision.revision, row.state))
        .collect::<Vec<_>>()
        .join("; ");
    format!("Lifecycle warning · {details}")
}

#[derive(Debug)]
pub(super) struct View {
    revision: u64,
    policies: Vec<Policy>,
    assessments: usize,
    warnings: Vec<String>,
    library: String,
    assertion: String,
    assertion_revision: String,
    draft: Option<Draft>,
    error: Option<String>,
}

#[derive(Debug)]
struct Draft {
    assertion: Assertion,
    digest: String,
    policy: Option<Policy>,
}

impl View {
    fn read(session: &mut Session) -> Result<Self, String> {
        fn text(value: &Value) -> &str {
            value.as_str().unwrap_or_default()
        }
        let inspection = session.execute(lifecycle::INSPECT, &json!({})).map_err(|error| error.to_string())?;
        let report = session.execute(lifecycle::FINDINGS, &json!({})).map_err(|error| error.to_string())?;
        let warnings = report["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| {
                let key = &row["revision"];
                format!(
                    "{}: {} / {} {} r{} — {}",
                    text(&row["reference"]),
                    text(&key["library"]),
                    text(&key["kind"]),
                    text(&key["id"]),
                    key["revision"],
                    text(&row["state"])
                )
            })
            .collect();
        let policies = serde_json::from_value(inspection["policies"].clone()).map_err(|error| error.to_string())?;
        Ok(Self {
            revision: session.revision(),
            policies,
            assessments: inspection["assessments"].as_array().map_or(0, Vec::len),
            warnings,
            library: String::new(),
            assertion: String::new(),
            assertion_revision: "1".into(),
            draft: None,
            error: None,
        })
    }

    fn lookup(&mut self, session: &mut Session) -> Result<(), String> {
        self.draft = None;
        if self.revision != session.revision() {
            return Err("The project changed. Refresh before inspecting an assertion.".into());
        }
        let revision: u32 = self.assertion_revision.trim().parse().map_err(|_| "Enter an exact assertion revision number.".to_owned())?;
        let params = json!({"library":self.library.trim(), "assertion":self.assertion.trim(), "assertion_revision":revision});
        let report = session.execute(lifecycle::LOOKUP, &params).map_err(|error| error.to_string())?;
        let assertion: Assertion = serde_json::from_value(report["assertion"].clone()).map_err(|error| error.to_string())?;
        let digest = report["digest"].as_str().ok_or("Assertion lookup returned no digest.")?.to_owned();
        let standard = Policy::standard();
        let policy = self
            .policies
            .iter()
            .find(|p| p.scheme == assertion.scheme)
            .cloned()
            .or_else(|| (standard.scheme == assertion.scheme).then_some(standard));
        self.draft = Some(Draft { assertion, digest, policy });
        Ok(())
    }

    fn adopt_params(&self) -> Option<Value> {
        let draft = self.draft.as_ref()?;
        let address = &draft.assertion.address;
        let mut params = json!({"library":address.library, "assertion":address.id, "assertion_revision":address.revision,
            "digest":draft.digest, "expected_revision":self.revision});
        if let Some(policy) = &draft.policy {
            params["policy"] = json!(policy);
        }
        Some(params)
    }
}

impl PcbApp {
    pub(super) fn open_project_lifecycle(&mut self) {
        match View::read(&mut self.session) {
            Ok(view) => self.dialog = Dialog::ProjectLifecycle(Box::new(view)),
            Err(error) => self.message = Some(error),
        }
    }

    pub(super) fn project_lifecycle_dialog(&mut self, ctx: &egui::Context, mut view: View) {
        let stale = view.revision != self.session.revision();
        let can_adopt = !stale && self.session.available(lifecycle::ADOPT);
        let (mut close, mut refresh, mut lookup, mut adopt) = (false, false, false, false);
        let dismissed = shell::dialog_width(ctx, "project_lifecycle", "Project lifecycle", 480.0, |ui| {
            ui.label(format!("{} adopted assessment(s) · {} placement warning(s)", view.assessments, view.warnings.len()));
            if stale {
                ui.label("The project changed. Refresh this report before adopting.");
            }
            let row_height = ui.text_style_height(&egui::TextStyle::Body);
            egui::ScrollArea::vertical().max_height(150.0).id_salt("lifecycle_warnings").show_rows(
                ui,
                row_height,
                view.warnings.len(),
                |ui, rows| {
                    for row in &view.warnings[rows] {
                        ui.add(egui::Label::new(row.as_str()).truncate()).on_hover_text(row.as_str());
                    }
                },
            );
            ui.collapsing("Current policy mappings", |ui| {
                if view.policies.is_empty() {
                    ui.label("No project lifecycle policies.");
                }
                egui::ScrollArea::vertical().max_height(120.0).id_salt("lifecycle_policies").show(ui, |ui| {
                    for policy in &view.policies {
                        ui.collapsing(format!("{} / {} r{}", policy.scheme.library, policy.scheme.id, policy.scheme.revision), |ui| {
                            for state in &policy.states {
                                ui.label(format!("{} ({}) — {:?}; on place: {:?}", state.label, state.id, state.disposition, state.on_place));
                            }
                        });
                    }
                });
            });
            ui.separator();
            ui.label("Inspect an exact assertion from a loaded library before adopting it or changing its placement policy.");
            ui.horizontal(|ui| {
                let changed = ui.add(egui::TextEdit::singleline(&mut view.library).hint_text("Publishing library").desired_width(140.0)).changed()
                    | ui.add(egui::TextEdit::singleline(&mut view.assertion).hint_text("Assertion ID").desired_width(140.0)).changed()
                    | ui.add(egui::TextEdit::singleline(&mut view.assertion_revision).hint_text("Revision").desired_width(48.0)).changed();
                if changed {
                    view.draft = None;
                    view.error = None;
                }
                lookup = ui.add_enabled(!stale, egui::Button::new("Inspect")).clicked();
            });
            if let Some(draft) = &mut view.draft {
                let target = &draft.assertion.target;
                let target = format!("{} / {:?} {} r{} — {}", target.library, target.kind, target.id, target.revision, draft.assertion.state);
                ui.add(egui::Label::new(target.as_str()).truncate()).on_hover_text(target.as_str());
                ui.add(egui::Label::new(draft.assertion.reason.as_str()).truncate()).on_hover_text(draft.assertion.reason.as_str());
                if let Some(policy) = &mut draft.policy {
                    ui.label("Placement actions apply to all assessments of this exact scheme revision.");
                    egui::ScrollArea::vertical().max_height(120.0).id_salt("lifecycle_draft_policy").show(ui, |ui| {
                        for state in &mut policy.states {
                            let label = format!("Warn when placing: {} ({})", state.label, state.id);
                            let mut warn = state.on_place == OnPlace::Warn;
                            if ui.add_enabled(can_adopt, egui::Checkbox::new(&mut warn, label.as_str())).on_hover_text(label).changed() {
                                state.on_place = if warn { OnPlace::Warn } else { OnPlace::Allow };
                            }
                        }
                    });
                } else {
                    ui.label("No mapping for this scheme. Adoption records the assertion without a placement warning.");
                }
                adopt = ui.add_enabled(can_adopt, egui::Button::new("Adopt assertion and placement policy")).clicked();
            }
            if let Some(error) = &view.error {
                ui.label(shell::error(error));
            }
            ui.horizontal(|ui| {
                refresh = controls::button(ui, "Refresh").clicked();
                close = controls::button(ui, "Close").clicked();
            });
        });
        if dismissed || close {
            return;
        }
        if lookup {
            view.error = view.lookup(&mut self.session).err();
        }
        if adopt && let Some(params) = view.adopt_params() {
            self.run(lifecycle::ADOPT, &params);
            view.error = self.message.take();
            refresh = view.error.is_none();
        }
        if refresh {
            match View::read(&mut self.session) {
                Ok(updated) => view = updated,
                Err(error) => view.error = Some(error),
            }
        }
        self.dialog = Dialog::ProjectLifecycle(Box::new(view));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        parts_browser::Placement,
        tests::{click, click_canvas_at, harness},
    };
    use egui_kittest::kittest::{NodeT, Queryable};
    use pcbcraft_engine::{
        authoring::{
            Item, Kind,
            publishing::{new_library, prepare},
        },
        library::{
            parts::{PartDefinition, Reference},
            sources::{Key, Kind as NativeKind, LOAD, lifecycle::Provenance},
        },
        part_instances::Selection,
    };
    use std::sync::Arc;

    /// Reach the editor policy and warning list from File, adopt through the shared command,
    /// and place both a catalog symbol and generic part using the ordinary canvas tool.
    #[test]
    fn editor_lifecycle_policy_and_canvas_placement() {
        let mut h = harness();
        click(&mut h, "File");
        click(&mut h, "New Project");
        let manifest = new_library("lifecycle-demo", "Lifecycle demo", "MIT OR Apache-2.0").unwrap();
        let native = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
        let symbol = native.item().symbol().unwrap();
        let part = PartDefinition::read(
            &json!({"format":"pcbcraft-part/1","library":symbol.library,"id":"test-part","revision":1,
            "name":"Test part","license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Lifecycle demo","locator":"Synthetic fixture"},
            "symbol":{"library":symbol.library,"id":symbol.id,"revision":symbol.revision()},"packages":{}})
            .to_string(),
        )
        .unwrap();
        let assertion = Assertion {
            format: lifecycle::FORMAT.into(),
            address: Reference { library: symbol.library.clone(), id: "drawing-review".into(), revision: 1 },
            target: Key { library: symbol.library.clone(), kind: NativeKind::Symbol, id: symbol.id.clone(), revision: symbol.revision() },
            scheme: Policy::standard().scheme,
            state: "obsolete".into(),
            reason: "Superseded drawing".into(),
            provenance: Provenance { publisher: "Lifecycle demo".into() },
        };
        let mut docs = native.documents().clone();
        docs.insert("library.json".into(), manifest);
        docs.insert("parts/test-part.json".into(), part.encode().unwrap());
        docs.insert("lifecycle-assertions/drawing-review.r1.json".into(), assertion.encode().unwrap());
        let app = h.state_mut();
        app.session.execute(LOAD, &json!({"source":"lifecycle-demo","documents":docs})).unwrap();
        let definition = app.session.libraries().symbol(&symbol.library, &symbol.id, symbol.revision()).unwrap();
        let selection = Selection {
            resolved: Arc::new(app.session.libraries().resolve_part(&part.reference()).unwrap().clone()),
            package: None,
            manufacturer: None,
            requirements: Default::default(),
        };
        let focus_assertion = |h: &mut egui_kittest::Harness<'_, PcbApp>| {
            click(h, "File");
            click(h, "Project Lifecycle…");
            let Dialog::ProjectLifecycle(view) = &mut h.state_mut().dialog else { panic!("lifecycle action did not open") };
            view.library = "lifecycle-demo".into();
            view.assertion = "drawing-review".into();
            h.run();
            click(h, "Inspect");
            click(h, "Warn when placing: Obsolete (obsolete)");
            click(h, "Adopt assertion and placement policy");
        };
        focus_assertion(&mut h);
        h.get_by_label("1 adopted assessment(s) · 0 placement warning(s)");
        click(&mut h, "Close");

        for (index, part) in [None, Some(selection)].into_iter().enumerate() {
            let app = h.state_mut();
            app.parts.set_repeat(true);
            let mut placement = Placement::new(definition.clone());
            placement.part = part;
            app.begin_template(placement);
            h.run();
            let point = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(index as f32 * 80.0, 0.0);
            click_canvas_at(&mut h, point);
            let app = h.state();
            assert!(app.message.is_none());
            assert!(app.views.active.schematic.tool.is_some(), "an advisory must not stop repeated placement");
            assert_eq!(app.session.project().unwrap().components().count(), index + 1);
            let (revision, notice) = app.placement_notice.as_ref().unwrap();
            assert_eq!(*revision, app.session.revision());
            assert!(notice.contains("Lifecycle warning") && notice.contains("obsolete"));
            h.get_by_label(notice.as_str());
        }
        // Changing the policy back to Allow empties the historical warning list and keeps new
        // placements silent; the list itself was populated from the same two canvas edits.
        click(&mut h, "File");
        click(&mut h, "Project Lifecycle…");
        h.get_by_label("1 adopted assessment(s) · 2 placement warning(s)");
        click(&mut h, "Close");
        focus_assertion(&mut h);
        h.get_by_label("1 adopted assessment(s) · 0 placement warning(s)");
        click(&mut h, "Close");
        h.state_mut().begin_template(Placement::new(definition));
        h.run();
        let point = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(160.0, 0.0);
        click_canvas_at(&mut h, point);
        assert!(h.state().message.is_none());
        assert!(h.state().placement_notice.is_none());
        assert_eq!(h.state().session.project().unwrap().components().count(), 3);
    }
}
