//! End-to-end GUI, headless and MCP parity tests for unified cross-sheet schematic search.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pcbcraft_engine::{
    PLACE_RESISTOR, SET_SYMBOL_FIELDS, SessionScope, SheetTarget,
    persistence::encode_documents,
    schematic::search::{HitKind, Mode, ParsedMode, SEARCH},
    sheets::CREATE_SHEET,
};

use super::*;
use crate::editor_view::DocumentTarget;

struct PlacedResistor {
    sheet: SheetTarget,
    id: String,
    x_nm: i64,
    y_nm: i64,
}

/// Build a three-sheet schematic (`Main`, `Power`, `Signals`) containing twelve `10k` resistors
/// (four per sheet at distinct coordinates) plus non-matching `4.7k` distractors, with both
/// Undo and Redo available.
fn twelve_10k_across_three_sheets() -> (PcbApp, Vec<SheetTarget>, Vec<PlacedResistor>) {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Cross-sheet 10k fixture"}));
    for name in ["Power", "Signals"] {
        let revision = app.session.revision();
        app.session.apply(CREATE_SHEET, &json!({"name":name,"expected_revision":revision})).unwrap();
    }
    let sheets: Vec<_> = app.session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    assert_eq!(sheets.len(), 3);

    let mut expected_10k = Vec::new();
    for (row, &sheet) in sheets.iter().enumerate() {
        for column in 0..4 {
            let x_nm = (column as i64 + 1) * 15_240_000;
            let y_nm = (row as i64 - 1) * 10_160_000;
            let revision = app.session.revision();
            app.session.apply(PLACE_RESISTOR, &json!({"sheet":sheet.id(),"x_nm":x_nm,"y_nm":y_nm,"expected_revision":revision})).unwrap();
            let view = app.session.project().unwrap().for_sheet(sheet).unwrap();
            let symbol = view.symbols().last().unwrap();
            let reference = view.reference(symbol);
            let symbol_id = symbol.id();
            let inspected = view.inspect_schematic();
            let symbol_uuid = inspected["symbols"].as_array().unwrap().last().unwrap()["uuid"].as_str().unwrap().to_owned();
            let revision = app.session.revision();
            app.session
                .apply(
                    SET_SYMBOL_FIELDS,
                    &json!({"sheet":sheet.id(),"symbol":symbol_uuid,"reference":reference,"value":"10k","expected_revision":revision}),
                )
                .unwrap();
            expected_10k.push(PlacedResistor { sheet, id: symbol_id, x_nm, y_nm });
        }
        // Add one non-matching distractor per sheet.
        let revision = app.session.revision();
        app.session
            .apply(PLACE_RESISTOR, &json!({"sheet":sheet.id(),"x_nm":-20_320_000,"y_nm":row as i64 * 5_080_000,"expected_revision":revision}))
            .unwrap();
        let view = app.session.project().unwrap().for_sheet(sheet).unwrap();
        let symbol = view.symbols().last().unwrap();
        let reference = view.reference(symbol);
        let inspected = view.inspect_schematic();
        let symbol_uuid = inspected["symbols"].as_array().unwrap().last().unwrap()["uuid"].as_str().unwrap().to_owned();
        let revision = app.session.revision();
        app.session
            .apply(
                SET_SYMBOL_FIELDS,
                &json!({"sheet":sheet.id(),"symbol":symbol_uuid,"reference":reference,"value":"4.7k","expected_revision":revision}),
            )
            .unwrap();
    }

    // Establish both Undo and Redo entries to verify search & jump never touch history.
    app.session.apply("project.rename", &json!({"name":"Redo sentinel"})).unwrap();
    app.session.apply("edit.undo", &json!({})).unwrap();
    (app, sheets, expected_10k)
}

/// Parse the JSON payload returned inside a `pcbcraft_mcp::call_tool` content response.
#[cfg(not(target_arch = "wasm32"))]
fn mcp_tool_json(reply: &Value) -> Value {
    assert_ne!(reply["isError"], true, "unexpected MCP tool error: {reply}");
    let text = reply["content"][0]["text"].as_str().expect("MCP tool text payload");
    serde_json::from_str(text).expect("valid JSON inside MCP tool text payload")
}

