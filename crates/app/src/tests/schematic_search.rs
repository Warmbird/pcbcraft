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

/// Give the Power fixture's Main sheet one hit of each Find kind.
#[cfg(not(target_arch = "wasm32"))]
fn main_hits(app: &mut PcbApp, main: SheetTarget) -> pcbcraft_engine::schematic::search::Report {
    use pcbcraft_engine::schematic::search::Request;
    for (command, mut params) in [
        (pcbcraft_engine::sheet_text::ADD, json!({"text":"Note","x_nm":-50_800_000,"y_nm":0})),
        (pcbcraft_engine::net_labels::ADD, json!({"name":"CLK","style":"local","x_nm":-12_700_000,"y_nm":0})),
        (pcbcraft_engine::hierarchy::ADD_LABEL, json!({"name":"OUT","direction":"output","x_nm":0,"y_nm":-12_700_000})),
    ] {
        params["sheet"] = json!(main.id());
        params["expected_revision"] = json!(app.session.revision());
        app.session.apply(command, &params).unwrap();
    }
    let request = Request { query: r#"sheet = "Main""#.into(), mode: Mode::Query, ..Default::default() };
    let report = app.session.project().unwrap().search_schematic(app.session.revision(), &request).unwrap();
    assert_eq!(report.hits.len(), 5);
    report
}

/// Send a hit through the live command for its identity form, without painting the pending camera request.
#[cfg(not(target_arch = "wasm32"))]
fn live_reveal(h: &mut Harness<'_, PcbApp>, source: ViewId, hit: &pcbcraft_engine::schematic::search::Hit) {
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let mut params = json!({"view":source.0.to_string(),"expected_revision":app.session.revision().to_string()});
    let command = if let Some(uuid) = hit.uuid {
        params["uuid"] = json!(uuid);
        "view.reveal_schematic_object"
    } else {
        params["project"] = json!(app.session.project().unwrap().id());
        params["sheet"] = json!(hit.sheet);
        params["object_id"] = json!(hit.object_id);
        "view.reveal_schematic_note"
    };
    app.run_live_window_command(&ctx, command, &params).unwrap();
}

/// The cached destination, not the originating tab, controls edit authority. A disabled hit
/// still frames, replaces the old allowed selection and cannot be deleted after the jump.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn filtered_hits_frame_without_leaving_an_edit_target() {
    let (mut h, main, power, _, _) = board_views::power_child_harness();
    let report = main_hits(h.state_mut(), main);
    h.run();
    let ctx = h.ctx.clone();
    let destination = h.state().views.active.id();
    let before = h.state().session.snapshot().unwrap();
    let history = h.state().session.inspect();
    let symbol = report.hits.iter().find(|hit| hit.kind == HitKind::Symbol).unwrap();
    let note = report.hits.iter().find(|hit| hit.kind == HitKind::Text).unwrap();
    for hit in &report.hits {
        let category = match hit.kind {
            HitKind::Symbol => "symbols",
            HitKind::NetLabel | HitKind::Port => "labels",
            HitKind::SheetSymbol => "sheets",
            HitKind::Text => "text",
        };
        for live in [false, true] {
            let app = h.state_mut();
            app.reset_selection_filters(destination).unwrap();
            app.set_selection_filters(destination, &json!({(category):false})).unwrap();
            let old = if hit.kind == HitKind::Symbol { note } else { symbol };
            app.jump_to_search_hit(&ctx, destination, old, true).unwrap();
            assert!(!app.views.active.schematic.selection.is_empty());
            app.views.active.camera.set_zoom(0.1);
            let source = app.views.open_document(destination, DocumentTarget::Sheet(power), &app.session).unwrap();
            assert_ne!(source, destination);
            app.reset_selection_filters(source).unwrap();
            if live {
                live_reveal(&mut h, source, hit);
            } else {
                h.state_mut().jump_to_search_hit(&ctx, source, hit, true).unwrap();
            }
            h.run();
            let view = &h.state().views.active;
            assert_eq!(view.id(), destination);
            assert!(view.schematic.selection.is_empty(), "{:?}, live={live}", hit.kind);
            assert!(view.schematic.selected_hierarchy.is_none());
            assert_eq!(
                view.schematic.filter_hint,
                view.filters.excluded_hint(crate::editor_view::Workspace::Schematic, [category]),
                "{:?}, live={live}",
                hit.kind
            );
            if !live || hit.kind == HitKind::Text {
                assert!(view.camera.zoom() > 0.1, "filtered hit should still frame: {:?}", hit.kind);
            } else {
                let center = view.camera.center();
                assert!(center.x_nm.abs_diff(hit.at.x_nm) < 1000 && center.y_nm.abs_diff(hit.at.y_nm) < 1000);
            }
            h.key_press(Key::Delete);
            h.run();
            assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
            assert_eq!(h.state().session.inspect(), history);
        }
    }
}

/// A PCB pick queues a switch to Power. A later live jump on Main must win before either paints.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn same_sheet_live_reveals_supersede_pending_board_follow() {
    let (mut h, main, _, _, footprint) = board_views::power_child_harness();
    let report = main_hits(h.state_mut(), main);
    h.run();
    let schematic = h.state().views.active.id();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let pcb = h.state().views.hosts[&h.state().views.main].layout.visible_views()[1];
    let ctx = h.ctx.clone();
    h.state_mut().preferences.selection_follow = preferences::SelectionFollow::Both;
    for kind in [HitKind::Symbol, HitKind::Text] {
        let hit = report.hits.iter().find(|hit| hit.kind == kind).unwrap();
        let app = h.state_mut();
        app.views.view_mut(schematic).unwrap().camera.center_on(pcbcraft_engine::schematic::Point { x_nm: 127_000_000, y_nm: 0 });
        app.run_window_command(&ctx, "view.select_footprints", &json!({"view":pcb.0,"footprints":[footprint]})).unwrap();
        assert_eq!(app.views.pending_reveals(), 1);
        let peer = app.views.view(pcb).unwrap();
        let kept = (peer.board.selection.clone(), peer.camera.saved_state());
        live_reveal(&mut h, schematic, hit);
        assert_eq!(h.state().views.pending_reveals(), 0);
        h.run();
        let views = &h.state().views;
        assert_eq!(views.pane(schematic).1, schematic);
        let view = views.view(schematic).unwrap();
        assert_eq!(view.target(), Some(DocumentTarget::Sheet(main)));
        let selection = &view.schematic.selection;
        assert_eq!(selection.len(), 1);
        if kind == HitKind::Symbol {
            assert!(selection.symbols.contains(&hit.object_id));
        } else {
            assert!(selection.texts.contains(&hit.object_id));
        }
        let center = view.camera.center();
        assert!(center.x_nm.abs_diff(hit.at.x_nm) < 10_000_000 && center.y_nm.abs_diff(hit.at.y_nm) < 10_000_000);
        let peer = views.view(pcb).unwrap();
        assert_eq!((peer.board.selection.clone(), peer.camera.saved_state()), kept);
    }
}

