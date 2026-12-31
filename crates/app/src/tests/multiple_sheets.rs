//! Flat-sheet acceptance through actual Browser controls and explicitly addressed view input.
use super::*;
use crate::editor_view::DocumentTarget;
use pcbcraft_engine::{
    PLACE_RESISTOR,
    persistence::encode_documents,
    sheets::{CREATE_SHEET, DELETE_SHEET},
};

/// The confirmation limits footprint removal to parts that lose their last placed symbol.
/// Accepted footprints for those parts stay for review in Update PCB.
const DELETE_SHEET_NOTE: &str = "This removes the sheet’s symbols, wires and connections to parent pins. For parts that lose their last placed symbol, footprints are removed now or, if already accepted, when you apply Update PCB. Child sheets become top-level sheets. You can undo the deletion.";

/// Start with one original resistor and the common Browser visible.
fn sheet_harness(width: f32) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Multi sheet"}));
    app.run(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let mut h = Harness::builder().with_size(egui::vec2(width, 900.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Reveal known symbol placements and same-name net label / hierarchical port UUIDs across three
/// sheets through live dispatch, without changing the document or history. A hidden canvas waits
/// to pan until it paints, focus is reported immediately, deleted UUIDs return `not_found` while
/// same-name survivors remain reachable, and auxiliary-pane, modal and stale/malformed refusals
/// leave editor inspection, snapshot, revision and Undo/Redo intact.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn reveal_schematic_objects_across_three_sheets_preserves_history() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Reveal fixture"}));
    for name in ["Power", "Signals"] {
        let revision = app.session.revision();
        app.session.apply(CREATE_SHEET, &json!({"name":name,"expected_revision":revision})).unwrap();
    }
    let sheets: Vec<_> = app.session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    assert_eq!(sheets.len(), 3);
    let mut results = Vec::new();
    for (row, &sheet) in sheets.iter().enumerate() {
        for column in 0..4 {
            let x_nm = column * 12_700_000;
            let y_nm = row as i64 * 5_080_000;
            let revision = app.session.revision();
            app.session.apply(PLACE_RESISTOR, &json!({"sheet":sheet.id(),"x_nm":x_nm,"y_nm":y_nm,"expected_revision":revision})).unwrap();
            let project = app.session.project().unwrap().for_sheet(sheet).unwrap();
            let symbol = project.symbols().last().unwrap();
            let reference = project.reference(symbol);
            let placed = project.inspect_schematic();
            let symbol_uuid = placed["symbols"].as_array().unwrap().last().unwrap()["uuid"].as_str().unwrap().to_owned();
            let revision = app.session.revision();
            app.session
                .apply(
                    pcbcraft_engine::SET_SYMBOL_FIELDS,
                    &json!({"sheet":sheet.id(),"symbol":symbol_uuid,"reference":reference,"value":"10k","expected_revision":revision}),
                )
                .unwrap();
            let project = app.session.project().unwrap().for_sheet(sheet).unwrap();
            let inspected = project.inspect_schematic();
            let symbol = inspected["symbols"].as_array().unwrap().last().unwrap();
            assert_eq!(symbol["value"], "10k");
            results.push((sheet, symbol["uuid"].as_str().unwrap().to_owned(), x_nm, y_nm));
        }
    }
    assert_eq!(results.len(), 12);
    let (main_sheet, power, signals) = (sheets[0], sheets[1], sheets[2]);
    let (net_x, net_y) = (6_350_000, -7_620_000);
    let (port_x, port_y) = (-8_890_000, 15_240_000);
    let revision = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::net_labels::ADD,
            &json!({"sheet":power.id(),"name":"SharedBus","style":"local","x_nm":net_x,"y_nm":net_y,"expected_revision":revision}),
        )
        .unwrap();
    let revision = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::hierarchy::ADD_LABEL,
            &json!({"sheet":signals.id(),"name":"SharedBus","direction":"input","x_nm":port_x,"y_nm":port_y,"expected_revision":revision}),
        )
        .unwrap();
    app.session.apply("project.rename", &json!({"name":"Redo control"})).unwrap();
    app.session.apply("edit.undo", &json!({})).unwrap();
    let before = app.session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let revision = app.session.revision();
    let history = app.session.inspect();
    assert_eq!(history["can_undo"], true);
    assert_eq!(history["can_redo"], true);

    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    let ctx = h.ctx.clone();
    let live = |app: &mut PcbApp, method: &str, params: Value| {
        pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app, ctx: &ctx }, &json!({"method":method,"params":params}))
    };
    let inspected_project = live(h.state_mut(), "project.inspect", json!({})).unwrap();
    let inspected_sheets = inspected_project["project"]["sheets"].as_array().unwrap();
    let net_label = inspected_sheets[1]["schematic"]["net_labels"].as_array().unwrap().last().unwrap();
    let port = inspected_sheets[2]["schematic"]["hierarchical_labels"].as_array().unwrap().last().unwrap();
    assert_eq!(net_label["name"], "SharedBus");
    assert_eq!(port["name"], "SharedBus");
    let net_uuid = net_label["uuid"].as_str().unwrap().to_owned();
    let port_uuid = port["uuid"].as_str().unwrap().to_owned();
    assert_ne!(net_uuid, port_uuid);
    results.push((power, net_uuid.clone(), net_x, net_y));
    results.push((signals, port_uuid.clone(), port_x, port_y));
    assert_eq!(results.len(), 14);

    let set_home = |app: &mut PcbApp, shown| {
        live(app, "engine.execute", json!({"command":"app.set_home","params":{"shown":shown}})).unwrap();
    };
    set_home(h.state_mut(), false);
    h.run();
    let source = h.state().views.active.id().0;
    let reveal_in = |app: &mut PcbApp, view: u64, uuid: &str, expected_revision: u64| {
        live(
            app,
            "engine.execute",
            json!({"command":"view.reveal_schematic_object","params":{"view":view.to_string(),"uuid":uuid,"expected_revision":expected_revision.to_string()}}),
        )
    };
    let reveal = |app: &mut PcbApp, uuid: &str, expected_revision: u64| reveal_in(app, source, uuid, expected_revision);
    let view_entry =
        |inspection: &Value, view: crate::ViewId| inspection["views"].as_array().unwrap().iter().find(|entry| entry["id"] == view.0).unwrap().clone();
    let view_center = |inspection: &Value, view: crate::ViewId| view_entry(inspection, view)["center"].clone();
    for (index, (sheet, uuid, x_nm, y_nm)) in results.iter().enumerate() {
        if index == 1 {
            // Same sheet, different anchor: a Home frame must not consume the requested pan.
            set_home(h.state_mut(), true);
            h.run();
        }
        let previous = h.state().views.active.camera.center();
        let reply = reveal(h.state_mut(), uuid, revision).unwrap();
        let view = h.state().views.active.id();
        if index == 1 {
            assert_eq!(reply["home"], true);
            assert_eq!(view_center(&reply, view), json!(previous));
            h.run();
            let hidden = live(h.state_mut(), "editor.inspect", json!({})).unwrap();
            assert_eq!(view_center(&hidden, view), json!(previous));
            set_home(h.state_mut(), false);
        }
        h.run();
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(*sheet)));
        let inspection = live(h.state_mut(), "editor.inspect", json!({})).unwrap();
        let entry = view_entry(&inspection, view);
        assert_eq!(entry["sheet_id"], sheet.id().to_string());
        let center = &entry["center"];
        // Canvas offsets are floating-point pixels; allow a few nanometres of round-off.
        assert!(center["x_nm"].as_i64().unwrap().abs_diff(*x_nm) <= 8, "{center}");
        assert!(center["y_nm"].as_i64().unwrap().abs_diff(*y_nm) <= 8, "{center}");
    }
    let project_view = h.state().views.active.id();
    let split = live(
        h.state_mut(),
        "engine.execute",
        json!({"command":"app.set_workspace","params":{"view":project_view.0,"workspace":"symbol_editor","placement":"beside"}}),
    )
    .unwrap();
    assert_eq!(split["windows"][0]["main"], true);
    assert_eq!(split["windows"][0]["split"], true);
    let aux_view = split["windows"][0]["focused_view"].as_u64().unwrap();
    assert_ne!(aux_view, project_view.0);
    assert!(split["library_editors"]["active"].as_u64().is_some());

    // Auxiliary-pane refusal with otherwise valid reveal arguments leaves editor and document intact.
    let before_aux = live(h.state_mut(), "editor.inspect", json!({})).unwrap();
    let aux_error = reveal_in(h.state_mut(), aux_view, &net_uuid, revision).unwrap_err();
    assert_eq!(aux_error.code(), "unavailable", "{aux_error}");
    assert_eq!(aux_error.message(), "Use app.library_view for definition selection and navigation.");
    assert_eq!(*aux_error.details(), json!({}));
    assert_eq!(live(h.state_mut(), "editor.inspect", json!({})).unwrap(), before_aux);
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), history);

    let reply = reveal(h.state_mut(), &results.last().unwrap().1, revision).unwrap();
    assert_eq!(reply["windows"][0]["focused_view"], project_view.0);
    assert_eq!(reply["library_editors"].get("active"), Some(&Value::Null));

    let before_refusals = live(h.state_mut(), "editor.inspect", json!({})).unwrap();
    for (uuid, expected_revision, code, details) in [
        (results[0].1.as_str(), revision - 1, "stale_revision", json!({"current_revision":revision})),
        ("00000000-0000-0000-0000-000000000000", revision, "not_found", json!({})),
        ("not-an-id", revision, "invalid_params", json!({})),
        ("ABCDEF00-0000-0000-0000-000000000000", revision, "invalid_params", json!({})),
        ("abcdef00000000000000000000000000", revision, "invalid_params", json!({})),
    ] {
        let error = reveal(h.state_mut(), uuid, expected_revision).unwrap_err();
        assert_eq!(error.code(), code, "{error}");
        assert_eq!(*error.details(), details);
        assert_eq!(live(h.state_mut(), "editor.inspect", json!({})).unwrap(), before_refusals);
    }

    // Live modal refusal with otherwise valid reveal arguments leaves editor and document intact.
    h.state_mut().dialog = Dialog::About;
    h.run();
    let before_modal = live(h.state_mut(), "editor.inspect", json!({})).unwrap();
    assert_eq!(before_modal["dialog_open"], true);
    let modal_error = reveal(h.state_mut(), &net_uuid, revision).unwrap_err();
    assert_eq!(modal_error.code(), "unavailable", "{modal_error}");
    assert_eq!(
        modal_error.message(),
        "The About PCBCraft dialog is open in window 0; close it (`dialog:about:close`) or finish it before running `view.reveal_schematic_object`"
    );
    assert_eq!(
        *modal_error.details(),
        json!({"blocker":"dialog","dialog":{"dismiss":"dialog:about:close","kind":"about","title":"About PCBCraft","window":0}})
    );
    assert_eq!(live(h.state_mut(), "editor.inspect", json!({})).unwrap(), before_modal);
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), history);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_bytes);
    h.state_mut().dialog = Dialog::None;
    h.run();

    // Delete the net label and confirm its former UUID returns not_found while the same-name
    // hierarchical port survivor still opens its own non-origin sheet and anchor.
    live(
        h.state_mut(),
        "engine.execute",
        json!({"command":pcbcraft_engine::net_labels::DELETE,"params":{"sheet":power.id(),"id":net_uuid,"expected_revision":revision},"inspect":false}),
    )
    .unwrap();
    let after_delete = h.state().session.snapshot().unwrap();
    let after_delete_bytes = encode_documents(after_delete.clone()).unwrap();
    let after_delete_revision = h.state().session.revision();
    let after_delete_history = h.state().session.inspect();
    assert_eq!(after_delete_revision, revision + 1);
    reveal(h.state_mut(), &results[0].1, after_delete_revision).unwrap();
    h.run();
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(main_sheet)));

    let before_deleted = live(h.state_mut(), "editor.inspect", json!({})).unwrap();
    let deleted_error = reveal(h.state_mut(), &net_uuid, after_delete_revision).unwrap_err();
    assert_eq!(deleted_error.code(), "not_found", "{deleted_error}");
    assert_eq!(*deleted_error.details(), json!({}));
    assert_eq!(live(h.state_mut(), "editor.inspect", json!({})).unwrap(), before_deleted);
    assert!(std::sync::Arc::ptr_eq(&after_delete, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), after_delete_revision);
    assert_eq!(h.state().session.inspect(), after_delete_history);

    reveal(h.state_mut(), &port_uuid, after_delete_revision).unwrap();
    let port_view = h.state().views.active.id();
    h.run();
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(signals)));
    let survivor = live(h.state_mut(), "editor.inspect", json!({})).unwrap();
    let survivor_entry = view_entry(&survivor, port_view);
    assert_eq!(survivor_entry["sheet_id"], signals.id().to_string());
    assert!(survivor_entry["center"]["x_nm"].as_i64().unwrap().abs_diff(port_x) <= 8, "{survivor_entry}");
    assert!(survivor_entry["center"]["y_nm"].as_i64().unwrap().abs_diff(port_y) <= 8, "{survivor_entry}");
    assert!(std::sync::Arc::ptr_eq(&after_delete, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), after_delete_revision);
    assert_eq!(h.state().session.inspect(), after_delete_history);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after_delete_bytes);
}