/// Done test: searching `'10k'` across a 3-sheet schematic opens via Ctrl+F, returns all 12 hits
/// across all 3 sheets, jumps to EVERY single hit (switching sheets, syncing Browser/breadcrumb,
/// selecting the symbol, and framing it via upstream's framing path), preserves project/revision
/// and Undo/Redo state, and matches headless engine + live MCP + headless MCP outputs exactly.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn search_10k_across_three_sheets_jumps_to_all_twelve_hits_with_mcp_parity() {
    let (app, sheets, expected_10k) = twelve_10k_across_three_sheets();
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
    live(h.state_mut(), "engine.execute", json!({"command":"app.set_home","params":{"shown":false}})).unwrap();
    h.run();

    // Open Find in schematic via Ctrl+F.
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::SchematicSearch(_)), "Ctrl+F should open SchematicSearch dialog");

    // Type '10k' into the search dialog and run one frame to populate cached search results.
    if let Dialog::SchematicSearch(search) = &mut h.state_mut().dialog {
        search.query = "10k".to_owned();
    }
    h.run();

    let gui_report = match &h.state().dialog {
        Dialog::SchematicSearch(search) => search.report().expect("search report populated").clone(),
        other => panic!("expected SchematicSearch dialog, got {other:?}"),
    };
    assert_eq!(gui_report.total_hits, 12);
    assert_eq!(gui_report.hits.len(), 12);
    assert_eq!(gui_report.parsed_mode, ParsedMode::Text);
    assert!(!gui_report.truncated);

    // Verify 4 hits per sheet across all 3 sheets.
    let mut per_sheet = BTreeMap::<_, usize>::new();
    for hit in &gui_report.hits {
        assert_eq!(hit.kind, HitKind::Symbol);
        *per_sheet.entry(hit.sheet).or_default() += 1;
    }
    assert_eq!(per_sheet.len(), 3);
    for sheet in &sheets {
        assert_eq!(per_sheet.get(&sheet.id()).copied(), Some(4));
    }

    // Jump to EVERY ONE of the 12 hits via the search results view (click hit 0 directly, then
    // step through hits 1..12 with Next, verifying Previous as well) and verify sheet switch,
    // Browser/breadcrumb target sync, symbol selection and camera framing.
    let expected_by_id: BTreeMap<_, _> = expected_10k.iter().map(|placed| (placed.id.as_str(), (placed.sheet, placed.x_nm, placed.y_nm))).collect();
    for (index, hit) in gui_report.hits.iter().enumerate() {
        if index == 0 {
            h.get_by_label(&format!("{}:{}", hit.sheet, hit.object_id)).click();
        } else {
            h.get_by_label("Next").click();
        }
        h.run();
        let expected_sheet_target = hit.sheet_target(&before);
        let active_sheet = h.state().views.active.target();
        assert_eq!(active_sheet, Some(DocumentTarget::Sheet(expected_sheet_target)), "hit {index} should switch to its sheet");
        assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([hit.object_id.clone()]), "hit {index} should select symbol");

        let inspection = live(h.state_mut(), "editor.inspect", json!({})).unwrap();
        let active_view_id = h.state().views.active.id().0;
        let view_entry = inspection["views"].as_array().unwrap().iter().find(|entry| entry["id"] == active_view_id).unwrap();
        assert_eq!(view_entry["sheet_id"], hit.sheet.to_string());

        let (expected_sheet, x_nm, y_nm) = expected_by_id[hit.object_id.as_str()];
        assert_eq!(expected_sheet.id(), hit.sheet);
        let center = &view_entry["center"];
        // Framing centers on the symbol's drawn bounding box, which stays within one resistor span of its origin.
        assert!(center["x_nm"].as_i64().unwrap().abs_diff(x_nm) <= 15_000_000, "hit {index} center={center}, anchor=({x_nm},{y_nm})");
        assert!(center["y_nm"].as_i64().unwrap().abs_diff(y_nm) <= 15_000_000, "hit {index} center={center}, anchor=({x_nm},{y_nm})");
    }
    // Stepping Previous returns to hit 10 cleanly.
    h.get_by_label("Previous").click();
    h.run();
    assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([gui_report.hits[10].object_id.clone()]));

    // Close the search dialog before calling live MCP (live dispatch refuses engine.execute while a modal dialog is open).
    h.get_by_label("Close").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "Close should dismiss SchematicSearch dialog");

    // Verify exact parity between GUI report, headless Session::execute, live MCP and headless MCP (ReadOnly).
    let gui_json = serde_json::to_value(&gui_report).unwrap();
    let engine_json = h.state_mut().session.execute(SEARCH, &json!({"query":"10k"})).unwrap();
    assert_eq!(engine_json, gui_json);

    let live_mcp_json = live(h.state_mut(), "engine.execute", json!({"command":SEARCH,"params":{"query":"10k"}})).unwrap();
    assert_eq!(live_mcp_json, gui_json);

    let mut headless_mcp = pcbcraft_mcp::Headless::with_scope(SessionScope::ReadOnly, Some(Arc::clone(&before)));
    let headless_reply = pcbcraft_mcp::call_tool(&mut headless_mcp, "execute", &json!({"command":SEARCH,"params":{"query":"10k"}}), None);
    let mut headless_normalized = mcp_tool_json(&headless_reply);
    // Headless opened a fresh snapshot at revision 0; compare everything except revision.
    let mut gui_normalized = gui_json.clone();
    headless_normalized.as_object_mut().unwrap().remove("revision");
    gui_normalized.as_object_mut().unwrap().remove("revision");
    assert_eq!(headless_normalized, gui_normalized);

    // Search + 12 jumps + MCP queries must leave project snapshot, bytes, revision and Undo/Redo untouched.
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), history);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_bytes);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_note_reveal_checks_search_address_and_only_frames_the_source_pane() {
    let (mut app, sheets, _) = twelve_10k_across_three_sheets();
    app.home = false;
    let rev = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::sheet_text::ADD,
            &json!({"sheet":sheets[1].id(),"text":"thermal note","x_nm":20_320_000,"y_nm":-5_080_000,"expected_revision":rev}),
        )
        .unwrap();
    app.session.apply("project.rename", &json!({"name":"Redo sentinel"})).unwrap();
    app.session.apply("edit.undo", &json!({})).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let ctx = h.ctx.clone();
    let live = |app: &mut PcbApp, command: &str, params: Value| {
        pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app, ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":command,"params":params}}),
        )
    };
    // Splitting keeps focus on the original pane; the new pane is the peer.
    let peer = crate::ViewId(1);
    h.state_mut().split_editors(&ctx, true);
    h.run();
    let source = h.state().views.active.id();
    assert_ne!(source, peer);
    let untouched = h.state().views.view(peer).unwrap().camera.saved_state();
    let before = h.state().session.snapshot().unwrap();
    let history = h.state().session.inspect();
    let report = live(h.state_mut(), SEARCH, json!({"query":"thermal note"})).unwrap();
    let hit = &report["hits"][0];
    let id = hit["object_id"].as_str().unwrap();
    let command = "view.reveal_schematic_note";
    let mut params = json!({"view":source.0.to_string(),"project":report["project"],"sheet":hit["sheet"],"object_id":id,
        "expected_revision":report["revision"].to_string()});
    for (field, wrong) in [
        ("project", json!(sheets[0].id())),
        ("sheet", json!(sheets[0].id())),
        ("view", json!(u64::MAX.to_string())),
        ("expected_revision", json!("0")),
    ] {
        let mut invalid = params.clone();
        invalid[field] = wrong;
        live(h.state_mut(), command, invalid).unwrap_err();
        assert_eq!(h.state().views.active.id(), source);
    }
    live(h.state_mut(), command, params.clone()).unwrap();
    h.run();
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(sheets[1])));
    assert_eq!(h.state().views.active.schematic.selection.texts, BTreeSet::from([id.to_owned()]));
    let other = h.state().views.view(peer).unwrap();
    assert_eq!(other.target(), Some(DocumentTarget::Sheet(sheets[0])));
    assert_eq!(other.camera.saved_state(), untouched);
    assert!(other.schematic.selection.is_empty());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.inspect(), history);
    let rev = h.state().session.revision();
    h.state_mut().session.apply(pcbcraft_engine::sheet_text::DELETE, &json!({"sheet":sheets[1].id(),"id":id,"expected_revision":rev})).unwrap();
    live(h.state_mut(), command, params.clone()).unwrap_err();
    params["expected_revision"] = json!(h.state().session.revision().to_string());
    live(h.state_mut(), command, params).unwrap_err();
}