/// Revealing a cached sheet tab while the pane's currently displayed tab holds a pending Follow
/// reveal must suspend and clear that pending reveal rather than stranding it on the hidden tab
/// and spinning `reveal_needs_repaint()` forever.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cached_tab_live_reveals_clear_displayed_tabs_pending_follow_without_spinning() {
    use pcbcraft_engine::schematic::search::Request;

    let (mut h, main, power, _, footprint) = board_views::power_child_harness();
    let main_report = main_hits(h.state_mut(), main);
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(pcbcraft_engine::sheet_text::ADD, &json!({"sheet":power.id(),"text":"Power note","x_nm":0,"y_nm":0,"expected_revision":rev}))
        .unwrap();
    let power_request = Request { query: r#"sheet = "Power""#.into(), mode: Mode::Query, ..Default::default() };
    let power_report = h.state().session.project().unwrap().search_schematic(h.state().session.revision(), &power_request).unwrap();
    h.run();

    let main_view = h.state().views.active.id();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let pcb = h.state().views.hosts[&h.state().views.main].layout.visible_views()[1];
    let ctx = h.ctx.clone();
    let power_view = {
        let app = h.state_mut();
        let opened = app.views.open_document(main_view, DocumentTarget::Sheet(power), &app.session).unwrap();
        assert_ne!(opened, main_view);
        assert_eq!(app.views.open_document(opened, DocumentTarget::Sheet(main), &app.session), Some(main_view));
        app.preferences.selection_follow = preferences::SelectionFollow::Both;
        opened
    };
    h.run();
    assert_eq!(h.state().views.pane(main_view), (vec![main_view, power_view], main_view));

    let before = h.state().session.snapshot().unwrap();
    let history = h.state().session.inspect();

    // 1. Displayed `main_view` has pending Follow queued; live reveal addresses cached `power_view`.
    for kind in [HitKind::Symbol, HitKind::Text] {
        let hit = power_report.hits.iter().find(|hit| hit.kind == kind).unwrap();
        let app = h.state_mut();
        assert_eq!(app.views.open_document(power_view, DocumentTarget::Sheet(main), &app.session), Some(main_view));
        app.run_window_command(&ctx, "view.select_footprints", &json!({"view":pcb.0,"footprints":[footprint]})).unwrap();
        assert_eq!(app.views.pending_reveals(), 1);
        assert!(app.views.reveal_needs_repaint());
        let peer = app.views.view(pcb).unwrap();
        let kept = (peer.board.selection.clone(), peer.camera.saved_state());

        live_reveal(&mut h, power_view, hit);
        assert_eq!(h.state().views.pending_reveals(), 0, "hiding main_view must clear its pending reveal ({kind:?})");
        assert!(!h.state().views.reveal_needs_repaint(), "no stranded repaint request ({kind:?})");
        h.run();

        let views = &h.state().views;
        assert_eq!(views.pane(main_view).1, power_view);
        assert_eq!(views.pending_reveals(), 0);
        assert!(!views.reveal_needs_repaint());
        let view = views.view(power_view).unwrap();
        assert_eq!(view.target(), Some(DocumentTarget::Sheet(power)));
        if kind == HitKind::Symbol {
            assert_eq!(view.schematic.selection.symbols, BTreeSet::from([hit.object_id.clone()]));
        } else {
            assert_eq!(view.schematic.selection.texts, BTreeSet::from([hit.object_id.clone()]));
        }
        let peer = views.view(pcb).unwrap();
        assert_eq!((peer.board.selection.clone(), peer.camera.saved_state()), kept);
    }

    // 2. Follow switches the pane to `power_view` and queues `pending_reveal[power_view]`;
    //    live reveal then addresses cached `main_view` for a target on `main`.
    for kind in [HitKind::Symbol, HitKind::Text] {
        let hit = main_report.hits.iter().find(|hit| hit.kind == kind).unwrap();
        {
            let app = h.state_mut();
            assert_eq!(app.views.open_document(power_view, DocumentTarget::Sheet(main), &app.session), Some(main_view));
        }
        h.run();
        h.state_mut().run_window_command(&ctx, "view.select_footprints", &json!({"view":pcb.0,"footprints":[footprint]})).unwrap();
        h.step();
        assert_eq!(h.state().views.pane(main_view).1, power_view);
        assert_eq!(h.state().views.pending_reveals(), 1);
        assert!(h.state().views.reveal_needs_repaint());

        live_reveal(&mut h, main_view, hit);
        assert_eq!(h.state().views.pending_reveals(), 0, "hiding power_view must clear its pending reveal ({kind:?})");
        assert!(!h.state().views.reveal_needs_repaint(), "no stranded repaint request ({kind:?})");
        h.run();

        let views = &h.state().views;
        assert_eq!(views.pane(main_view).1, main_view);
        assert_eq!(views.pending_reveals(), 0);
        assert!(!views.reveal_needs_repaint());
        let view = views.view(main_view).unwrap();
        assert_eq!(view.target(), Some(DocumentTarget::Sheet(main)));
        if kind == HitKind::Symbol {
            assert_eq!(view.schematic.selection.symbols, BTreeSet::from([hit.object_id.clone()]));
        } else {
            assert_eq!(view.schematic.selection.texts, BTreeSet::from([hit.object_id.clone()]));
        }
    }

    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.inspect(), history);
}