/// The schema tests consume the same inputs. Valid addresses reach lookup, not just a
/// syntactic check, and a missing view reports the same exact ID even beyond 2^53.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn reveal_addresses_match_published_schema_cases() {
    let mut h = sheet_harness(1400.0);
    let ctx = h.ctx.clone();
    let source = h.state().views.active.id().0.to_string();
    let session = &mut h.state_mut().session;
    session.apply("project.rename", &json!({"name":"Redo control"})).unwrap();
    session.apply("edit.undo", &json!({})).unwrap();
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let bytes = encode_documents(snapshot.clone()).unwrap();
    let history = session.inspect();
    assert_eq!(history["can_undo"], true);
    assert_eq!(history["can_redo"], true);

    let live = |app: &mut PcbApp, method: &str, params: Value| {
        pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app, ctx: &ctx }, &json!({"method":method,"params":params}))
    };
    let editor = live(h.state_mut(), "editor.inspect", json!({})).unwrap();
    let revision_text = revision.to_string();
    let cases: Vec<(Value, bool)> = serde_json::from_str(include_str!("fixtures/reveal-addresses.json")).unwrap();
    for field in ["view", "expected_revision"] {
        for (value, valid) in &cases {
            let mut params = json!({"view":source,"expected_revision":revision_text,"uuid":"00000000-0000-0000-0000-000000000000"});
            params[field] = value.clone();
            let error = live(h.state_mut(), "engine.execute", json!({"command":"view.reveal_schematic_object","params":params})).unwrap_err();
            if !*valid {
                assert_eq!(error.code(), "invalid_params", "{field} {value}: {error}");
                assert!(error.message().contains(field), "{field} {value}: {error}");
            } else {
                let exact = value.as_str().unwrap();
                let code = match field {
                    "view" if exact != source => {
                        assert!(error.message().starts_with(&format!("There is no open view {exact}.")), "{error}");
                        "unavailable"
                    }
                    "expected_revision" if exact != revision_text => {
                        assert_eq!(*error.details(), json!({"current_revision":revision}));
                        "stale_revision"
                    }
                    _ => "not_found",
                };
                assert_eq!(error.code(), code, "{field} {value}: {error}");
            }
            assert_eq!(live(h.state_mut(), "editor.inspect", json!({})).unwrap(), editor);
            let session = &h.state().session;
            assert_eq!(session.revision(), revision);
            assert_eq!(session.inspect(), history);
            assert!(std::sync::Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        }
    }
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// Open a real Browser row's contextual actions with separate press/release input frames.
fn menu(h: &mut Harness<'_, PcbApp>, label: &str) {
    let pos = h.get_by_role_and_label(egui::Role::Button, label).rect().center();
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
}

/// Replace the form's initial name and submit through its actual OK button.
fn name(h: &mut Harness<'_, PcbApp>, text: &str) {
    clear_name(h);
    h.get_by_label("Name").type_text(text);
    h.run();
    click(h, "OK");
}

/// Creating, naming, switching, deleting and undoing are complete GUI workflows at both sizes.
#[test]
fn browser_sheet_lifecycle_and_local_canvas_selection() {
    for width in [1400.0, 700.0] {
        let mut h = sheet_harness(width);
        let main = h.state().session.project().unwrap().sheet_target();
        menu(&mut h, "Sheets");
        click(&mut h, "New Sheet…");
        name(&mut h, "Power");
        assert!(matches!(h.state().dialog, Dialog::None));
        let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(power)));
        assert!(h.output().shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.job.text=="2 / 2")));
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
        h.run();
        click(&mut h, "Schematic canvas");
        let selected = h.state().views.active.schematic.selection.single_symbol().unwrap().to_owned();
        assert_eq!(h.state().selected_reference().as_deref(), Some("R2"));
        click(&mut h, "Main");
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(main)));
        assert!(h.output().shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.job.text=="1 / 2")));
        click(&mut h, "Schematic canvas");
        assert_eq!(h.state().selected_reference().as_deref(), Some("R1"));
        click(&mut h, "Power");
        assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(selected.as_str()));
        menu(&mut h, "Power");
        click(&mut h, "Rename Sheet…");
        name(&mut h, "Supply");
        h.get_by_label("Supply");
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(power)));
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        menu(&mut h, "Supply");
        click(&mut h, "Delete Sheet…");
        click(&mut h, "Cancel");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        menu(&mut h, "Supply");
        click(&mut h, "Delete Sheet…");
        h.get_by_label(DELETE_SHEET_NOTE);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Delete Sheet").click();
        h.run();
        assert_eq!(h.state().session.project().unwrap().sheets().len(), 1);
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(main)));
        click(&mut h, "Undo");
        h.get_by_label("Supply");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A newly opened sheet fits its actual paper, while returning to its tab keeps the user's camera.