#[test]
fn compact_search_returns_keyboard_focus_and_keeps_other_panes_independent() {
    for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
        let (mut app, sheets, _) = twelve_10k_across_three_sheets();
        app.preferences.theme = theme;
        app.home = false;
        let mut h = Harness::builder().with_size(egui::vec2(760., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let ctx = h.ctx.clone();
        h.state_mut().split_editors(&ctx, true);
        h.run();
        let source = h.state().views.active.id();
        let peer = crate::ViewId(1);
        assert_ne!(source, peer);
        let untouched = h.state().views.view(peer).unwrap().camera.saved_state();
        h.state_mut().open_schematic_search();
        let Dialog::SchematicSearch(search) = &mut h.state_mut().dialog else { panic!("search not open") };
        search.query = "10k".into();
        h.run();
        h.key_press(Key::ArrowUp);
        h.run();
        let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("search closed early") };
        assert_eq!(search.selected, 11);
        let hit = search.report().unwrap().hits[4].clone();
        h.key_press(Key::Enter);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(sheets[2])));
        let opened = h.state().views.active.id();
        let canvas = h.get_by_label(&format!("Schematic canvas {}", opened.0 + 1)).rect();
        assert!(canvas.width() > 100. && canvas.height() > 100., "{canvas:?}");
        assert_eq!(h.state().views.view(peer).unwrap().camera.saved_state(), untouched);
        assert!(h.state().views.view(peer).unwrap().schematic.selection.is_empty());
        let host = h.state_mut().views.detach_view(opened).unwrap();
        h.state_mut().jump_to_search_hit(&ctx, opened, &hit).unwrap();
        let app = h.state();
        let focused = app.views.hosts[&host].focused;
        assert_eq!(app.views.view(focused).unwrap().target(), Some(DocumentTarget::Sheet(sheets[1])));
        assert_eq!(app.views.view(peer).unwrap().target(), Some(DocumentTarget::Sheet(sheets[0])));
        assert!(app.views.view(peer).unwrap().schematic.selection.is_empty());
    }
}