/// Same-sheet Find and live reveals cancel active schematic tools and paste previews, clear
/// `whole_wire_drag`, and replace stale `filter_hint` text on the destination view.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn schematic_reveal_cancels_active_gesture_whole_wire_drag_and_stale_filter_hint() {
    let (mut h, main, _, _, _) = board_views::power_child_harness();
    let report = main_hits(h.state_mut(), main);
    let g = pcbcraft_engine::schematic::GRID_NM;
    let rev = h.state().session.revision();
    let wire = json!({
        "sheet": main.id(),
        "from": {"x_nm": 10 * g, "y_nm": 0},
        "to": {"x_nm": 20 * g, "y_nm": 0},
        "bends": [],
        "auto_heal": false,
        "expected_revision": rev
    });
    h.state_mut().session.apply(pcbcraft_engine::DRAW_WIRE, &wire).unwrap();
    let wire_uuid =
        h.state().session.project().unwrap().for_sheet(main).unwrap().inspect_schematic()["wires"][0]["uuid"].as_str().unwrap().to_owned();
    let wire_id = h.state().session.project().unwrap().for_sheet(main).unwrap().wires()[0].id();
    h.run();

    let ctx = h.ctx.clone();
    let view_id = h.state().views.active.id();
    let symbol = report.hits.iter().find(|hit| hit.kind == HitKind::Symbol).unwrap();
    let note = report.hits.iter().find(|hit| hit.kind == HitKind::Text).unwrap();
    let before = h.state().session.snapshot().unwrap();
    let history = h.state().session.inspect();

    // 1. Live reveal cancels an active schematic tool on the same sheet.
    h.state_mut().begin_wire();
    assert!(h.state().views.active.schematic.tool.is_some());
    live_reveal(&mut h, view_id, symbol);
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([symbol.object_id.clone()]));
    h.run();

    // 2. Live reveal cancels an active schematic clipboard paste preview on the same sheet.
    h.event(egui::Event::Copy);
    h.step();
    let copied = h
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| if let egui::OutputCommand::CopyText(s) = c { Some(s.clone()) } else { None })
        .expect("copy revealed symbol");
    h.event(egui::Event::Paste(copied));
    h.run();
    assert!(h.state().views.active.schematic.clipboard.active());
    live_reveal(&mut h, view_id, note);
    assert!(!h.state().views.active.schematic.clipboard.active());
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().views.active.schematic.selection.texts, BTreeSet::from([note.object_id.clone()]));
    h.run();

    // 3. Stale `whole_wire_drag` clears on wire reveal (allowed and filtered) and GUI Find jump.
    let reveal_wire = |h: &mut Harness<'_, PcbApp>| {
        let rev = h.state().session.revision().to_string();
        let params = json!({"view":view_id.0.to_string(),"uuid":wire_uuid,"expected_revision":rev});
        h.state_mut().run_live_window_command(&ctx, "view.reveal_schematic_object", &params).unwrap();
    };
    h.state_mut().views.active.schematic.whole_wire_drag = true;
    reveal_wire(&mut h);
    assert!(!h.state().views.active.schematic.whole_wire_drag);
    assert_eq!(h.state().views.active.schematic.selection.wires, BTreeSet::from([wire_id.clone()]));
    assert!(h.state().views.active.schematic.filter_hint.is_none());

    h.state_mut().set_selection_filters(view_id, &json!({"wires":false})).unwrap();
    h.state_mut().views.active.schematic.whole_wire_drag = true;
    reveal_wire(&mut h);
    assert!(!h.state().views.active.schematic.whole_wire_drag);
    assert!(h.state().views.active.schematic.selection.wires.is_empty());
    assert_eq!(h.state().views.active.schematic.filter_hint.as_deref(), Some("Selection filters exclude wires"));

    // 4. Jumping to an allowed hit clears a stale `filter_hint` even while another category stays disabled.
    h.state_mut().jump_to_search_hit(&ctx, view_id, symbol, true).unwrap();
    assert!(h.state().views.active.schematic.filter_hint.is_none(), "GUI jump to allowed hit clears stale filter_hint");
    assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([symbol.object_id.clone()]));

    // Repeat the stale-hint clear through live reveal after an excluded symbol reveal.
    h.state_mut().reset_selection_filters(view_id).unwrap();
    h.state_mut().set_selection_filters(view_id, &json!({"symbols":false})).unwrap();
    live_reveal(&mut h, view_id, symbol);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert_eq!(h.state().views.active.schematic.filter_hint.as_deref(), Some("Selection filters exclude symbols"));
    live_reveal(&mut h, view_id, note);
    assert!(h.state().views.active.schematic.filter_hint.is_none(), "live reveal of allowed hit clears stale filter_hint");
    assert_eq!(h.state().views.active.schematic.selection.texts, BTreeSet::from([note.object_id.clone()]));
    h.run();

    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.inspect(), history);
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
        h.state_mut().jump_to_search_hit(&ctx, opened, &hit, true).unwrap();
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