#[test]
fn browser_fits_an_off_origin_sheet_only_on_first_open() {
    use pcbcraft_engine::{schematic::Point, sheets::page::SET_PAGE};

    let mut h = sheet_harness(1800.);
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"East signal breakout","expected_revision":revision}));
    let sheet = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut().run(
        SET_PAGE,
        &json!({"sheet":sheet.id(),"paper":"a4","orientation":"landscape",
        "at":{"x_nm":127_000_000,"y_nm":101_600_000},"expected_revision":revision}),
    );
    let at = Point { x_nm: 228_600_000, y_nm: 177_800_000 };
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_RESISTOR, &json!({"sheet":sheet.id(),"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision}));
    h.run();

    let revision = h.state().session.revision();
    click(&mut h, "East signal breakout");
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(sheet)));
    let assert_fitted = |h: &Harness<'_, PcbApp>| {
        let drawing = h.state().session.project().unwrap().for_sheet(sheet).unwrap();
        let camera = &h.state().views.active.camera;
        let canvas = camera.painted_rect().unwrap();
        let [min, max] = drawing.page().unwrap().corners().map(|point| camera.screen(point, canvas));
        assert!(canvas.shrink(6.).contains_rect(egui::Rect::from_min_max(min, max)), "{min:?}–{max:?} outside {canvas:?}");
        assert!(canvas.contains(camera.screen(at, canvas)));
    };
    assert_fitted(&h);
    assert_eq!(h.state().session.revision(), revision);

    h.state_mut().views.active.camera.set_zoom(2.);
    h.state_mut().views.active.camera.center_on(at);
    let adjusted = h.state().views.active.camera.saved_state();
    click(&mut h, "Main");
    click(&mut h, "East signal breakout");
    assert_eq!(h.state().views.active.camera.saved_state(), adjusted);

    // Opening a new tab from PCB Layout must fit even if its parked schematic
    // already points at this sheet and carries the old zoom.
    let app = h.state_mut();
    let source = app.views.active.id();
    app.views.switch_workspace(source, Workspace::Board, &app.session);
    h.run();
    assert_eq!(h.state().views.active.workspace, Workspace::Board);
    let app = h.state_mut();
    let opened = app.views.open_document(source, DocumentTarget::Sheet(sheet), &app.session).unwrap();
    h.run();
    assert_ne!(opened, source);
    assert_eq!(h.state().views.active.id(), opened);
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(sheet)));
    assert_fitted(&h);

    let app = h.state_mut();
    app.views.switch_workspace(source, Workspace::Schematic, &app.session);
    assert_eq!(app.views.view(source).unwrap().camera.saved_state(), adjusted);
}