/// Unified search across designators, values, hidden component fields, net labels, hierarchical
/// ports and free text notes across multiple sheets, plus structured `agents-reliability-02`
/// queries (`value`, `sheet`, `field("...")`, `text`, `net`) and jump-to-hit selection for every
/// object kind.
#[test]
fn unified_search_covers_hidden_fields_nets_ports_notes_and_structured_queries() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Unified search fixture"}));
    for name in ["Power", "Signals"] {
        let revision = app.session.revision();
        app.session.apply(CREATE_SHEET, &json!({"name":name,"expected_revision":revision})).unwrap();
    }
    let sheets: Vec<_> = app.session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    let (main_sheet, power_sheet, signals_sheet) = (sheets[0], sheets[1], sheets[2]);

    // Sheet 1 (Main): symbol with hidden manufacturer + MPN containing SHARED_TOKEN.
    let rev = app.session.revision();
    app.session.apply(PLACE_RESISTOR, &json!({"sheet":main_sheet.id(),"x_nm":10_160_000,"y_nm":5_080_000,"expected_revision":rev})).unwrap();
    let main_view = app.session.project().unwrap().for_sheet(main_sheet).unwrap();
    let main_sym_uuid = main_view.inspect_schematic()["symbols"][0]["uuid"].as_str().unwrap().to_owned();
    let main_comp_id = main_view.symbols()[0].component_id();
    let rev = app.session.revision();
    app.session
        .apply(
            SET_SYMBOL_FIELDS,
            &json!({
                "sheet": main_sheet.id(),
                "symbol": main_sym_uuid,
                "reference": "R101",
                "value": "10k",
                "expected_revision": rev
            }),
        )
        .unwrap();
    let rev = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::part_instances::SET_FIELDS,
            &json!({
                "expected_revision": rev,
                "edits": [{
                    "component": main_comp_id,
                    "fields": {
                        "manufacturer": {"name": "Manufacturer", "value": "Yageo"},
                        "manufacturer_part_number": {"name": "MPN", "value": "RC0603-SHARED_TOKEN"}
                    }
                }]
            }),
        )
        .unwrap();

    // Sheet 2 (Power): 10k resistor + net label + free text note containing SHARED_TOKEN.
    let rev = app.session.revision();
    app.session.apply(PLACE_RESISTOR, &json!({"sheet":power_sheet.id(),"x_nm":12_700_000,"y_nm":0,"expected_revision":rev})).unwrap();
    let power_sym_uuid =
        app.session.project().unwrap().for_sheet(power_sheet).unwrap().inspect_schematic()["symbols"][0]["uuid"].as_str().unwrap().to_owned();
    let rev = app.session.revision();
    app.session
        .apply(SET_SYMBOL_FIELDS, &json!({"sheet":power_sheet.id(),"symbol":power_sym_uuid,"reference":"R201","value":"10k","expected_revision":rev}))
        .unwrap();
    let rev = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::net_labels::ADD,
            &json!({"sheet":power_sheet.id(),"name":"NET_SHARED_TOKEN","style":"local","x_nm":-7_620_000,"y_nm":7_620_000,"expected_revision":rev}),
        )
        .unwrap();
    let rev = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::sheet_text::ADD,
            &json!({"sheet":power_sheet.id(),"text":"SHARED_TOKEN thermal note","x_nm":20_320_000,"y_nm":-5_080_000,"expected_revision":rev}),
        )
        .unwrap();

    // Sheet 3 (Signals): hierarchical port containing SHARED_TOKEN.
    let rev = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::hierarchy::ADD_LABEL,
            &json!({
                "sheet": signals_sheet.id(),
                "name": "PORT_SHARED_TOKEN",
                "direction": "output",
                "x_nm": 5_080_000,
                "y_nm": -10_160_000,
                "expected_revision": rev
            }),
        )
        .unwrap();

    let before = app.session.snapshot().unwrap();
    let revision = app.session.revision();

    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.state_mut().home = false;
    h.run();

    // Open search and run one unified query matching hidden field + net label + free text note + port.
    h.state_mut().open_schematic_search();
    if let Dialog::SchematicSearch(search) = &mut h.state_mut().dialog {
        search.query = "SHARED_TOKEN".to_owned();
    }
    h.run();

    let report = match &h.state().dialog {
        Dialog::SchematicSearch(search) => search.report().expect("unified search report").clone(),
        other => panic!("expected SchematicSearch, got {other:?}"),
    };
    assert_eq!(report.total_hits, 4);
    let kinds: Vec<HitKind> = report.hits.iter().map(|hit| hit.kind).collect();
    assert_eq!(kinds, vec![HitKind::Symbol, HitKind::NetLabel, HitKind::Text, HitKind::Port]);
    assert!(report.hits[0].matches.iter().any(|m| m.hidden && m.field_id.as_deref() == Some("manufacturer_part_number")));

    // Jump to each of the 4 heterogeneous hits and confirm sheet switch + exact target selection.
    for hit in &report.hits {
        h.get_by_label(&format!("{}:{}", hit.sheet, hit.object_id)).click();
        h.run();
        assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(hit.sheet_target(&before))));
        match hit.kind {
            HitKind::Symbol => assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([hit.object_id.clone()])),
            HitKind::NetLabel => assert_eq!(h.state().views.active.schematic.selection.net_labels, BTreeSet::from([hit.object_id.clone()])),
            HitKind::Text => assert_eq!(h.state().views.active.schematic.selection.texts, BTreeSet::from([hit.object_id.clone()])),
            HitKind::Port => assert!(matches!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::Label, _)))),
            HitKind::SheetSymbol => panic!("unexpected sheet symbol hit in fixture"),
        }
    }

    // Structured object queries in Auto mode: value + sheet filter.
    if let Dialog::SchematicSearch(search) = &mut h.state_mut().dialog {
        search.query = r#"value = "10k" and sheet = "Power""#.to_owned();
    }
    h.run();
    let structured = match &h.state().dialog {
        Dialog::SchematicSearch(search) => search.report().expect("structured query report").clone(),
        other => panic!("expected SchematicSearch, got {other:?}"),
    };
    assert_eq!(structured.parsed_mode, ParsedMode::Query);
    assert_eq!(structured.hits.len(), 1);
    assert_eq!(structured.hits[0].sheet, power_sheet.id());
    assert_eq!(structured.hits[0].label, "R201 · 10k");

    // Structured hidden field query: field("manufacturer") = "Yageo".
    if let Dialog::SchematicSearch(search) = &mut h.state_mut().dialog {
        search.query = r#"field("manufacturer") = "Yageo""#.to_owned();
    }
    h.run();
    let hidden_query = match &h.state().dialog {
        Dialog::SchematicSearch(search) => search.report().expect("hidden field query report").clone(),
        other => panic!("expected SchematicSearch, got {other:?}"),
    };
    assert_eq!(hidden_query.parsed_mode, ParsedMode::Query);
    assert_eq!(hidden_query.hits.len(), 1);
    assert_eq!(hidden_query.hits[0].sheet, main_sheet.id());
    assert!(hidden_query.hits[0].matches.iter().any(|m| m.hidden && m.field_id.as_deref() == Some("manufacturer")));

    // Invalid strict query in Mode::Query surfaces diagnostic without crashing or mutating state.
    if let Dialog::SchematicSearch(search) = &mut h.state_mut().dialog {
        search.mode = Mode::Query;
        search.query = "value = ".to_owned();
    }
    h.run();
    match &h.state().dialog {
        Dialog::SchematicSearch(search) => assert!(search.report().is_none(), "malformed strict query must not produce hits"),
        other => panic!("expected SchematicSearch, got {other:?}"),
    }

    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
}