/// Same-frame query replacement plus Enter/arrow activation always refreshes first, jumps to the
/// refreshed hit (never dismissing on a stale index or empty/error query) and wraps using the
/// refreshed hit count.
#[test]
fn same_frame_query_replacement_and_activation_use_refreshed_results() {
    let (mut app, sheets, expected_10k) = twelve_10k_across_three_sheets();
    app.home = false;
    let unique_sheet2 = &expected_10k[8];
    let unique_ref = app
        .session
        .project()
        .unwrap()
        .for_sheet(unique_sheet2.sheet)
        .unwrap()
        .symbols()
        .iter()
        .find(|s| s.id() == unique_sheet2.id)
        .map(|s| app.session.project().unwrap().reference(s))
        .unwrap();

    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();

    // Deliver Ctrl+A, replacement text and the activation/step key in a single input frame.
    let replace_and_press = |h: &mut Harness<'_, PcbApp>, replacement: &str, key: Key| {
        let events = &mut h.input_mut().events;
        for pressed in [true, false] {
            events.push(egui::Event::Key { key: Key::A, physical_key: Some(Key::A), pressed, repeat: false, modifiers: Modifiers::COMMAND });
        }
        events.push(egui::Event::Text(replacement.to_owned()));
        for pressed in [true, false] {
            events.push(egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE });
        }
        h.run();
    };

    // Start with 12 hits for "10k" and select hit 11 via ArrowUp.
    h.state_mut().open_schematic_search();
    h.run();
    h.event(egui::Event::Text("10k".into()));
    h.run();
    h.key_press(Key::ArrowUp);
    h.run();
    let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("Find closed early") };
    assert_eq!(search.selected, 11);
    assert_eq!(search.report().unwrap().hits.len(), 12);

    // Replace the query with a 1-hit query and press Enter in the SAME frame: Find must jump to
    // that 1 refreshed hit (index 0, not stale index 11) and only then dismiss.
    replace_and_press(&mut h, &unique_ref, Key::Enter);
    assert!(matches!(h.state().dialog, Dialog::None), "successful Enter navigation should dismiss Find");
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(unique_sheet2.sheet)));
    assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([unique_sheet2.id.clone()]));

    // Reopen with 12 hits (hit 11 selected), then replace with a 0-hit query + Enter in one frame:
    // Find must remain open with zero hits visible instead of dismissing without navigating.
    h.state_mut().open_schematic_search();
    h.run();
    h.event(egui::Event::Text("10k".into()));
    h.run();
    h.key_press(Key::ArrowUp);
    h.run();
    replace_and_press(&mut h, "no_such_object_xyz", Key::Enter);
    match &h.state().dialog {
        Dialog::SchematicSearch(search) => {
            assert_eq!(search.query, "no_such_object_xyz");
            assert_eq!(search.report().map(|r| r.hits.len()), Some(0));
            assert_eq!(search.selected, 0);
        }
        other => panic!("zero-hit Enter must keep Find open, got {other:?}"),
    }

    // In strict Query mode with 12 hits (hit 11 selected), replace with a malformed query + Enter
    // in one frame: Find must stay open and show the parse error.
    let Dialog::SchematicSearch(search) = &mut h.state_mut().dialog else { panic!("Find closed") };
    search.mode = Mode::Query;
    search.query = r#"value = "10k""#.into();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    h.key_press(Key::ArrowUp);
    h.run();
    replace_and_press(&mut h, "value = ", Key::Enter);
    match &h.state().dialog {
        Dialog::SchematicSearch(search) => {
            assert_eq!(search.query, "value = ");
            assert!(search.report().is_none(), "malformed strict query must not produce hits");
        }
        other => panic!("malformed strict query Enter must keep Find open, got {other:?}"),
    }

    // With 12 hits (hit 11 selected), replace with a 4-hit query + ArrowUp in the same frame:
    // wrap modulo the refreshed count (4 -> index 3), never the old count (12 -> index 11).
    let Dialog::SchematicSearch(search) = &mut h.state_mut().dialog else { panic!("Find closed") };
    search.mode = Mode::Auto;
    search.query = "10k".into();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    h.key_press(Key::ArrowUp);
    h.run();
    let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("Find closed") };
    assert_eq!(search.selected, 11);

    replace_and_press(&mut h, r#"value = "10k" and sheet = "Power""#, Key::ArrowUp);
    match &h.state().dialog {
        Dialog::SchematicSearch(search) => {
            let report = search.report().expect("refreshed 4-hit report");
            assert_eq!(report.hits.len(), 4);
            assert_eq!(search.selected, 3);
            assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(sheets[1])));
            assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([report.hits[3].object_id.clone()]));
        }
        other => panic!("ArrowUp should keep Find open, got {other:?}"),
    }

    // Same-frame replacement to another 4-hit query + ArrowDown resets then steps to index 1.
    replace_and_press(&mut h, r#"value = "10k" and sheet = "Signals""#, Key::ArrowDown);
    match &h.state().dialog {
        Dialog::SchematicSearch(search) => {
            let report = search.report().expect("refreshed 4-hit Signals report");
            assert_eq!(report.hits.len(), 4);
            assert_eq!(search.selected, 1);
            assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(sheets[2])));
            assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([report.hits[1].object_id.clone()]));
        }
        other => panic!("ArrowDown should keep Find open, got {other:?}"),
    }
}