/// Two panes read separate topology/geometry and GUI commands take the focused pane's address.
/// Editing another sheet never retargets, pans or selects the first pane.
#[test]
fn different_sheets_in_split_panes_keep_edits_and_net_inspection_local() {
    let mut h = sheet_harness(1400.0);
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let main = h.state().session.project().unwrap().sheet_target();
    let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let ctx = h.ctx.clone();
    h.state_mut().split_editors(&ctx, true);
    h.run();
    let first = h.state().views.active.id();
    click(&mut h, "Schematic canvas 2");
    click(&mut h, "Power");
    let second = h.state().views.active.id();
    assert_ne!(first, second);
    let before = h.state().views.view(first).unwrap().camera.saved_state();
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    click(&mut h, &format!("Schematic canvas {}", second.0 + 1));
    assert_eq!(h.state().selected_reference().as_deref(), Some("R2"));
    assert_eq!(h.state().views.view(first).unwrap().target(), Some(DocumentTarget::Sheet(main)));
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(power)));
    assert_eq!(h.state().views.view(first).unwrap().camera.saved_state(), before);
    assert!(h.state().views.view(first).unwrap().schematic.selection.is_empty());
    toggle_net_inspector(&mut h);
    h.get_by_label("R2.1");
    h.get_by_label("R2.2");
    assert!(h.query_by_label("R1.1").is_none());
    click(&mut h, &format!("Schematic canvas {}", first.0 + 1));
    h.get_by_label("R1.1");
    h.get_by_label("R1.2");
    assert!(h.query_by_label("R2.1").is_none());
}