/// Live clients can discover and change the same search mode and case controls as a user.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_search_options_filter_the_displayed_hits() {
    use super::assembly_export::{command, live_click};

    let (mut app, _, _) = twelve_10k_across_three_sheets();
    app.home = false;
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    h.state_mut().open_schematic_search();
    h.run();
    h.event(egui::Event::Text("10K".into()));
    h.run();
    let mode = "dialog:schematic_search:mode";
    let case = "dialog:schematic_search:case_sensitive";
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"dialog:schematic_search:"})).unwrap();
    for name in [mode, case, "dialog:schematic_search:hit:0"] {
        assert!(handles["handles"].as_array().unwrap().iter().any(|item| item["name"] == name && item["enabled"] == true), "{handles}");
    }
    live_click(&mut h, mode);
    let options = command(&mut h, "ui.handles", json!({"window":0,"prefix":"dialog:schematic_search:mode:"})).unwrap();
    for key in ["auto", "text", "query"] {
        assert!(options["handles"].as_array().unwrap().iter().any(|item| item["name"] == format!("{mode}:{key}")), "{options}");
    }
    live_click(&mut h, "dialog:schematic_search:mode:text");
    for expected in [0, 12] {
        live_click(&mut h, case);
        let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("Find closed early") };
        let report = search.report().unwrap();
        assert_eq!(report.mode, Mode::Text);
        assert_eq!(report.total_hits, expected);
    }
}