/// Both a long whitespace-heavy boolean query over >1000 matches and a search hitting many large
/// JSON-escaped component fields fit the actual 16 MiB live MCP reply frame check and wire reader.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_mcp_large_search_replies_stay_within_frame_limit() {
    assert_eq!(pcbcraft_engine::schematic::search::MAX_REPLY_BYTES, pcbcraft_mcp::live::MAX_REPLY_BYTES);

    let assert_fits_live_frame = |reply: &Value| {
        pcbcraft_mcp::live::check_reply_size(reply).expect("reply fits live check_reply_size");
        let mut frame = serde_json::to_vec(&json!({"result": reply})).unwrap();
        assert!(frame.len() <= pcbcraft_mcp::live::MAX_REPLY_BYTES, "frame {} exceeds MAX_REPLY_BYTES", frame.len());
        frame.push(b'\n');
        let Some(craft_control::Frame::Message(bytes)) =
            craft_control::read_frame(&mut std::io::Cursor::new(frame), pcbcraft_mcp::live::MAX_REPLY_BYTES).expect("wire reader accepts frame")
        else {
            panic!("expected non-oversized wire frame");
        };
        let parsed: Value = serde_json::from_slice(&bytes).expect("valid JSON wire frame");
        assert_eq!(parsed["result"]["total_hits"], reply["total_hits"]);
        assert_eq!(parsed["result"]["truncated"], reply["truncated"]);
    };

    // 1. Whitespace-heavy boolean query (`true` + 9,000 tabs + `or false`) over 1,024 notes.
    let mut app_bool = PcbApp::default();
    app_bool.run("project.new", &json!({"name": "Boolean query budget fixture"}));
    for name in ["S2", "S3", "S4"] {
        let rev = app_bool.session.revision();
        app_bool.session.apply(CREATE_SHEET, &json!({"name": name, "expected_revision": rev})).unwrap();
    }
    let note_sheets: Vec<_> = app_bool.session.project().unwrap().sheets().map(|s| s.target).collect();
    for &sheet in &note_sheets {
        for idx in 0..256 {
            let rev = app_bool.session.revision();
            app_bool
                .session
                .apply(
                    pcbcraft_engine::sheet_text::ADD,
                    &json!({
                        "sheet": sheet.id(),
                        "text": format!("Note {idx}"),
                        "x_nm": idx as i64 * 2_540_000,
                        "y_nm": 0,
                        "expected_revision": rev
                    }),
                )
                .unwrap();
        }
    }
    app_bool.home = false;
    let mut h_bool =
        Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(20).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app_bool);
    h_bool.run();
    let ctx_bool = h_bool.ctx.clone();
    let long_query = format!("true{}or false", "\t".repeat(9_000));
    let bool_reply = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h_bool.state_mut(), ctx: &ctx_bool },
        &json!({"method": "engine.execute", "params": {"command": SEARCH, "params": {"query": long_query, "mode": "query"}}}),
    )
    .unwrap();
    assert_eq!(bool_reply["parsed_mode"], "query");
    assert_eq!(bool_reply["total_hits"], 1_024);
    assert_eq!(bool_reply["truncated"], true);
    assert_eq!(bool_reply["hits"].as_array().unwrap().len(), 1_000);
    assert_eq!(bool_reply["hits"][0]["matches"][0]["value"], "matched");
    assert_fits_live_frame(&bool_reply);

    // 2. 90 symbols (< MAX_RESULTS) with 50 hidden 2,048-char quote-heavy fields each (~18.9 MB
    //    escaped JSON across all 90 hits): byte budget keeps a deterministic prefix, counts all 90,
    //    marks truncated, and fits the real 16 MiB live frame limit.
    let mut app_fields = PcbApp::default();
    app_fields.run("project.new", &json!({"name": "Large field budget fixture"}));
    let sheet = app_fields.session.project().unwrap().sheets().next().unwrap().target;
    for idx in 0..90 {
        let rev = app_fields.session.revision();
        app_fields
            .session
            .apply(
                PLACE_RESISTOR,
                &json!({
                    "sheet": sheet.id(),
                    "x_nm": (idx % 10) as i64 * 12_700_000,
                    "y_nm": (idx / 10) as i64 * 12_700_000,
                    "expected_revision": rev
                }),
            )
            .unwrap();
    }
    let big_value = format!("A{}", "\"".repeat(2_047));
    let mut field_map = serde_json::Map::new();
    for field_idx in 0..50u128 {
        let id = uuid::Uuid::from_u128(0x1000 + field_idx).to_string();
        field_map.insert(id, json!({"name": format!("Field {field_idx}"), "value": big_value}));
    }
    let field_obj = Value::Object(field_map);
    let symbols_in_order: Vec<(String, String)> =
        app_fields.session.project().unwrap().for_sheet(sheet).unwrap().symbols().iter().map(|s| (s.id(), s.component_id())).collect();
    let rev = app_fields.session.revision();
    app_fields
        .session
        .apply(
            pcbcraft_engine::part_instances::SET_FIELDS,
            &json!({
                "expected_revision": rev,
                "edits": symbols_in_order.iter().map(|(_, comp)| json!({"component": comp, "fields": field_obj})).collect::<Vec<_>>()
            }),
        )
        .unwrap();
    app_fields.home = false;
    let mut h_fields =
        Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(20).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app_fields);
    h_fields.run();
    let ctx_fields = h_fields.ctx.clone();
    let field_reply = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h_fields.state_mut(), ctx: &ctx_fields },
        &json!({"method": "engine.execute", "params": {"command": SEARCH, "params": {"query": "A", "mode": "text", "case_sensitive": true}}}),
    )
    .unwrap();
    assert_eq!(field_reply["total_hits"], 90);
    assert_eq!(field_reply["truncated"], true);
    let hits = field_reply["hits"].as_array().unwrap();
    assert!(!hits.is_empty() && hits.len() < 90, "expected partial prefix within 16 MiB budget, got {}", hits.len());
    let returned_ids: Vec<&str> = hits.iter().map(|h| h["object_id"].as_str().unwrap()).collect();
    let expected_prefix: Vec<&str> = symbols_in_order[..hits.len()].iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(returned_ids, expected_prefix, "byte-budgeted hits must preserve deterministic prefix order");
    assert_fits_live_frame(&field_reply);
}

/// Opening Find via Ctrl+F from Home with a project leaves Home intact on cancellation or
/// refusal, and leaves Home to paint the selected target sheet on a successful GUI jump.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ctrl_f_from_home_leaves_home_only_on_successful_navigation() {
    let (app, sheets, expected_10k) = twelve_10k_across_three_sheets();
    let before = app.session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let revision = app.session.revision();
    let history = app.session.inspect();

    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    let ctx = h.ctx.clone();
    let live = |app: &mut PcbApp, method: &str, params: Value| {
        pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app, ctx: &ctx }, &json!({"method":method,"params":params}))
    };
    h.state_mut().show_home();
    h.run();
    assert!(h.state().home, "expected Home to be shown");
    assert!(h.query_by_label("New Project").is_some(), "Home page should be painted");
    assert!(h.query_by_label("Schematic canvas").is_none(), "Schematic canvas should be hidden behind Home");

    // Opening Find on Home and cancelling keeps Home visible.
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::SchematicSearch(_)), "Ctrl+F opens Find from Home");
    assert!(h.state().home, "opening Find must not leave Home yet");
    h.get_by_label("Close").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().home, "closing Find without navigating must keep Home");

    // Zero-hit and malformed strict query refusals keep Find open and Home visible.
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    h.event(egui::Event::Text("no_such_object_xyz".into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::SchematicSearch(_)));
    assert!(h.state().home, "zero-hit Enter refusal must keep Home");

    if let Dialog::SchematicSearch(search) = &mut h.state_mut().dialog {
        search.mode = Mode::Query;
        search.query = "  value = ".into();
    }
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::SchematicSearch(_)));
    assert!(h.state().home, "malformed strict query refusal must keep Home");
    h.get_by_label("Close").click();
    h.run();
    assert!(h.state().home, "cancelling after refusal must keep Home");

    // Successful GUI jump via Ctrl+F -> query -> Enter leaves Home and paints the target sheet.
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    h.event(egui::Event::Text(r#"value = "10k" and sheet = "Signals""#.into()));
    h.run();
    let first_signals = match &h.state().dialog {
        Dialog::SchematicSearch(search) => {
            let report = search.report().expect("Signals 10k hits populated");
            assert_eq!(report.hits.len(), 4);
            report.hits[0].clone()
        }
        other => panic!("expected SchematicSearch, got {other:?}"),
    };
    assert_eq!(first_signals.object_id, expected_10k[8].id);
    h.key_press(Key::Enter);
    h.run();

    assert!(matches!(h.state().dialog, Dialog::None), "Enter on a valid hit closes Find");
    assert!(!h.state().home, "successful GUI jump from Home must leave Home");
    assert!(h.query_by_label("New Project").is_none(), "Home page must be gone after leaving Home");
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(sheets[2])));
    assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([first_signals.object_id.clone()]));
    let canvas = h.get_by_label("Schematic canvas").rect();
    assert!(canvas.width() > 100. && canvas.height() > 100., "target sheet canvas must be painted: {canvas:?}");

    let inspection = live(h.state_mut(), "editor.inspect", json!({})).unwrap();
    let active_view_id = h.state().views.active.id().0;
    let entry = inspection["views"].as_array().unwrap().iter().find(|entry| entry["id"] == active_view_id).unwrap();
    assert_eq!(entry["sheet_id"], sheets[2].id().to_string());
    let center = &entry["center"];
    assert!(center["x_nm"].as_i64().unwrap().abs_diff(expected_10k[8].x_nm) <= 15_000_000, "{center}");
    assert!(center["y_nm"].as_i64().unwrap().abs_diff(expected_10k[8].y_nm) <= 15_000_000, "{center}");

    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), history);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_bytes);
}