/// A stale lifecycle form cannot edit a new revision, and a view whose sheet disappeared
/// cannot edit a surviving sheet. Undo revives the original address and camera.
#[test]
fn stale_sheet_forms_and_deleted_sheet_views_never_fall_back_to_editing_main() {
    let mut h = sheet_harness(1400.0);
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    click(&mut h, "Power");
    let id = h.state().views.active.id();
    let camera = h.state().views.active.camera.saved_state();
    menu(&mut h, "Power");
    click(&mut h, "Rename Sheet…");
    h.state_mut().session.apply("project.rename", &json!({"name":"Changed"})).unwrap();
    h.run();
    let before = h.state().session.snapshot().unwrap();
    name(&mut h, "Supply");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let old = h.state().views.active.input(&h.state().session).unwrap();
    let revision = h.state().session.revision();
    h.state_mut().session.apply(DELETE_SHEET, &json!({"sheet":power.id(),"expected_revision":revision})).unwrap();
    h.run();
    assert!(h.state().views.view(id).unwrap().unavailable());
    assert!(!h.state().views.view(id).unwrap().accepts(old, &h.state().session));
    assert!(h.state().views.view(id).unwrap().snapshot(&h.state().session).is_none());
    h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    h.run();
    assert_eq!(h.state().views.view(id).unwrap().target(), Some(DocumentTarget::Sheet(power)));
    assert_eq!(h.state().views.view(id).unwrap().camera.saved_state(), camera);
}

/// Grid spacing and snapping chosen through `view.set_grid` while a view's sheet is deleted are
/// still that view's choices when undo brings the sheet back.
#[test]
fn grid_choices_made_while_a_sheet_is_unavailable_survive_its_return() {
    let mut h = sheet_harness(1400.0);
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    click(&mut h, "Power");
    let id = h.state().views.active.id();
    let revision = h.state().session.revision();
    h.state_mut().session.apply(DELETE_SHEET, &json!({"sheet":power.id(),"expected_revision":revision})).unwrap();
    h.run();
    assert!(h.state().views.view(id).unwrap().unavailable());
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "view.set_grid", &json!({"view": id.0, "spacing_nm": 635_000, "snap": false})).unwrap();
    let grid = |h: &Harness<'_, PcbApp>| {
        let camera = &h.state().views.view(id).unwrap().camera;
        (camera.snap_nm(), camera.snap_enabled())
    };
    assert_eq!(grid(&h), (635_000, false));
    h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    h.run();
    assert_eq!(h.state().views.view(id).unwrap().target(), Some(DocumentTarget::Sheet(power)));
    assert_eq!(grid(&h), (635_000, false), "the sheet came back with the grid chosen while it was gone");
}

/// Deleting the sheet of a view ends its navigation mode, and no mode can start there until undo
/// brings the sheet back, so Escape can stop every mode that was started.
#[test]
fn nav_mode_ends_and_is_refused_while_a_sheet_is_unavailable() {
    let mut h = sheet_harness(1400.0);
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    click(&mut h, "Power");
    let id = h.state().views.active.id();
    let ctx = h.ctx.clone();
    let on = json!({"view": id.0, "on": true});
    h.state_mut().run_window_command(&ctx, "view.pan_mode", &on).unwrap();
    assert_eq!(h.state().active_nav_mode(), Some(crate::nav_mode::NavMode::Pan));
    let revision = h.state().session.revision();
    h.state_mut().session.apply(DELETE_SHEET, &json!({"sheet":power.id(),"expected_revision":revision})).unwrap();
    h.run();
    assert!(h.state().views.active.unavailable());
    assert_eq!(h.state().active_nav_mode(), None);
    for command in ["view.pan_mode", "view.orbit_mode", "view.zoom_mode"] {
        assert!(h.state_mut().run_window_command(&ctx, command, &on).is_err(), "{command} should be refused");
        assert_eq!(h.state().active_nav_mode(), None);
    }
    h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    h.run();
    h.state_mut().run_window_command(&ctx, "view.orbit_mode", &on).unwrap();
    assert_eq!(h.state().active_nav_mode(), Some(crate::nav_mode::NavMode::Orbit));
    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!(h.state().active_nav_mode(), None);
}