/// Ctrl+F belongs to the window that owns it: with Preferences open over a project, it focuses
/// the Preferences search and leaves the window (and its draft) open instead of replacing it with
/// Find. Pressing it again while Find is open keeps the query and its results and returns
/// keyboard focus to the query field.
#[test]
fn ctrl_f_focuses_preferences_search_and_refocuses_an_open_find() {
    let (mut app, _, _) = twelve_10k_across_three_sheets();
    app.home = false;
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let unfocus = |h: &mut Harness<'_, PcbApp>| {
        h.ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
        h.run();
    };

    h.state_mut().open_preferences();
    h.run();
    unfocus(&mut h);
    assert!(!h.get_by_label("Search preferences").is_focused());
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Preferences(_)), "Ctrl+F must leave Preferences open");
    assert!(h.get_by_label("Search preferences").is_focused(), "Ctrl+F focuses the Preferences search");
    h.state_mut().dialog = Dialog::None;
    h.run();

    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    let Dialog::SchematicSearch(search) = &mut h.state_mut().dialog else { panic!("Ctrl+F opens Find over a project") };
    search.query = "10k".into();
    h.run();
    unfocus(&mut h);
    let focused = |h: &Harness<'_, PcbApp>| h.query_all_by_role(egui::accesskit::Role::TextInput).any(|node| node.accesskit_node().is_focused());
    assert!(!focused(&h));
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("Ctrl+F keeps Find open") };
    assert_eq!(search.query, "10k");
    assert_eq!(search.report().map(|report| report.hits.len()), Some(12));
    assert!(focused(&h), "Ctrl+F returns focus to the Find query");
}

/// A plain key bound to Find in schematic stays with the focused query field: while the query
/// owns the keyboard the open Find takes only command chords, so End still moves the caret.
#[test]
fn a_plain_find_key_stays_with_the_focused_query() {
    let (mut app, _, _) = twelve_10k_across_three_sheets();
    app.home = false;
    assert_eq!(app.keymap.bind(crate::keymap::SCHEMATIC_SEARCH, "End", true), Ok(()));
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.state_mut().open_schematic_search();
    h.run();
    let focused = |h: &Harness<'_, PcbApp>| h.query_all_by_role(egui::accesskit::Role::TextInput).any(|node| node.accesskit_node().is_focused());
    assert!(focused(&h), "Find opens with its query focused");
    h.event(egui::Event::Text("10k".into()));
    h.run();
    h.key_press(Key::Home);
    h.run();
    h.key_press(Key::End);
    h.run();
    h.event(egui::Event::Text("x".into()));
    h.run();
    let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("End keeps Find open") };
    assert_eq!(search.query, "10kx", "End reached the query field and moved its caret to the end");
    assert!(focused(&h));
}