/// Opening Find from an already detached pane keeps native focus on the modal host during arrow,
/// Previous/Next and row previews (while repainting the detached pane), transfers native focus to
/// the detached window only on final activation, and leaves the main peer pane untouched.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn detached_find_previews_keep_modal_focus_until_activation() {
    use std::{cell::RefCell, rc::Rc};

    #[derive(Default)]
    struct DetachedPeer {
        focused: bool,
        events: Vec<egui::Event>,
        output: egui::FullOutput,
        frames: usize,
    }

    let (mut app, sheets, _) = twelve_10k_across_three_sheets();
    app.home = false;
    app.browser.open = false;
    let before = app.session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let revision = app.session.revision();
    let history = app.session.inspect();

    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    let peer = Rc::new(RefCell::new(DetachedPeer::default()));
    let peer_cb = Rc::clone(&peer);
    egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
        let mut input = egui::RawInput {
            viewport_id: viewport.ids.this,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100.0, 760.0))),
            time: Some(ctx.input(|i| i.time)),
            ..Default::default()
        };
        {
            let mut state = peer_cb.borrow_mut();
            input.focused = state.focused;
            input.events = std::mem::take(&mut state.events);
            input.viewports.insert(
                viewport.ids.this,
                egui::ViewportInfo { parent: Some(egui::ViewportId::ROOT), focused: Some(state.focused), ..Default::default() },
            );
        }
        let mut output = ctx.run_ui(input, |ui| (viewport.viewport_ui_cb)(ui));
        output.textures_delta.clear();
        let mut state = peer_cb.borrow_mut();
        state.output = output;
        state.frames += 1;
    });
    h.ctx.set_embed_viewports(false);
    h.run();

    let ctx = h.ctx.clone();
    let main_peer = h.state().views.active.id();
    h.state_mut().split_editors(&ctx, true);
    h.run();
    let detached_source = crate::ViewId(1);
    assert_ne!(main_peer, detached_source);
    let detached_host = h.state_mut().views.detach_view(detached_source).unwrap();
    let detached_viewport = crate::editor_windows::viewport(detached_host);
    h.run();

    let main_peer_camera = h.state().views.view(main_peer).unwrap().camera.saved_state();
    assert_eq!(h.state().views.view(main_peer).unwrap().target(), Some(DocumentTarget::Sheet(sheets[0])));
    assert!(h.state().views.view(main_peer).unwrap().schematic.selection.is_empty());

    // Open Find via Ctrl+F in the focused detached window; opening requests focus for the modal's main host.
    h.input_mut().focused = false;
    peer.borrow_mut().focused = true;
    h.run();
    let mut modal_got_focus = false;
    for pressed in [true, false] {
        peer.borrow_mut().events.push(egui::Event::Key {
            key: Key::F,
            physical_key: Some(Key::F),
            pressed,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        });
        h.step();
        let root_cmd = |output: &egui::FullOutput| {
            output.viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|vp| vp.commands.contains(&egui::ViewportCommand::Focus))
        };
        modal_got_focus |= root_cmd(h.output()) || root_cmd(&peer.borrow().output);
    }
    assert!(matches!(h.state().dialog, Dialog::SchematicSearch(_)), "Ctrl+F in detached pane opens Find");
    assert!(modal_got_focus, "opening Find from a detached pane should request focus on its main modal host");

    // Native focus moves to main where Find is drawn; type '10k' to populate all 12 hits.
    h.input_mut().focused = true;
    peer.borrow_mut().focused = false;
    h.run();
    h.event(egui::Event::Text("10k".into()));
    h.run();
    let hits = match &h.state().dialog {
        Dialog::SchematicSearch(search) => search.report().expect("12 hits populated").hits.clone(),
        other => panic!("expected SchematicSearch, got {other:?}"),
    };
    assert_eq!(hits.len(), 12);

    let step_tracking_focus = |h: &mut Harness<'_, PcbApp>, key: Key, modifiers: Modifiers| -> bool {
        let mut detached_focused = false;
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers });
            h.step();
            detached_focused |=
                h.output().viewport_output.get(&detached_viewport).is_some_and(|vp| vp.commands.contains(&egui::ViewportCommand::Focus));
        }
        for _ in 0..4 {
            h.step();
            detached_focused |=
                h.output().viewport_output.get(&detached_viewport).is_some_and(|vp| vp.commands.contains(&egui::ViewportCommand::Focus));
        }
        detached_focused
    };

    let assert_main_peer_untouched = |app: &PcbApp| {
        let view = app.views.view(main_peer).unwrap();
        assert_eq!(view.target(), Some(DocumentTarget::Sheet(sheets[0])));
        assert_eq!(view.camera.saved_state(), main_peer_camera);
        assert!(view.schematic.selection.is_empty());
    };

    // First arrow preview (hit 11 on Signals): repaints detached pane without stealing focus from modal.
    let frames_before = peer.borrow().frames;
    assert!(!step_tracking_focus(&mut h, Key::ArrowUp, Modifiers::NONE), "first arrow preview must not send Focus to detached window");
    assert!(peer.borrow().frames > frames_before, "detached pane must repaint during preview");
    let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("Find closed early on first arrow") };
    assert_eq!(search.selected, 11);
    let detached_focused = h.state().views.hosts[&detached_host].focused;
    assert_eq!(h.state().views.view(detached_focused).unwrap().target(), Some(DocumentTarget::Sheet(sheets[2])));
    assert_eq!(h.state().views.view(detached_focused).unwrap().schematic.selection.symbols, BTreeSet::from([hits[11].object_id.clone()]));
    assert_main_peer_untouched(h.state());

    // Second successive arrow preview (hit 10 on Signals) works immediately without refocusing main.
    let frames_before = peer.borrow().frames;
    assert!(!step_tracking_focus(&mut h, Key::ArrowUp, Modifiers::NONE), "second arrow preview must not send Focus to detached window");
    assert!(peer.borrow().frames > frames_before, "detached pane must repaint on second preview");
    let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("Find closed early on second arrow") };
    assert_eq!(search.selected, 10);
    let detached_focused = h.state().views.hosts[&detached_host].focused;
    assert_eq!(h.state().views.view(detached_focused).unwrap().target(), Some(DocumentTarget::Sheet(sheets[2])));
    assert_eq!(h.state().views.view(detached_focused).unwrap().schematic.selection.symbols, BTreeSet::from([hits[10].object_id.clone()]));
    assert_main_peer_untouched(h.state());

    // Previous button and row click previews also keep native focus with the modal window.
    let click_tracking_focus = |h: &mut Harness<'_, PcbApp>, label: &str| -> bool {
        let mut detached_focused = false;
        h.get_by_label(label).click();
        for _ in 0..4 {
            h.step();
            detached_focused |=
                h.output().viewport_output.get(&detached_viewport).is_some_and(|vp| vp.commands.contains(&egui::ViewportCommand::Focus));
        }
        detached_focused
    };
    assert!(!click_tracking_focus(&mut h, "Previous"), "Previous preview must not send Focus to detached window");
    let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("Find closed early on Previous") };
    assert_eq!(search.selected, 9);
    let detached_focused = h.state().views.hosts[&detached_host].focused;
    assert_eq!(h.state().views.view(detached_focused).unwrap().schematic.selection.symbols, BTreeSet::from([hits[9].object_id.clone()]));
    assert_main_peer_untouched(h.state());

    let row4 = format!("{}:{}", hits[4].sheet, hits[4].object_id);
    assert!(!click_tracking_focus(&mut h, &row4), "row click preview must not send Focus to detached window");
    let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("Find closed early on row click") };
    assert_eq!(search.selected, 4);
    let detached_focused = h.state().views.hosts[&detached_host].focused;
    assert_eq!(h.state().views.view(detached_focused).unwrap().target(), Some(DocumentTarget::Sheet(sheets[1])));
    assert_eq!(h.state().views.view(detached_focused).unwrap().schematic.selection.symbols, BTreeSet::from([hits[4].object_id.clone()]));
    assert_main_peer_untouched(h.state());

    // Refocus query with Ctrl+F, step with ArrowDown to hit 5, then press Enter to activate & focus detached.
    assert!(!step_tracking_focus(&mut h, Key::F, Modifiers::COMMAND));
    assert!(!step_tracking_focus(&mut h, Key::ArrowDown, Modifiers::NONE), "ArrowDown preview must not send Focus to detached window");
    let Dialog::SchematicSearch(search) = &h.state().dialog else { panic!("Find closed early on ArrowDown") };
    assert_eq!(search.selected, 5);

    assert!(step_tracking_focus(&mut h, Key::Enter, Modifiers::NONE), "Enter activation must transfer native Focus to the detached window");
    assert!(matches!(h.state().dialog, Dialog::None), "Enter activation must dismiss Find");
    let detached_focused = h.state().views.hosts[&detached_host].focused;
    assert_eq!(h.state().views.view(detached_focused).unwrap().target(), Some(DocumentTarget::Sheet(sheets[1])));
    assert_eq!(h.state().views.view(detached_focused).unwrap().schematic.selection.symbols, BTreeSet::from([hits[5].object_id.clone()]));
    assert_main_peer_untouched(h.state());

    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), history);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_bytes);
}