/// A workspace opened in place of a deleted sheet has a working canvas, so navigation modes start
/// there by command and by key, and Escape stops them.
#[test]
fn nav_mode_works_in_a_workspace_that_replaced_an_unavailable_sheet() {
    use crate::nav_mode::NavMode;
    use pcbcraft_chrome::workspace::Placement;

    let mut h = sheet_harness(1400.0);
    h.state_mut().keymap_mut().bind(keymap::VIEW_PAN_MODE, "F6", false).unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    click(&mut h, "Power");
    let id = h.state().views.active.id();
    let ctx = h.ctx.clone();
    let on = json!({"view": id.0, "on": true});
    let revision = h.state().session.revision();
    h.state_mut().session.apply(DELETE_SHEET, &json!({"sheet":power.id(),"expected_revision":revision})).unwrap();
    h.run();
    assert!(h.state().views.active.shows_unavailable_document());

    for workspace in ["symbol_editor", "footprint_editor", "manufacturing", "render"] {
        h.state_mut().enter_workspace(&ctx, workspace, Placement::Here).unwrap();
        h.run_steps(4);
        assert_eq!(h.state().views.active.id(), id);
        assert!(h.state().views.active.unavailable(), "{workspace}: the missing sheet stays recorded");
        assert!(!h.state().views.active.shows_unavailable_document());
        for (command, mode) in [("view.pan_mode", NavMode::Pan), ("view.orbit_mode", NavMode::Orbit), ("view.zoom_mode", NavMode::Zoom)] {
            h.state_mut().run_window_command(&ctx, command, &on).unwrap();
            assert_eq!(h.state().active_nav_mode(), Some(mode), "{workspace}: {command}");
            h.key_press(egui::Key::Escape);
            h.run_steps(2);
            assert_eq!(h.state().active_nav_mode(), None, "{workspace}: Escape should stop {command}");
        }
        // The other two have no canvas to point at without a package or a board.
        if workspace.ends_with("_editor") {
            let canvas = h.get_by_label("Library canvas").rect().center();
            h.hover_at(canvas);
            h.run_steps(2);
            h.key_press(egui::Key::F6);
            h.run_steps(2);
            assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan), "{workspace}: the shortcut should start Pan Mode");
            h.key_press(egui::Key::Escape);
            h.run_steps(2);
            assert_eq!(h.state().active_nav_mode(), None, "{workspace}: Escape should stop Pan Mode");
        }
    }

    // Back on a sheet, the pane is an ordinary schematic canvas again.
    h.state_mut().enter_workspace(&ctx, "schematic", Placement::Here).unwrap();
    h.run();
    assert!(!h.state().views.active.unavailable());
}

/// Deleting the active sheet externally cannot disable project-wide Save/Save As. A real
/// folder save still preserves the unavailable view, and its pending job blocks a second save.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn unavailable_sheet_view_can_save_the_project_and_respects_pending_file_jobs() {
    let mut h = sheet_harness(1400.0);
    h.state_mut().files.use_stand_in();
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    click(&mut h, "Power");
    let revision = h.state().session.revision();
    h.state_mut().session.apply(DELETE_SHEET, &json!({"sheet":power.id(),"expected_revision":revision})).unwrap();
    h.run();
    assert!(h.state().views.active.unavailable());
    assert!(h.state().views.active.snapshot(&h.state().session).is_none());
    assert!(h.state().can_save_project());
    assert!(!h.get_by_label("Save Project").accesskit_node().is_disabled());
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "File");
    assert!(!h.get_by_label("Save").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Save As…").accesskit_node().is_disabled());
    click(&mut h, "Save As…");
    assert!(matches!(h.state().dialog, Dialog::SaveEncoding));
    click(&mut h, "Cancel");
    click(&mut h, "File");
    h.get_by_label("Save").click();
    // The stand-in holds the real file job open until the simulated destination is chosen.
    h.run_steps(3);
    assert!(h.state().files.stand_in_waiting());
    assert!(!h.state().can_save_project());
    assert!(h.get_by_label("Save Project").accesskit_node().is_disabled());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saved-project");
    h.state_mut().files.finish_stand_in(path.clone());
    h.run();
    assert!(h.state().can_save_project());
    assert!(h.state().views.active.unavailable());
    assert!(!h.state().files.dirty(&h.state().session));
    assert_eq!(encode_documents(pcbcraft_storage::open(&path).unwrap()).unwrap(), before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Live navigation validates the explicit sheet before selecting, independently of focused pane.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_sheet_navigation_and_selection_validate_the_document_address() {
    let mut h = sheet_harness(1400.0);
    let ctx = h.ctx.clone();
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let before = h.state().session.snapshot().unwrap();
    let source = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "view.open_sheet", &json!({"view":source.0,"sheet":power.id()})).unwrap();
    h.run();
    let target = h.state().views.active.id();
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(power)));
    assert!(h.state_mut().run_window_command(&ctx, "view.select", &json!({"view":target.0,"items":{"symbols":["symbol-2"],"wires":[]}})).is_err());
    assert!(
        h.state_mut().run_window_command(&ctx, "view.open_sheet", &json!({"view":target.0,"sheet":"00000000-0000-0000-0000-000000000000"})).is_err()
    );
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Saved view targets survive an offline project reopen, including the sheet associated with
/// a PCB view's parked schematic camera. Restoring presentation never changes project bytes.
#[test]
fn reopened_arrangement_keeps_sheet_targets_and_board_return_navigation() {
    let mut h = sheet_harness(1400.0);
    let revision = h.state().session.revision();
    h.state_mut().run("pcb.create_board", &json!({"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    click(&mut h, "Power");
    h.state_mut().views.active.camera.center_on(pcbcraft_engine::schematic::Point { x_nm: 10_000_000, y_nm: 20_000_000 });
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let state = h.state().views.saved_state(&h.state().session).unwrap();
    let documents = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let mut app = PcbApp::default();
    app.session.open_snapshot(pcbcraft_engine::persistence::decode_documents(&documents).unwrap());
    app.views.restore_state(&state, &app.session).unwrap();
    assert_eq!(app.views.active.workspace, crate::editor_view::Workspace::Board);
    let source = app.views.active.id();
    app.apply_workspace(source, crate::editor_view::Workspace::Schematic, pcbcraft_chrome::workspace::Placement::Here);
    assert_eq!(app.views.active.target(), Some(DocumentTarget::Sheet(power)));
    assert_eq!(encode_documents(app.session.snapshot().unwrap()).unwrap(), documents);
}

/// A sheet's Paper submenu shows its current size and orientation, applies a choice as one undo
/// step through `sheet.set_page`, and keeps everything on the sheet in place.
#[test]
fn browser_paper_menu_sets_the_sheet_paper() {
    use pcbcraft_engine::sheets::page::{Orientation, Paper};
    let mut h = sheet_harness(1400.0);
    let before = h.state().session.snapshot().unwrap();
    let page = |h: &Harness<'_, PcbApp>| {
        let page = h.state().session.project().unwrap().page().unwrap();
        (page.paper(), page.orientation())
    };
    assert_eq!(page(&h), (Paper::A4, Orientation::Landscape));
    menu(&mut h, "Main");
    click(&mut h, "Paper");
    assert_eq!(h.get_by_role_and_label(egui::Role::RadioButton, "A4").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, "A3");
    assert_eq!(page(&h), (Paper::A3, Orientation::Landscape));
    menu(&mut h, "Main");
    click(&mut h, "Paper");
    click(&mut h, "Portrait");
    assert_eq!(page(&h), (Paper::A3, Orientation::Portrait));
    let after = h.state().session.project().unwrap();
    assert_eq!(after.page().unwrap().at(), before.page().unwrap().at(), "the paper's corner stays put");
    assert_eq!(after.symbols(), before.symbols());
    h.state_mut().run("edit.undo", &Value::Null);
    h.state_mut().run("edit.undo", &Value::Null);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Reducing paper around existing drawing leaves that drawing editable outside the paper: the
/// canvas keeps the theme's background and heading, the grid continues there unless the person
/// turns it off, and Fit includes it.
#[test]
fn off_paper_drawing_keeps_the_theme_background_and_grid() {
    for dark in [true, false] {
        let mut h = sheet_harness(1400.);
        h.state_mut().preferences.theme = if dark { crate::preferences::ThemeChoice::Dark } else { crate::preferences::ThemeChoice::Light };
        let apply = |h: &mut Harness<'_, PcbApp>, command: &str, mut params: Value| {
            params["expected_revision"] = json!(h.state().session.revision());
            h.state_mut().session.apply(command, &params).unwrap();
        };
        apply(&mut h, PLACE_RESISTOR, json!({"x_nm":250_000_000,"y_nm":0}));
        let sheet = h.state().session.project().unwrap().sheet_target().id();
        apply(&mut h, "sheet.set_page", json!({"sheet":sheet,"paper":"a3","orientation":"landscape","at":{"x_nm":-100_000_000,"y_nm":-100_000_000}}));
        h.run();
        click(&mut h, "Fit schematic");
        // The painted surround, and whether any grid dot lies outside the paper.
        let painted = |h: &Harness<'_, PcbApp>| {
            let t = pcbcraft_chrome::Tokens::get();
            let canvas = h.get_by_label("Schematic canvas").rect();
            let [min, max] = h.state().session.project().unwrap().page().unwrap().corners();
            let camera = &h.state().views.active.camera;
            let paper = egui::Rect::from_two_pos(camera.screen(min, canvas), camera.screen(max, canvas));
            let shapes = &h.output().shapes;
            let surround = shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.rect == canvas && r.fill == t.canvas));
            let outside = shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Circle(c) if c.radius == pcbcraft_chrome::theme::SCHEMATIC_GRID_DOT_RADIUS && canvas.contains(c.center) && !paper.expand(1.0).contains(c.center)));
            (surround, outside)
        };
        let assert_heading = |h: &Harness<'_, PcbApp>| {
            let t = pcbcraft_chrome::Tokens::get();
            let title = h.state().views.active.sheet_path(&h.state().session).unwrap();
            for (label, ink) in [(title.as_str(), t.text), ("1 / 1", t.text_dim)] {
                assert!(
                    h.output()
                        .shapes
                        .iter()
                        .any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label && text.fallback_color == ink)),
                    "heading {label} keeps the theme's ink"
                );
            }
        };
        assert_eq!(painted(&h), (true, true));
        assert_heading(&h);
        let symbols = h.state().session.project().unwrap().symbols().to_vec();
        apply(&mut h, "sheet.set_page", json!({"sheet":sheet,"paper":"a4","orientation":"landscape"}));
        h.run();
        assert_eq!(painted(&h), (true, true), "drawing outside the paper doesn't change the background");
        assert_heading(&h);
        assert_eq!(h.state().session.project().unwrap().symbols(), symbols);
        let revision = h.state().session.revision();
        click(&mut h, "Fit schematic");
        assert_eq!(painted(&h), (true, true), "the grid continues around off-paper drawing");
        h.state_mut().preferences.schematic_grid_outside_paper = false;
        h.run();
        assert_eq!(painted(&h), (true, false), "the grid stays on the paper when the preference is off");
        let project = h.state().session.project().unwrap();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let camera = &h.state().views.active.camera;
        for [low, high] in [project.page().unwrap().corners(), project.drawing_bounds().unwrap()] {
            assert!(canvas.contains_rect(egui::Rect::from_two_pos(camera.screen(low, canvas), camera.screen(high, canvas))));
        }
        assert_eq!(h.state().session.revision(), revision, "the grid preference is not a project edit");
    }
}