/// Pressing Ctrl+F on Home with an auxiliary active pane never opens a broken auxiliary-sourced
/// modal that immediately fails with a false "project or pane changed" status message: when only
/// an auxiliary pane exists it cleanly declines to open Find; when a non-auxiliary project pane
/// sits beside it on the main host, Find targets that non-auxiliary pane and jumps cleanly.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ctrl_f_on_home_with_auxiliary_active_view_never_reports_stale_pane() {
    use pcbcraft_chrome::workspace::Placement;

    let (app, sheets, expected_10k) = twelve_10k_across_three_sheets();
    let before = app.session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let revision = app.session.revision();
    let history = app.session.inspect();

    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    let ctx = h.ctx.clone();
    h.run();

    // 1. Single pane switched to Parts Library (Placement::Here), then Home -> Ctrl+F declines cleanly.
    h.state_mut().open_library_workspace(&ctx);
    h.run();
    assert!(h.state().views.active.auxiliary());
    h.state_mut().show_home();
    h.run();
    assert!(h.state().home);
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "Find must not open without a non-auxiliary pane");
    assert!(h.state().home, "Home must remain visible");
    assert!(h.state().message.is_none(), "must not emit false stale-pane status: {:?}", h.state().message);

    // 2. Single pane switched to 3D Render (Placement::Here), then Home -> Ctrl+F declines cleanly.
    h.state_mut().place_render(&ctx, Placement::Here).unwrap();
    h.run();
    assert!(h.state().views.active.render.is_some());
    assert!(h.state().views.active.auxiliary());
    h.state_mut().show_home();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().home);
    assert!(h.state().message.is_none(), "must not emit false stale-pane status: {:?}", h.state().message);

    // 3. Main host split with Schematic + 3D Render (Placement::Beside) where the auxiliary 3D
    //    Render pane is active, then Home -> Ctrl+F targets the non-auxiliary schematic pane.
    h.state_mut().enter_workspace(&ctx, "schematic", Placement::Here).unwrap();
    h.run();
    assert!(!h.state().views.active.auxiliary());
    let schematic_pane = h.state().views.active.id();
    h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
    h.run();
    let render_pane = h.state().views.active.id();
    assert_ne!(render_pane, schematic_pane);
    assert!(h.state().views.active.auxiliary());

    h.state_mut().show_home();
    h.run();
    assert!(h.state().home);
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::SchematicSearch(_)), "Find must open using the non-auxiliary peer");
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert!(h.state().home, "opening Find keeps Home until navigation");

    h.event(egui::Event::Text(r#"value = "10k" and sheet = "Signals""#.into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert!(!h.state().home, "successful jump from Home must leave Home");
    assert!(!h.state().views.active.auxiliary());
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(sheets[2])));
    assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([expected_10k[8].id.clone()]));
    assert!(h.state().views.view(render_pane).is_some_and(|view| view.render.is_some()), "auxiliary peer pane stays intact");

    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), history);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_bytes);
}

/// Jumping from Find or revealing via live MCP clears any previously selected bus item and
/// inspection-only target so keyboard actions, status bar, and `editor.inspect` reflect only the
/// searched target.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn search_jump_and_live_reveal_clear_selected_bus_and_inspection() {
    use pcbcraft_engine::board::correspondence::{Source, TerminalTarget};
    use pcbcraft_engine::buses::{self, Direction};

    let (mut app, sheets, expected_10k) = twelve_10k_across_three_sheets();
    app.home = false;
    let g = pcbcraft_engine::schematic::GRID_NM;
    let rev = app.session.revision();
    let entry_params = json!({"sheet":sheets[0].id(),"x_nm":-40 * g,"y_nm":-20 * g,"direction":"up_right","expected_revision":rev});
    app.session.apply(buses::PLACE_ENTRY, &entry_params).unwrap();
    let rev = app.session.revision();
    let note_params = json!({"sheet":sheets[0].id(),"text":"bus clear note","x_nm":5 * g,"y_nm":-20 * g,"expected_revision":rev});
    app.session.apply(pcbcraft_engine::sheet_text::ADD, &note_params).unwrap();
    let sheet0 = app.session.project().unwrap().for_sheet(sheets[0]).unwrap();
    let bus_entry_id = sheet0.bus_entries()[0].id;
    let bus_item = crate::bus::Item::Entry(bus_entry_id);
    let target_symbol = &expected_10k[0];
    let target_terminal = sheet0.symbols().iter().find(|symbol| symbol.id() == target_symbol.id).unwrap().terminals()[0];
    let pin_source = Source::Terminal(TerminalTarget { sheet: sheets[0], terminal: target_terminal });

    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let ctx = h.ctx.clone();
    let view_id = h.state().views.active.id();
    h.state_mut().set_selection_filters(view_id, &json!({"pins":true})).unwrap();
    h.run();

    let live = |app: &mut PcbApp, command: &str, params: Value| {
        pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app, ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":command,"params":params}}),
        )
    };
    let inspect_editor = |app: &mut PcbApp| {
        pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app, ctx: &ctx }, &json!({"method":"editor.inspect","params":{}}))
            .unwrap()
    };

    let seed_bus_and_inspection = |h: &mut Harness<'_, PcbApp>| {
        h.state_mut().views.active.schematic.selection = bus_item.selection();
        h.state_mut().select_inspection(view_id, vec![pin_source], "add").unwrap();
        h.run();
        assert_eq!(h.state().views.active.schematic.selected_bus(), Some(bus_item));
        assert_eq!(h.state().views.active.inspection, vec![pin_source]);
    };

    // 1. Live MCP `view.reveal_schematic_object` clears `selected_bus` and `inspection` without editing.
    let before = h.state().session.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let revision = h.state().session.revision();
    let history = h.state().session.inspect();
    let report = live(h.state_mut(), SEARCH, json!({"query":r#"value = "10k" and sheet = "Main""#,"mode":"query"})).unwrap();
    let symbol_hit = report["hits"].as_array().unwrap().iter().find(|hit| hit["object_id"] == target_symbol.id).unwrap();
    let symbol_uuid = symbol_hit["uuid"].as_str().unwrap().to_owned();

    seed_bus_and_inspection(&mut h);
    let reveal_object = json!({"view":view_id.0.to_string(),"uuid":symbol_uuid,"expected_revision":revision.to_string()});
    live(h.state_mut(), "view.reveal_schematic_object", reveal_object).unwrap();
    h.run();
    assert!(h.state().views.active.schematic.selection.bus_entries.is_empty());
    assert!(h.state().views.active.inspection.is_empty());
    assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([target_symbol.id.clone()]));
    let inspected = inspect_editor(h.state_mut());
    assert!(inspected["views"].as_array().unwrap().iter().find(|v| v["id"] == view_id.0).unwrap()["selected_bus"].is_null());

    // 2. Live MCP `view.reveal_schematic_note` clears `selected_bus` and `inspection` without editing.
    let note_report = live(h.state_mut(), SEARCH, json!({"query":"bus clear note"})).unwrap();
    let note_hit = &note_report["hits"][0];
    let note_id = note_hit["object_id"].as_str().unwrap().to_owned();
    seed_bus_and_inspection(&mut h);
    live(
        h.state_mut(),
        "view.reveal_schematic_note",
        json!({
            "view": view_id.0.to_string(),
            "project": note_report["project"],
            "sheet": note_hit["sheet"],
            "object_id": note_id,
            "expected_revision": revision.to_string(),
        }),
    )
    .unwrap();
    h.run();
    assert!(h.state().views.active.schematic.selection.bus_entries.is_empty());
    assert!(h.state().views.active.inspection.is_empty());
    assert_eq!(h.state().views.active.schematic.selection.texts, BTreeSet::from([note_id]));
    let inspected = inspect_editor(h.state_mut());
    assert!(inspected["views"].as_array().unwrap().iter().find(|v| v["id"] == view_id.0).unwrap()["selected_bus"].is_null());

    // 3. GUI Find (`Ctrl+F` -> Enter) clears `selected_bus` and `inspection` without editing,
    //    and a subsequent `R` acts on the revealed symbol rather than rotating the stale bus entry.
    seed_bus_and_inspection(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::SchematicSearch(_)));
    h.event(egui::Event::Text(r#"value = "10k" and sheet = "Main""#.into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.active.schematic.selection.bus_entries.is_empty());
    assert!(h.state().views.active.inspection.is_empty());
    assert_eq!(h.state().views.active.schematic.selection.symbols, BTreeSet::from([target_symbol.id.clone()]));
    let inspected = inspect_editor(h.state_mut());
    assert!(inspected["views"].as_array().unwrap().iter().find(|v| v["id"] == view_id.0).unwrap()["selected_bus"].is_null());

    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), history);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_bytes);

    let sheet_before = h.state().session.project().unwrap().for_sheet(sheets[0]).unwrap();
    let turns_before = sheet_before.symbols().iter().find(|symbol| symbol.id() == target_symbol.id).unwrap().turns();
    h.key_press(Key::R);
    h.run();
    let sheet_after = h.state().session.project().unwrap().for_sheet(sheets[0]).unwrap();
    assert_eq!(sheet_after.bus_entries()[0].direction, Direction::UpRight, "stale bus entry must not be rotated");
    let turns_after = sheet_after.symbols().iter().find(|symbol| symbol.id() == target_symbol.id).unwrap().turns();
    assert_ne!(turns_after, turns_before, "revealed symbol must receive the Rotate key");
}