/// A catalog drag paints background-filled artwork in the shared symbol-body colour before
/// drop, both inside and outside paper, without editing the project (#732).
#[test]
fn catalog_drag_background_uses_the_symbol_body_before_drop() {
    use pcbcraft_engine::{
        authoring::{Item, Kind, Primitive},
        library_graphics::{Fill, Geometry, Graphic},
        schematic::{GRID_NM, Point},
    };
    let mut item = Item::new(Kind::Symbol).unwrap();
    item.objects.insert(
        2,
        Primitive::Graphic {
            graphic: Graphic {
                geometry: Geometry::Rectangle {
                    min: Point { x_nm: -2 * GRID_NM, y_nm: -2 * GRID_NM },
                    max: Point { x_nm: 2 * GRID_NM, y_nm: 2 * GRID_NM },
                },
                stroke_nm: 150_000,
                fill: Fill::Background,
            },
        },
    );
    let definition = item.symbol().unwrap();
    for dark in [true, false] {
        let mut h = sheet_harness(1400.);
        h.state_mut().preferences.theme = if dark { crate::preferences::ThemeChoice::Dark } else { crate::preferences::ThemeChoice::Light };
        h.run();
        click(&mut h, "Fit schematic");
        let before = h.state().session.snapshot().unwrap();
        h.state_mut().preferences.schematic_paper_background = crate::preferences::PaperBackground::Shaded;
        h.run();
        let source = h.state().views.active.input(&h.state().session).unwrap();
        egui::DragAndDrop::set_payload(&h.ctx, crate::PartDrag { placement: crate::parts_browser::Placement::new(definition.clone()), source });
        let t = pcbcraft_chrome::Tokens::get();
        let [_, max] = before.page().unwrap().corners();
        for point in [Point { x_nm: 40 * GRID_NM, y_nm: 10 * GRID_NM }, Point { x_nm: max.x_nm + 8 * GRID_NM, y_nm: 10 * GRID_NM }] {
            let canvas = h.get_by_label("Schematic canvas").rect();
            let screen = h.state().views.active.camera.screen(point, canvas);
            assert!(canvas.contains(screen));
            h.hover_at(screen);
            h.run();
            assert!(
                h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Path(path)
                    if path.closed && path.fill == t.symbol_body && egui::Rect::from_points(&path.points).contains(screen))),
                "catalog preview fill should be the symbol body before drop: dark={dark}, point={point:?}"
            );
            assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        }
    }
}

/// Paper appearance is live personal state: the colour controls follow the selected mode,
/// while Cancel restores the initial appearance without editing the schematic.
#[test]
fn paper_preferences_are_optional_and_cancelable() {
    use crate::preferences::PaperBackground;
    for dark in [true, false] {
        let mut h = sheet_harness(1400.);
        h.state_mut().preferences.theme = if dark { crate::preferences::ThemeChoice::Dark } else { crate::preferences::ThemeChoice::Light };
        h.run();
        let before = h.state().session.snapshot().unwrap();
        assert_eq!(h.state().preferences.schematic_paper_background, PaperBackground::Uniform);
        click(&mut h, "Preferences");
        assert!(h.get_by_role_and_label(egui::Role::ColorWell, "Sheet color").accesskit_node().is_disabled());
        assert!(!h.get_by_role_and_label(egui::Role::ColorWell, "Canvas color").accesskit_node().is_disabled());
        let hint = "The page and the area around it both use the canvas color.";
        assert!(h.query_by_label(hint).is_some(), "Uniform says what surrounds the page");
        click(&mut h, "Shaded");
        assert_eq!(h.state().preferences.schematic_paper_background, PaperBackground::Shaded);
        assert!(h.query_by_label(hint).is_none());
        click(&mut h, "Custom");
        assert!(!h.get_by_role_and_label(egui::Role::ColorWell, "Sheet color").accesskit_node().is_disabled());
        // The toolkit window's page is shorter than the old modal's: bring the row into view.
        h.get_by_role_and_label(egui::Role::ColorWell, "Canvas color").scroll_to_me();
        h.run();
        h.get_by_role_and_label(egui::Role::ColorWell, "Canvas color").click();
        h.run();
        assert!(egui::Popup::is_any_open(&h.ctx), "the canvas colour picker opens");
        h.key_press(Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::Preferences(_)), "Escape closes the colour picker before Preferences");
        click(&mut h, "Cancel");
        assert_eq!(h.state().preferences.schematic_paper_background, PaperBackground::Uniform);
        assert!(h.state().preferences.schematic_canvas_color_dark.is_none() && h.state().preferences.schematic_canvas_color_light.is_none());
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }
}

/// A sheet's Frame submenu shows its current template, switches between a plain border and the
/// Default frame through `sheet.set_template`, one undo step each, without moving the paper.
#[test]
fn browser_frame_menu_sets_the_sheet_template() {
    let mut h = sheet_harness(1400.0);
    let before = h.state().session.snapshot().unwrap();
    let title = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().page().unwrap().template().map(|t| t.title().to_owned());
    assert_eq!(title(&h).as_deref(), Some("Default"));
    menu(&mut h, "Main");
    click(&mut h, "Frame");
    assert_eq!(h.get_by_role_and_label(egui::Role::RadioButton, "Default").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, "None");
    assert_eq!(title(&h), None);
    assert_eq!(h.state().session.project().unwrap().page().unwrap().at(), before.page().unwrap().at());
    menu(&mut h, "Main");
    click(&mut h, "Frame");
    click(&mut h, "Default");
    assert_eq!(title(&h).as_deref(), Some("Default"));
    h.state_mut().run("edit.undo", &Value::Null);
    h.state_mut().run("edit.undo", &Value::Null);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}
