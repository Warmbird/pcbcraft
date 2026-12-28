use super::{assembly_export::live_click, *};
use pcbcraft_engine::{PLACE_SYMBOL, no_connect, persistence::encode_documents};

/// Original multi-pin connector exercises several unused terminals at desktop and compact sizes.
fn editor(width: f32, dark: bool) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.preferences.theme = if dark { crate::ThemeChoice::Dark } else { crate::ThemeChoice::Light };
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    app.run(PLACE_SYMBOL, &json!({"definition":"header-4","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_size(egui::vec2(width, 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Resolve each click from the current real canvas camera rather than assuming screen geometry.
fn pin(h: &Harness<'_, PcbApp>, index: usize) -> egui::Pos2 {
    let p = h.state().session.project().unwrap();
    let canvas = h.get_by_label("Schematic canvas").rect();
    h.state().views.active.camera.screen(p.symbols()[0].pins()[index], canvas)
}

/// Q and the shared context menu edit one logical pin, with real marks, no-op and history behavior.
#[test]
fn no_connect_pin_actions_and_history_work_in_both_themes_and_widths() {
    for (width, dark) in [(1400., true), (1400., false), (700., true), (700., false)] {
        let mut h = editor(width, dark);
        for index in 0..3 {
            let at = pin(&h, index);
            h.hover_at(at);
            h.key_press(Key::Q);
            h.run();
            h.get_by_label(&format!("No connect J1 pin {}", index + 1));
        }
        let marked = h.state().session.snapshot().unwrap();
        assert_eq!(marked.check_no_connects(h.state().session.revision()).markers.len(), 3);
        let revision = h.state().session.revision();
        let at = pin(&h, 0);
        h.hover_at(at);
        h.key_press(Key::Q);
        h.run();
        assert_eq!(h.state().session.revision(), revision);
        assert!(Arc::ptr_eq(&marked, &h.state().session.snapshot().unwrap()));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
        click(&mut h, "Delete");
        assert!(h.query_by_label("No connect J1 pin 1").is_none());
        h.get_by_label("No connect J1 pin 2");
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        h.get_by_label("No connect J1 pin 1");
        h.state_mut().run("edit.redo", &json!({}));
        h.run();
        assert!(h.query_by_label("No connect J1 pin 1").is_none());
    }
}

/// Explicit marking cannot create free flags; cancelling leaves exact project bytes and history.
#[test]
fn no_connect_tool_cancel_and_empty_space_are_inert() {
    let mut h = editor(1400., true);
    let before = h.state().session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    click(&mut h, "Mark unused pins or wire ends (Q)");
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::NoConnect { .. })));
    let canvas = h.get_by_label("Schematic canvas").rect();
    click_canvas_at(&mut h, canvas.right_bottom() - egui::vec2(30., 30.));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// The repeated ribbon tool authors visible marks on actual pin clicks, then remains armed
/// for the next pin. The Q shortcut must not be required to finish the toolbar interaction.
#[test]
fn no_connect_ribbon_tool_marks_clicked_pins_repeatedly() {
    for (width, dark) in [(1400., true), (700., false)] {
        let mut h = editor(width, dark);
        click(&mut h, "Mark unused pins or wire ends (Q)");
        for index in 0..3 {
            let at = pin(&h, index);
            click_canvas_at(&mut h, at);
            assert!(h.state().message.is_none(), "{:?}", h.state().message);
            h.get_by_label(&format!("No connect J1 pin {}", index + 1));
            assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::NoConnect { .. })));
            h.hover_at(at);
            h.run();
            assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
        }
        assert_eq!(h.state().session.project().unwrap().check_no_connects(h.state().session.revision()).total_markers, 3);
    }
}

/// The no-connect glyph replaces the system arrow with its cross centered on the click point,
/// including exact pin snaps. Moving or canceling it leaves the authored document untouched.
#[test]
fn no_connect_tool_shows_a_cursor_before_finding_a_pin() {
    let mut h = editor(1400., true);
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Mark unused pins or wire ends (Q)");
    let canvas = h.get_by_label("Schematic canvas").rect();
    let terminal = pin(&h, 0);
    for (pointer, target) in [
        (canvas.center() + egui::vec2(100., 80.), canvas.center() + egui::vec2(100., 80.)),
        (canvas.right_bottom() - egui::vec2(10., 10.), canvas.right_bottom() - egui::vec2(10., 10.)),
        (terminal + egui::vec2(3., 2.), terminal),
    ] {
        h.hover_at(pointer);
        h.run();
        let lines = h
            .output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke }
                    if stroke.color == Tokens::drawing().accent && points.iter().all(|point| point.distance(pointer) < 90.) =>
                {
                    Some(*points)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), 2, "the armed cursor is a cross centered on its attachment point");
        let bounds = lines.iter().fold(egui::Rect::NOTHING, |bounds, points| bounds.union(egui::Rect::from_two_pos(points[0], points[1])));
        assert!(bounds.width() >= 32. && bounds.height() >= 32., "the cursor must remain legible");
        let diagonals = lines.iter().filter(|points| (points[1].x - points[0].x).abs() > 1. && (points[1].y - points[0].y).abs() > 1.);
        assert_eq!(diagonals.clone().count(), 2);
        for points in diagonals {
            assert!(points[0].lerp(points[1], 0.5).distance(target) < 0.1, "the cross must mark the click point");
        }
        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    }
    h.hover_at(canvas.center() + egui::vec2(100., 80.));
    h.key_press(Key::Escape);
    h.run();
    assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.project().unwrap().check_no_connects(h.state().session.revision()).total_markers, 0);
}

/// Read-only report navigation and deliberate removal use stable addresses, and a stale
/// captured view action cannot mark a changed document.
#[test]
fn no_connect_report_and_stale_actions_keep_revision_authority() {
    let mut h = editor(1400., true);
    let at = pin(&h, 0);
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().run_erc(&ctx);
    finish_erc(&mut h);
    h.get_by_label("Electrical rules check");
    click(&mut h, "Show J1 pin 1");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let source = h.state().views.active.input(&h.state().session).unwrap();
    let p = h.state().session.project().unwrap();
    let target = p.no_connect_target(p.symbols()[0].terminals()[1]).unwrap();
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    let changed = h.state().session.snapshot().unwrap();
    h.state_mut().view_click(source, Click::NoConnect(target.into(), true));
    h.run();
    assert!(Arc::ptr_eq(&changed, &h.state().session.snapshot().unwrap()));
    let report = h.state_mut().session.execute(no_connect::CHECK, &json!({})).unwrap();
    assert_eq!(report["no_connect_check"]["markers"].as_array().unwrap().len(), 1);
}

/// Mark geometry follows a real Grab/rotate preview, and cancelling restores both the drawn
/// endpoint and exact authored bytes without creating an extra marker transform record.
#[test]
fn no_connect_marks_follow_cancelled_grab_and_rotation_preview() {
    let mut h = editor(1400., true);
    let at = pin(&h, 0);
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let marker = h.get_by_label("No connect J1 pin 1").rect().center();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let center = h.state().views.active.camera.screen(before.symbols()[0].position, canvas);
    h.hover_at(center);
    h.key_press(Key::G);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Move { .. })));
    h.hover_at(center + egui::vec2(100., 60.));
    h.key_press(Key::R);
    h.run();
    assert_ne!(h.get_by_label("No connect J1 pin 1").rect().center(), marker);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.get_by_label("No connect J1 pin 1").rect().center(), marker);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// Real X/Y shortcuts carry the drawn cross to the same logical pin at every quarter turn;
/// Undo/Redo restores the mark position, and Q can still pick the mirrored pin without edits.
#[test]
fn no_connect_marks_follow_mirror_shortcuts_and_remain_pickable() {
    for turn in 0..4 {
        for key in [Key::X, Key::Y] {
            let mut h = editor(1400., true);
            let symbol = h.state().session.project().unwrap().symbols()[0].id();
            let revision = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"rotation":turn*90,"expected_revision":revision}));
            h.run();
            h.hover_at(pin(&h, 0));
            h.key_press(Key::Q);
            h.run();
            let before = h.state().session.snapshot().unwrap();
            let terminal = before.symbols()[0].terminals()[0];
            let target = before.no_connect_target(terminal).unwrap();
            let marker = h.get_by_label("No connect J1 pin 1").rect().center();
            let canvas = h.get_by_label("Schematic canvas").rect();
            let center = h.state().views.active.camera.screen(before.symbols()[0].position, canvas);
            h.hover_at(center);
            h.key_press(key);
            h.run();
            assert!(h.state().message.is_none(), "{:?}", h.state().message);
            assert!(h.state().session.project().unwrap().symbols()[0].is_mirrored());
            let mirrored = h.get_by_label("No connect J1 pin 1").rect().center();
            assert!(mirrored.distance(pin(&h, 0)) < 0.1);
            let report = h.state().session.project().unwrap().check_no_connects(h.state().session.revision());
            assert_eq!(report.markers[0].target, target);

            h.state_mut().run("edit.undo", &json!({}));
            h.run();
            assert_eq!(h.get_by_label("No connect J1 pin 1").rect().center(), marker);
            h.state_mut().run("edit.redo", &json!({}));
            h.run();
            assert_eq!(h.get_by_label("No connect J1 pin 1").rect().center(), mirrored);
            let snapshot = h.state().session.snapshot().unwrap();
            let revision = h.state().session.revision();
            h.hover_at(pin(&h, 0));
            h.key_press(Key::Q);
            h.run();
            assert_eq!(h.state().session.revision(), revision);
            assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
        }
    }
}

/// A supply pin repeated on separate sheets has one logical conflict color. Bare repeated
/// appearances stay normal; wiring either appearance colors both crosses as errors.
#[test]
fn no_connect_shared_terminal_color_matches_the_report_on_every_sheet() {
    let mut h = editor(1400., true);
    h.state_mut().run("project.new", &json!({}));
    h.state_mut().run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"units","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    let definition = h.state().session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let revision = h.state().session.revision();
    h.state_mut().place_catalog_symbol(&definition, json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let first = h.state().session.project().unwrap().symbols()[0].clone();
    let root = h.state().session.project().unwrap().sheet_target();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_UNIT,
        &json!({"sheet":second.id(),"component":first.component_id(),"unit":"b","x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    let revision = h.state().session.revision();
    h.state_mut().run(no_connect::SET, &json!({"target":{"part":first.component_id(),"terminal":"3"},"marked":true,"expected_revision":revision}));
    for connected in [false, true] {
        if connected {
            let revision = h.state().session.revision();
            h.state_mut()
                .run(no_connect::SET, &json!({"target":{"part":first.component_id(),"terminal":"3"},"marked":false,"expected_revision":revision}));
            let p = h.state().session.project().unwrap().for_sheet(second).unwrap();
            let terminal = p.symbols()[0].terminals().into_iter().find(|pin| pin.number() == "3").unwrap();
            let at = p.terminal_position(terminal).unwrap();
            let revision = h.state().session.revision();
            h.state_mut().run(
                pcbcraft_engine::DRAW_WIRE,
                &json!({"sheet":second.id(),"from":terminal.inspect(),"to":{"x_nm":at.x_nm+12_700_000,"y_nm":at.y_nm},"bends":[],"expected_revision":revision}),
            );
            let revision = h.state().session.revision();
            h.state_mut()
                .run(no_connect::SET, &json!({"target":{"part":first.component_id(),"terminal":"3"},"marked":true,"expected_revision":revision}));
        }
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        for sheet in [root, second] {
            let app = h.state_mut();
            app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(sheet), &app.session);
            h.run();
            let center = h.get_by_label("No connect U1 pin 3").rect().center();
            let expected = if connected { Tokens::get().error } else { Tokens::get().schematic_no_connect };
            let crosses = h
                .output()
                .shapes
                .iter()
                .filter(|shape| {
                    matches!(&shape.shape, egui::Shape::LineSegment { points, stroke }
                    if stroke.width == 2. && stroke.color == expected && points[0].lerp(points[1], 0.5).distance(center) < 0.1)
                })
                .count();
            assert_eq!(crosses, 2, "connected={connected}, sheet={sheet:?}");
            let report = h.state().session.project().unwrap().check_no_connects(h.state().session.revision());
            assert_eq!(report.markers[0].issues.contains(&"no_connect_connected"), connected);
        }
    }
}

/// Clicking the visible pin lead snaps to its terminal at every mirrored/rotated pose, rather
/// than requiring a click on an invisible six-point target at the end of the lead.
#[test]
fn no_connect_clicks_the_drawn_pin_lead_at_every_pose() {
    use pcbcraft_engine::schematic::{Point, place};
    for turn in 0..4 {
        for mirrored in [false, true] {
            let mut h = editor(1400., true);
            h.state_mut().browser.open = false;
            let symbol = h.state().session.project().unwrap().symbols()[0].id();
            let revision = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"rotation":turn*90,"expected_revision":revision}));
            if mirrored {
                let revision = h.state().session.revision();
                h.state_mut().run(pcbcraft_engine::MIRROR_SYMBOL, &json!({"symbol":symbol,"axis":"horizontal","expected_revision":revision}));
            }
            h.run();
            click(&mut h, "Mark unused pins or wire ends (Q)");
            let p = h.state().session.project().unwrap();
            let symbol = &p.symbols()[0];
            let lead = &symbol.unit_definition().pins()[0];
            let end = lead.appearance.as_ref().unwrap().end(lead.offset);
            let (x_nm, y_nm) = place(
                lead.offset.x_nm + 3 * (end.x_nm - lead.offset.x_nm) / 4,
                lead.offset.y_nm + 3 * (end.y_nm - lead.offset.y_nm) / 4,
                symbol.turns(),
                symbol.is_mirrored(),
            );
            let canvas = h.get_by_label("Schematic canvas").rect();
            let point = h.state().views.active.camera.screen(Point { x_nm: symbol.position.x_nm + x_nm, y_nm: symbol.position.y_nm + y_nm }, canvas);
            assert!(point.distance(pin(&h, 0)) > 12.);
            click_canvas_at(&mut h, point);
            assert!(h.state().message.is_none(), "{:?}", h.state().message);
            h.get_by_label("No connect J1 pin 1");
            let report = h.state().session.project().unwrap().check_no_connects(h.state().session.revision());
            assert_eq!(report.total_markers, 1);
            assert_eq!(report.markers[0].target.terminal, "1");
        }
    }
}

/// The toolbar and Q both mark a real open wire end. Report navigation/removal share the same
/// address, while an interior click gets feedback instead of silently doing nothing.
#[test]
fn no_connect_wire_end_placement_report_and_removal_work() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    for (width, dark) in [(1400., true), (700., false)] {
        let mut h = editor(width, dark);
        h.state_mut().browser.open = false;
        let p = h.state().session.project().unwrap();
        let terminal = p.symbols()[0].terminals()[1];
        let at = Point { x_nm: -13 * GRID_NM, y_nm: -GRID_NM };
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":terminal.inspect(),"to":at,"bends":[],"expected_revision":revision}));
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let graph = before.inspect_schematic()["netlist"].clone();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let end = h.state().views.active.camera.screen(at, canvas);
        click(&mut h, "Mark unused pins or wire ends (Q)");
        click_canvas_at(&mut h, end + egui::vec2(5., 3.));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        h.get_by_label("No connect wire end");
        let report = h.state().session.project().unwrap().check_no_connects(h.state().session.revision());
        assert_eq!(report.wire_markers.len(), 1);
        assert!(report.wire_findings.is_empty());
        assert_eq!(report.wire_markers[0].appearance.at, at);
        assert_eq!(h.state().session.project().unwrap().inspect_schematic()["netlist"], graph);
        h.key_press(Key::Escape);
        h.run();
        let ctx = h.ctx.clone();
        h.state_mut().run_erc(&ctx);
        finish_erc(&mut h);
        click(&mut h, "Show wire end");
        assert!(h.state().views.active.schematic.selection.single_wire().is_some());
        h.state_mut().run_erc(&ctx);
        finish_erc(&mut h);
        click(&mut h, "Remove marker");
        assert!(h.query_by_label("No connect wire end").is_none());
        let current = h.get_by_label("Schematic canvas").rect();
        let end = h.state().views.active.camera.screen(at, current);
        h.hover_at(end);
        h.key_press(Key::Q);
        h.run();
        h.get_by_label("No connect wire end");
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert!(h.query_by_label("No connect wire end").is_none());
        click(&mut h, "Mark unused pins or wire ends (Q)");
        let p = h.state().session.project().unwrap();
        let midpoint = Point { x_nm: -9 * GRID_NM, y_nm: -GRID_NM };
        let current = h.get_by_label("Schematic canvas").rect();
        let middle = h.state().views.active.camera.screen(midpoint, current);
        let revision = h.state().session.revision();
        let snapshot = Arc::new(p.clone());
        click_canvas_at(&mut h, middle);
        assert!(h.state().message.as_ref().is_some_and(|message| message.contains("open wire end")));
        assert_eq!(h.state().session.revision(), revision);
        assert_same_content(&snapshot, &h.state().session.snapshot().unwrap());
    }
}

/// A marker placed by GUI input survives the native Save and Open completion paths, with
/// byte-identical repeat saves and a restored navigable ERC intent record.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn no_connect_wire_end_survives_native_save_and_reopen() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    let mut h = editor(1400., true);
    h.state_mut().browser.open = false;
    let pin = h.state().session.project().unwrap().symbols()[0].terminals()[1];
    let at = Point { x_nm: -13 * GRID_NM, y_nm: -GRID_NM };
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":pin.inspect(),"to":at,"bends":[],"expected_revision":revision}));
    h.run();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let end = h.state().views.active.camera.screen(at, canvas);
    click(&mut h, "Mark unused pins or wire ends (Q)");
    click_canvas_at(&mut h, end);
    h.key_press(Key::Escape);
    h.run();
    h.get_by_label("No connect wire end");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("intentional-termination");
    h.state_mut().files.use_stand_in();
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run();
    assert!(h.state().files.stand_in_waiting());
    h.state_mut().files.finish_stand_in(path.clone());
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let docs = pcbcraft_storage::load(&path).unwrap();
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run();
    h.state_mut().files.finish_stand_in(path.clone());
    h.run();
    assert_eq!(pcbcraft_storage::load(&path).unwrap(), docs);
    let revision = h.state().session.revision();
    h.state_mut().files.open_path_for_test(&path, revision);
    h.run();
    h.get_by_label("No connect wire end");
    let report = h.state().session.project().unwrap().check_no_connects(h.state().session.revision());
    assert_eq!(report.wire_markers.len(), 1);
    assert!(report.wire_findings.is_empty());
    assert_eq!(report.wire_markers[0].appearance.at, at);
}

/// Use actual pointer modifiers for additive/toggle selection without borrowing a tool's input.
fn marker_click(h: &mut Harness<'_, PcbApp>, at: egui::Pos2, modifiers: Modifiers) {
    h.hover_at(at);
    h.run();
    h.event(egui::Event::ModifiersChanged(modifiers));
    for pressed in [true, false] {
        h.event(egui::Event::PointerMoved(at));
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers });
        if pressed {
            h.run_steps(1);
        } else {
            h.run();
        }
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

/// Clicking an X takes precedence over starting a wire. Delete/Backspace remove only selected
/// intent; modifier selection, Undo/Redo and the dedicated filter all preserve the owners.
#[test]
fn no_connect_select_and_delete_preserves_pins_and_wires() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    for (width, dark) in [(1400., true), (700., false)] {
        let mut h = editor(width, dark);
        h.state_mut().browser.open = false;
        for index in 0..2 {
            let at = pin(&h, index);
            h.hover_at(at);
            h.key_press(Key::Q);
            h.run();
        }
        let terminal = h.state().session.project().unwrap().symbols()[0].terminals()[2];
        let end = Point { x_nm: -13 * GRID_NM, y_nm: GRID_NM };
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":terminal.inspect(),"to":end,"bends":[],"expected_revision":revision}));
        h.run();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let wire_at = h.state().views.active.camera.screen(end, canvas);
        h.hover_at(wire_at);
        h.key_press(Key::Q);
        h.run();
        let before = h.state().session.snapshot().unwrap();
        assert_eq!(before.check_no_connects(0).total_markers, 3, "fixture markers={:?}", before.check_no_connects(0));
        let docs = encode_documents(before.clone()).unwrap();
        let revision = h.state().session.revision();
        let at = pin(&h, 0);
        assert!(crate::no_connect::marker_at(&before, &h.state().views.active.camera, canvas, at).is_some(), "missing geometric hit at {at:?}");
        marker_click(&mut h, at, Modifiers::NONE);
        assert_eq!(
            h.state().views.active.schematic.selection.no_connects.len(),
            1,
            "selection={:?},tool={:?},filter={},message={:?}",
            h.state().views.active.schematic.selection,
            h.state().views.active.schematic.tool,
            h.state().views.active.filters.no_connects,
            h.state().message
        );
        assert!(h.state().views.active.schematic.selection.symbols.is_empty());
        assert!(h.state().views.active.schematic.selection.wires.is_empty());
        assert!(h.state().views.active.schematic.selected_leg.is_none());
        assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::None, "a selectable X must not show the wiring cursor");
        assert!(h.state().views.active.schematic.tool.is_none(), "clicking X must not start a wire");
        assert_eq!(h.state().session.revision(), revision);
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().session.project().unwrap().check_no_connects(0).total_markers, 2);
        assert_eq!(h.state().session.project().unwrap().wires(), before.wires());
        assert_eq!(h.state().session.project().unwrap().symbols(), before.symbols());
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs);
        let at = pin(&h, 0);
        marker_click(&mut h, at, Modifiers::NONE);
        let at = pin(&h, 1);
        marker_click(&mut h, at, Modifiers::SHIFT);
        assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 2);
        let at = pin(&h, 0);
        marker_click(&mut h, at, Modifiers::CTRL);
        assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 1);
        marker_click(&mut h, wire_at, Modifiers::SHIFT);
        assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 2);
        h.key_press(Key::Backspace);
        h.run();
        let after = h.state().session.snapshot().unwrap();
        assert_eq!(after.check_no_connects(0).total_markers, 1);
        assert_eq!(after.symbols(), before.symbols());
        assert_eq!(after.wires(), before.wires());
        assert_eq!(after.inspect_schematic()["netlist"], before.inspect_schematic()["netlist"]);
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        let id = h.state().views.active.id();
        h.state_mut().set_selection_filters(id, &json!({"symbols":false,"wires":false})).unwrap();
        h.run();
        let at = pin(&h, 0);
        marker_click(&mut h, at, Modifiers::NONE);
        assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 1);
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().session.project().unwrap().check_no_connects(0).total_markers, 2);
        assert_eq!(h.state().session.project().unwrap().symbols(), before.symbols());
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        let at = pin(&h, 0);
        marker_click(&mut h, at, Modifiers::NONE);
        h.state_mut().set_selection_filters(id, &json!({"no_connects":false})).unwrap();
        h.run();
        assert!(h.state().views.active.schematic.selection.no_connects.is_empty());
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().session.project().unwrap().check_no_connects(0).total_markers, 3);
        assert_eq!(h.state().session.project().unwrap().wires(), before.wires());
    }
}

/// A containment marquee can select only the mark, and Select All includes marks as distinct
/// objects. Marker selection and its filter never mutate the document.
#[test]
fn no_connect_marquee_and_select_all_include_markers() {
    let mut h = editor(1400., true);
    h.state_mut().browser.open = false;
    let at = pin(&h, 0);
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let at = pin(&h, 0);
    let (from, to) = (at - egui::vec2(10., 9.), at + egui::vec2(10., 9.));
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
    h.run();
    h.event(egui::Event::PointerMoved(to));
    h.run();
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
    assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 1);
    assert!(h.state().views.active.schematic.selection.symbols.is_empty());
    h.key_press(Key::Delete);
    h.run();
    assert!(h.query_by_label("No connect J1 pin 1").is_none());
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    h.state_mut().select_all_schematic();
    h.run();
    assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 1);
    assert_eq!(h.state().views.active.schematic.selection.symbols.len(), 1);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Explicit wiring is blocked at marked pins and wire ends in either direction. The draft
/// remains available after a rejected destination; removing the X allows the same route.
#[test]
fn no_connect_marks_block_explicit_wiring_until_removed() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    for wire_end in [false, true] {
        let mut h = editor(1400., true);
        h.state_mut().browser.open = false;
        let mut target_at = pin(&h, 0);
        if wire_end {
            let terminal = h.state().session.project().unwrap().symbols()[0].terminals()[0];
            let end = Point { x_nm: -13 * GRID_NM, y_nm: -3 * GRID_NM };
            let revision = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":terminal.inspect(),"to":end,"bends":[],"expected_revision":revision}));
            h.run();
            target_at = h.state().views.active.camera.screen(end, h.get_by_label("Schematic canvas").rect());
        }
        h.hover_at(target_at);
        h.key_press(Key::Q);
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        // W only arms the tool; clicking a marked endpoint must not capture it as a source.
        h.hover_at(target_at);
        h.key_press(Key::W);
        h.run();
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
        assert!(h.state().message.is_none());
        click_canvas_at(&mut h, target_at);
        assert!(h.state().message.as_ref().is_some_and(|m| m.contains("Remove the no-connect")));
        assert_eq!(h.state().session.revision(), revision);
        h.key_press(Key::Escape);
        h.run();
        let from = pin(&h, 1);
        h.hover_at(from);
        h.key_press(Key::W);
        h.run();
        click_canvas_at(&mut h, from);
        h.hover_at(target_at + egui::vec2(0., -10.));
        h.run_steps(1);
        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::NotAllowed);
        click_canvas_at(&mut h, target_at);
        assert!(h.state().message.as_ref().is_some_and(|m| m.contains("Remove the no-connect")));
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(_), .. })));
        assert_same_content(&before, &h.state().session.snapshot().unwrap());
        h.key_press(Key::Escape);
        h.run();
        h.key_press(Key::Escape);
        h.run();
        marker_click(&mut h, target_at, Modifiers::NONE);
        h.key_press(Key::Delete);
        h.run();
        let from = pin(&h, 1);
        h.hover_at(from);
        h.key_press(Key::W);
        h.run();
        click_canvas_at(&mut h, from);
        click_canvas_at(&mut h, target_at);
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        assert_eq!(h.state().session.project().unwrap().wires().len(), before.wires().len() + 1);
    }
}

/// Approach from outside the X's narrow ink hit area, checking each first frame and clicking
/// without a settled hover. Neither the magnetic preview nor an automatic wire may appear.
#[test]
fn no_connect_hover_approach_and_fast_click_do_not_start_wires() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    for (width, dark) in [(1400., true), (700., false)] {
        let mut h = editor(width, dark);
        h.state_mut().browser.open = false;
        let at = pin(&h, 0);
        h.hover_at(at);
        h.key_press(Key::Q);
        h.run();
        let terminal = h.state().session.project().unwrap().symbols()[0].terminals()[2];
        let end = Point { x_nm: -13 * GRID_NM, y_nm: GRID_NM };
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":terminal.inspect(),"to":end,"bends":[],"expected_revision":revision}));
        h.run();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let wire_at = h.state().views.active.camera.screen(end, canvas);
        h.hover_at(wire_at);
        h.key_press(Key::Q);
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        let docs = encode_documents(before.clone()).unwrap();
        for center in [pin(&h, 0), wire_at] {
            for offset in
                [egui::vec2(0., -13.), egui::vec2(12., 0.), egui::vec2(-12., 0.), egui::vec2(-9., -9.), egui::vec2(9., -9.), egui::Vec2::ZERO]
            {
                let point = center + offset;
                h.hover_at(point);
                h.run_steps(1);
                assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::None, "hover offset={offset:?}");
                assert!(
                    !h.output().shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Circle(circle)
                    if (circle.radius-pcbcraft_chrome::theme::WIRE_CURSOR_TARGET_RADIUS).abs()<0.01
                    && circle.center.distance(center)<0.01 && circle.stroke.color==Tokens::get().schematic_wire)),
                    "connection ring at offset={offset:?}"
                );
                // Move back out, then press at the new location immediately: no settled frame.
                h.hover_at(canvas.center() + egui::vec2(150., 100.));
                h.run();
                h.drag_at(point);
                h.run_steps(1);
                h.drop_at(point);
                h.run();
                assert!(h.state().views.active.schematic.tool.is_none(), "fast click offset={offset:?}: {:?}", h.state().views.active.schematic.tool);
                assert_eq!(h.state().session.revision(), revision);
                assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs);
            }
        }
        let id = h.state().views.active.id();
        h.state_mut().set_selection_filters(id, &json!({"no_connects":false})).unwrap();
        h.run();
        let point = pin(&h, 0) + egui::vec2(0., -13.);
        click_canvas_at(&mut h, point);
        assert!(h.state().views.active.schematic.tool.is_none(), "hiding marker selection must not enable accidental wiring");
        assert_eq!(h.state().session.revision(), revision);
    }
}

/// Begin a physical marker drag with a held primary button, preserving its click offset.
fn start_marker_drag(h: &mut Harness<'_, PcbApp>, from: egui::Pos2, to: egui::Pos2) {
    h.hover_at(from);
    h.run();
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(egui::Event::PointerMoved(from.lerp(to, 0.5)));
    h.run_steps(1);
    h.event(egui::Event::PointerMoved(to));
    h.run_steps(1);
}

/// Release without PointerGone so the existing endpoint tool can resolve the final destination.
fn release_marker_drag(h: &mut Harness<'_, PcbApp>, at: egui::Pos2) {
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
}

/// The selected wire-end X stretches its attached route through the junction tool, retaining
/// identity and selection. Preview/cancel are read-only; commit, reopen and Undo retain intent.
#[test]
fn no_connect_wire_end_drag_moves_wire_and_keeps_marker_selected() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    for (width, dark) in [(1400., true), (700., false)] {
        let mut h = editor(width, dark);
        h.state_mut().browser.open = false;
        let pin0 = h.state().session.project().unwrap().symbols()[0].terminals()[0];
        let (end, to) = (Point { x_nm: -13 * GRID_NM, y_nm: 5 * GRID_NM }, Point { x_nm: -18 * GRID_NM, y_nm: 9 * GRID_NM });
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::DRAW_WIRE,
            &json!({"from":pin0.inspect(),"to":end,"bends":[{"x_nm":end.x_nm,"y_nm":-3*GRID_NM}],"expected_revision":revision}),
        );
        h.run();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let at = h.state().views.active.camera.screen(end, canvas);
        h.hover_at(at);
        h.key_press(Key::Q);
        h.run();
        marker_click(&mut h, at, Modifiers::NONE);
        let before = h.state().session.snapshot().unwrap();
        let docs = encode_documents(before.clone()).unwrap();
        let target = before.check_no_connects(0).wire_markers[0].target.clone();
        let screen = h.state().views.active.camera.screen(to, canvas);
        start_marker_drag(&mut h, at + egui::vec2(3., 3.), screen + egui::vec2(3., 3.));
        assert!(matches!(h.state().views.active.schematic.tool,Some(Tool::Reshape{ref drag,..}) if drag.marker.as_ref()==Some(&target)));
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        assert!(h.get_by_label("No connect wire end").rect().center().distance(screen) < 1.);
        release_marker_drag(&mut h, screen + egui::vec2(3., 3.));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let moved = h.state().session.snapshot().unwrap();
        assert_eq!(moved.check_no_connects(0).wire_markers[0].appearance.at, to);
        assert_eq!(moved.check_no_connects(0).wire_markers[0].target, target);
        assert_ne!(moved.wire_path(&moved.wires()[0]), before.wire_path(&before.wires()[0]));
        assert_eq!(moved.inspect_schematic()["netlist"], before.inspect_schematic()["netlist"]);
        assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 1);
        assert!(h.state().views.active.schematic.selection.wires.is_empty());
        let moved_docs = encode_documents(moved.clone()).unwrap();
        assert_eq!(encode_documents(pcbcraft_engine::persistence::decode_documents(&moved_docs).unwrap()).unwrap(), moved_docs);
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs);
        h.state_mut().run("edit.redo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), moved_docs);
        // Cancel a second drag, then reject a connection drop onto an unmarked pin.
        let cancel = screen + egui::vec2(-35., 25.);
        start_marker_drag(&mut h, screen, cancel);
        h.key_press(Key::Escape);
        h.run();
        release_marker_drag(&mut h, cancel);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), moved_docs);
        let destination = pin(&h, 1);
        start_marker_drag(&mut h, screen, destination);
        release_marker_drag(&mut h, destination);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), moved_docs);
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().session.project().unwrap().check_no_connects(0).total_markers, 0);
        assert_eq!(h.state().session.project().unwrap().wires(), moved.wires());
    }
}

/// Immediate Q placement, duplicate Q and Capture activation clear prior owner/segment
/// selection and counterpart highlights, so Delete cannot act on a previously selected item.
#[test]
fn no_connect_activation_clears_previous_selection_and_peer_highlights() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    let mut h = editor(1400., true);
    h.state_mut().browser.open = false;
    let terminal = h.state().session.project().unwrap().symbols()[0].terminals()[1];
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::DRAW_WIRE,
        &json!({"from":terminal.inspect(),"to":{"x_nm":-13*GRID_NM,"y_nm":-GRID_NM},"bends":[],"expected_revision":revision}),
    );
    h.run();
    click(&mut h, "View");
    click(&mut h, "Split editor views");
    let source = h.state().views.active.id();
    let peer = h.state().views.hosts.values().flat_map(|host| host.layout.views()).find(|id| *id != source).unwrap();
    let p = h.state().session.snapshot().unwrap();
    let wire = p.wires()[0].id();
    let midpoint = Point { x_nm: -8 * GRID_NM, y_nm: -GRID_NM };
    let leg = schematic_canvas::LegTarget::at_model(&p, &wire, midpoint, h.state().session.revision()).unwrap();
    h.state_mut().select_leg(leg.clone());
    h.run();
    assert!(!h.state().views.highlight_for(peer, &h.state().session).is_empty());
    let canvas = h.get_by_label(&format!("Schematic canvas {}", source.0 + 1)).rect();
    let at = h.state().views.active.camera.screen(p.symbols()[0].pins()[0], canvas);
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(h.state().views.active.schematic.selected_leg.is_none());
    assert!(h.state().views.highlight_for(peer, &h.state().session).is_empty());
    let marked = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().select(Selection::one_symbol(p.symbols()[0].id()));
    h.run();
    assert!(!h.state().views.highlight_for(peer, &h.state().session).is_empty());
    let revision = h.state().session.revision();
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(h.state().views.highlight_for(peer, &h.state().session).is_empty());
    h.state_mut().select_leg(leg);
    h.run();
    click(&mut h, "Capture");
    click(&mut h, "Mark unused pins or wire ends (Q)");
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(h.state().views.active.schematic.selected_leg.is_none());
    assert!(h.state().views.highlight_for(peer, &h.state().session).is_empty());
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), marked);
}

/// Native focus loss cancels an armed marker even though that frame disables canvas input;
/// returning to the window cannot turn an ordinary click into a delayed marker placement.
#[test]
fn no_connect_focus_loss_cancels_before_disabled_input() {
    let mut h = editor(1400., true);
    h.state_mut().browser.open = false;
    h.run();
    let empty = h.get_by_label("Schematic canvas").rect().right_bottom() - egui::vec2(70., 70.);
    h.hover_at(empty);
    h.key_press(Key::Q);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::NoConnect { .. })));
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    h.event(egui::Event::WindowFocused(false));
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    h.event(egui::Event::WindowFocused(true));
    h.run();
    let at = pin(&h, 0);
    click_canvas_at(&mut h, at);
    assert_eq!(h.state().session.project().unwrap().check_no_connects(revision).total_markers, 0);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
}

/// Show on a finding from another sheet moves the whole editor there, as the Browser does:
/// the breadcrumb and page follow the canvas, and the Browser can switch back afterwards.
#[test]
fn no_connect_show_on_another_sheet_moves_the_editor_like_the_browser() {
    use crate::editor_view::DocumentTarget;
    let painted =
        |h: &Harness<'_, PcbApp>, text: &str| h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == text));
    let mut h = editor(1400., true);
    let main = h.state().session.project().unwrap().sheet_target();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"sheet":second.id(),"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(main)));
    open_erc(&mut h);
    click(&mut h, "Show R1 pin 2");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(second)));
    assert!(!h.state().views.active.schematic.selection.is_empty());
    assert!(painted(&h, "Untitled › Second") && painted(&h, "2 / 2"));
    click(&mut h, "Main");
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(main)));
    assert!(painted(&h, "Untitled › Main") && painted(&h, "1 / 2"));
}

/// Mark J1 pin 1 with Q, leaving pins 2-4 as unconnected-pin findings.
fn marked_editor() -> Harness<'static, PcbApp> {
    let mut h = editor(1400., true);
    let at = pin(&h, 0);
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    h
}

/// Drive a report through its bounded test/browser batches until completion.
pub(super) fn finish_erc(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..512 {
        h.run();
        if !h.state().erc_jobs.busy() {
            return;
        }
    }
    assert!(!h.state().erc_jobs.busy(), "ERC fixture did not finish");
}

/// Run ERC the way a person does: Analyze, then the ERC button.
fn open_erc(h: &mut Harness<'_, PcbApp>) {
    click(h, "Analyze");
    click(h, "Run electrical rules check");
    finish_erc(h);
}

/// Copy the current sheet's placed symbols through the ordinary editor command.
fn copy_erc_symbols(session: &mut pcbcraft_engine::Session) -> String {
    let symbols = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect::<Vec<_>>();
    session
        .execute(pcbcraft_engine::clipboard::COPY, &json!({"items":{"symbols":symbols,"wires":[]},"expected_revision":session.revision()}))
        .unwrap()["clipboard"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Make a 16 by 16 tile with eight replays rather than hundreds of individual placement edits.
fn erc_symbol_tile(marked: bool) -> String {
    use pcbcraft_engine::{Session, clipboard, schematic::GRID_NM};
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    if marked {
        let part = session.project().unwrap().symbols()[0].component_id();
        session.apply(no_connect::SET, &json!({"target":{"part":part,"terminal":"1"},"marked":true,"expected_revision":session.revision()})).unwrap();
    }
    for axis in 0..2 {
        for size in [1, 2, 4, 8] {
            let text = copy_erc_symbols(&mut session);
            let step = size * 12 * GRID_NM;
            let (x, y) = if axis == 0 { (step, 0) } else { (0, step) };
            session.apply(clipboard::PASTE, &json!({"text":text,"x_nm":x,"y_nm":y,"expected_revision":session.revision()})).unwrap();
        }
    }
    copy_erc_symbols(&mut session)
}

/// A real command-created project with 256 marks on the last quarter of 1,024 placed parts.
fn large_erc_editor() -> Harness<'static, PcbApp> {
    use pcbcraft_engine::{clipboard, schematic::GRID_NM};
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let empty = erc_symbol_tile(false);
    let marked = erc_symbol_tile(true);
    let extent = 16 * 12 * GRID_NM;
    for (x, y, text) in [(0, 0, &empty), (extent, 0, &empty), (0, extent, &empty), (extent, extent, &marked)] {
        app.session.apply(clipboard::PASTE, &json!({"text":text,"x_nm":x,"y_nm":y,"expected_revision":app.session.revision()})).unwrap();
    }
    assert_eq!(app.session.project().unwrap().components().count(), 1024);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// A repaint with hundreds of offscreen late markers resolves only the visible pin rows once
/// and reuses those cached labels on unchanged frames with zero component lookups.
#[test]
fn erc_dialog_large_repaint_only_resolves_visible_pin_rows() {
    use crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS;
    let mut h = large_erc_editor();
    let before = h.state().session.snapshot().unwrap();
    h.state_mut().session.apply(pcbcraft_engine::erc::RUN, &json!({})).unwrap();
    let (report, _) = h.state().session.erc_report().unwrap();
    let pins = report.no_connect().unwrap();
    assert_eq!(pins.total_markers, 256);
    assert_eq!(pins.markers.len(), 256);
    assert!(pins.markers.iter().zip(before.components().skip(768)).all(|(marker, part)| marker.target.part == part.id()));
    let source = h.state().views.active.sheet_input(&h.state().session).unwrap();
    ERC_ROW_COMPONENT_LOOKUPS.set(0);
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();
    let first_lookups = ERC_ROW_COMPONENT_LOOKUPS.get();
    assert!((1..=32).contains(&first_lookups), "rendered a bounded visible slice, but resolved {first_lookups} pin rows");
    ERC_ROW_COMPONENT_LOOKUPS.set(0);
    h.step();
    let second_lookups = ERC_ROW_COMPONENT_LOOKUPS.get();
    assert_eq!(second_lookups, 0, "unchanged repaint reuses cached visible row labels");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Dismissing a running ERC modal via Escape or the header Close button closes the modal,
/// cancels the active run, keeps any previously completed report, and allows an immediate rerun.
#[test]
fn erc_dialog_dismissing_running_modal_closes_cancels_and_keeps_last_report() {
    let mut h = large_erc_editor();
    open_erc(&mut h);
    let (first_report, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);

    // 1. Escape while Run again is active closes the dialog, cancels the job, keeps prior report.
    click(&mut h, "Run again");
    assert!(h.state().erc_jobs.busy());
    h.get_by_label("Running electrical rules check…");
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "Escape must close the running ERC modal");
    assert!(!h.state().erc_jobs.busy(), "Escape must cancel the active ERC job");
    for _ in 0..8 {
        h.step();
    }
    let (after_escape, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    assert!(Arc::ptr_eq(&first_report, &after_escape), "Escape while running must keep the prior completed report");

    // 2. Header Close button while running closes the dialog, cancels the job, keeps prior report.
    click(&mut h, "Analyze");
    click(&mut h, "Run electrical rules check");
    assert!(h.state().erc_jobs.busy());
    h.get_by_label("Running electrical rules check…");
    click(&mut h, "Close Electrical rules check");
    assert!(matches!(h.state().dialog, Dialog::None), "header Close must close the running ERC modal");
    assert!(!h.state().erc_jobs.busy(), "header Close must cancel the active ERC job");
    for _ in 0..8 {
        h.step();
    }
    let (after_close, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    assert!(Arc::ptr_eq(&first_report, &after_close), "header Close while running must keep the prior completed report");

    // 3. A follow-up Analyze run works immediately and publishes a fresh report.
    open_erc(&mut h);
    let (fresh, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    assert!(!Arc::ptr_eq(&first_report, &fresh));
}

/// Clicking Cancel during Run again keeps the last complete report in the open dialog and leaves
/// Run again immediately enabled; editing or reopening mid-rerun preserves Stale or clears it.
#[test]
fn erc_dialog_cancel_edit_and_reopen_during_rerun_preserve_prior_report_policy() {
    let mut h = large_erc_editor();
    open_erc(&mut h);
    let (first_report, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);

    // 1. Cancel during Run again stays open on the prior completed report with Run again ready.
    click(&mut h, "Run again");
    assert!(h.state().erc_jobs.busy());
    h.get_by_label("Running electrical rules check…");
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "Cancel keeps the dialog open");
    assert!(!h.state().erc_jobs.busy(), "Cancel immediately clears busy state");
    let (kept, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    assert!(Arc::ptr_eq(&first_report, &kept));
    h.get_by_label("No-connect markers: 256 · Findings: 1792");
    assert!(!h.get_by_label("Run again").accesskit_node().is_disabled());

    // 2. Editing mid-rerun cancels the in-flight job and keeps the prior completed report as Stale.
    click(&mut h, "Run again");
    assert!(h.state().erc_jobs.busy());
    h.state_mut().run("project.rename", &json!({"name":"Edited during rerun"}));
    let renamed = h.state().session.snapshot().unwrap();
    finish_erc(&mut h);
    let (stale, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Stale);
    assert!(Arc::ptr_eq(&first_report, &stale));
    h.get_by_label("The schematic changed since this check. Run again to refresh.");

    // 3. Reopening mid-rerun cancels the in-flight job and clears the session's report.
    click(&mut h, "Run again");
    assert!(h.state().erc_jobs.busy());
    h.state_mut().session.open_snapshot(renamed);
    finish_erc(&mut h);
    assert!(h.state().session.erc_report().is_none());
    h.get_by_label("Not run");
}

/// Analyze yields control to an actual Cancel click and also revokes a result for a revised
/// or reopened copy of the same project. None of these attempts publishes partial findings.
#[test]
fn erc_dialog_large_run_can_cancel_and_discards_obsolete_sources() {
    let mut h = large_erc_editor();
    let before = h.state().session.snapshot().unwrap();
    let original_revision = h.state().session.revision();
    click(&mut h, "Analyze");
    click(&mut h, "Run electrical rules check");
    assert!(h.state().erc_jobs.busy());
    h.get_by_label("Running electrical rules check…");
    assert!(h.state().session.erc_report().is_none());
    click(&mut h, "Cancel");
    finish_erc(&mut h);
    h.get_by_label("Not run");
    assert!(h.state().session.erc_report().is_none());
    assert_eq!(h.state().session.revision(), original_revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    click(&mut h, "Run again");
    assert!(h.state().erc_jobs.busy());
    h.state_mut().run("project.rename", &json!({"name":"Changed during ERC"}));
    let renamed = h.state().session.snapshot().unwrap();
    assert!(!Arc::ptr_eq(&before, &renamed));
    finish_erc(&mut h);
    assert!(h.state().session.erc_report().is_none());
    assert!(Arc::ptr_eq(&renamed, &h.state().session.snapshot().unwrap()));

    click(&mut h, "Run again");
    assert!(h.state().erc_jobs.busy());
    h.state_mut().session.open_snapshot(renamed.clone());
    finish_erc(&mut h);
    assert!(h.state().session.erc_report().is_none());
    assert!(Arc::ptr_eq(&renamed, &h.state().session.snapshot().unwrap()));
}

/// The ERC button runs the shared read-only check and lists the session's report: findings
/// first, then intentional markers, under the rule title and the revision it ran on. Running it
/// changes no project data or revision. Close keeps the report; the button always reruns.
#[test]
fn erc_dialog_current_state_lists_the_session_report() {
    let mut h = marked_editor();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    assert!(h.state().session.erc_report().is_none());
    open_erc(&mut h);
    h.get_by_label("Electrical rules check");
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    assert_eq!(report.revision, revision);
    let check = report.no_connect().unwrap();
    assert_eq!((check.total_markers, check.total_findings), (1, 3));
    let titles = report.rules.iter().filter(|rule| rule.result.voltage_rating().is_none()).map(|rule| rule.title).collect::<Vec<_>>().join(" · ");
    h.get_by_label(&format!("Revision {revision} · {titles}"));
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert!(h.query_by_label("No problems found.").is_none());
    for pin in ["2", "3", "4", "1"] {
        h.get_by_label(&format!("Show J1 pin {pin}"));
    }
    assert_eq!(h.query_all_by_label("Remove marker").count(), 1, "only the intentional marker can be removed");
    h.get_by_label("Run again");
    h.ctx.global_style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let row_text = "J1 pin 2 · Unconnected pin";
    let row_rect = h.get_by_label(row_text).rect();
    h.hover_at(row_rect.center());
    h.run_steps(3);
    assert_eq!(
        h.output().shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == row_text)).count(),
        2,
        "hovering a finding row label shows its full tooltip"
    );
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(Arc::ptr_eq(&report, &h.state().session.erc_report().unwrap().0), "closing keeps the report in the session");
    open_erc(&mut h);
    assert!(!Arc::ptr_eq(&report, &h.state().session.erc_report().unwrap().0), "the button always runs a fresh check");
    h.get_by_label("No-connect markers: 1 · Findings: 3");
}

/// A pair of outputs is visible from Analyze without opening MCP. Editing hides the stale conflict.
#[test]
fn erc_dialog_shows_current_pin_conflicts_only() {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    for x in [0, 50_800_000] {
        app.run(PLACE_SYMBOL, &json!({"definition":"op-amp","x_nm":x,"y_nm":0,"expected_revision":app.session.revision()}));
    }
    let project = app.session.project().unwrap();
    let output = |index: usize| project.symbols()[index].terminals().into_iter().find(|pin| pin.number() == "OUT").unwrap().inspect();
    app.run(pcbcraft_engine::CONNECT_PINS, &json!({"from":output(0),"to":output(1),"expected_revision":app.session.revision()}));
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    let (ran, _) = h.state().session.erc_report().unwrap();
    let conflicts = ran.pin_conflict().unwrap();
    assert_eq!((conflicts.error_count, conflicts.warning_count), (1, 0));
    let revision = ran.revision;
    let titles = ran.rules.iter().filter(|rule| rule.result.voltage_rating().is_none()).map(|rule| rule.title).collect::<Vec<_>>().join(" · ");
    h.get_by_label(&format!("Revision {revision} · {titles}"));
    let label = format!("error · output:output · {}", conflicts.findings[0].net);
    h.get_by_label_contains(&label);
    h.get_by_label("Pin conflicts · Errors: 1 · Warnings: 0");
    assert!(h.query_by_label("No problems found.").is_none());
    let pcbcraft_engine::erc::pin_conflict::Endpoint::Pin { appearances, .. } = &conflicts.findings[0].members[0].endpoint else {
        panic!("expected an output pin");
    };
    let expected = &appearances[0];
    click(&mut h, "Show pin conflict 1");
    assert!(matches!(h.state().dialog, Dialog::None));
    let active = &h.state().views.active;
    assert_eq!(active.target(), Some(crate::editor_view::DocumentTarget::Sheet(expected.sheet)));
    assert!(active.schematic.selection.symbols.contains(&expected.symbol));
    let center = active.camera.center();
    assert!(center.x_nm.abs_diff(expected.at.x_nm) < 100 && center.y_nm.abs_diff(expected.at.y_nm) < 100);
    assert_eq!(h.state().session.revision(), revision);
    open_erc(&mut h);
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    assert!(h.query_by_label_contains(&label).is_none());
    assert!(h.query_by_label("Show pin conflict 1").is_none());
    h.get_by_label("The schematic changed since this check. Run again to refresh.");
}

/// An edit while the dialog is open makes the report stale: no finding rows, navigation or
/// removal remain, the dialog says in dim ink that the schematic changed, and Run again stays
/// the one action, as on the board DRC card.
#[test]
fn erc_dialog_stale_state_hides_findings_and_offers_rerun() {
    let mut h = marked_editor();
    open_erc(&mut h);
    let ran = h.state().session.revision();
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    assert_eq!(h.state().session.erc_report().unwrap().1, pcbcraft_engine::erc::Status::Stale);
    h.get_by_label("The schematic changed since this check. Run again to refresh.");
    h.get_by_label(&format!("Checked revision {ran} · current revision {}", h.state().session.revision()));
    for gone in ["Show J1 pin 1", "Show J1 pin 2", "Remove marker", "No-connect markers: 1 · Findings: 3"] {
        assert!(h.query_by_label(gone).is_none(), "{gone}");
    }
    assert!(!h.get_by_label("Run again").accesskit_node().is_disabled());
}

/// Run again from the stale state runs the check on the current revision through the same shared
/// command, restores the rows and navigation, and still changes no project data.
#[test]
fn erc_dialog_rerun_refreshes_the_report_on_the_current_revision() {
    let mut h = marked_editor();
    open_erc(&mut h);
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    let changed = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Run again");
    finish_erc(&mut h);
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!((report.revision, status), (revision, pcbcraft_engine::erc::Status::Current));
    assert!(Arc::ptr_eq(&changed, &h.state().session.snapshot().unwrap()));
    assert!(h.query_by_label_contains("The schematic changed").is_none());
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    h.get_by_label("Run again");
    click(&mut h, "Show J1 pin 2");
    assert!(matches!(h.state().dialog, Dialog::None), "navigation works again on the fresh report");
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(changed.symbols()[0].id().as_str()));
    open_erc(&mut h);
    h.get_by_label("Run again");
}

/// Two wired inputs produce a navigable warning even when no-connect is clear.
#[test]
fn erc_dialog_shows_undriven_warning_without_no_connect_findings() {
    check_driver_row("input", "No driver for 2 input pin(s) (warning)");
}

#[test]
fn erc_dialog_navigates_to_conflicting_outputs() {
    check_driver_row("output", "2 conflicting drivers (error)");
}

#[test]
fn erc_dialog_navigates_to_open_collectors_without_a_pull() {
    check_driver_row("open_collector", "2 open-collector/emitter pin(s) without a pull resistor (warning)");
}

/// Check Show navigation for a pair of `input` pins (undriven input), `output` pins (multiple
/// drivers) or `open_collector` pins (missing pull), using the corresponding report's net name.
fn check_driver_row(kind: &str, summary: &str) {
    use pcbcraft_engine::{CONNECT_PINS, library::sources};

    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let library = json!({"format":"pcbcraft-library/1","id":"erc-fixture","name":"ERC fixture","license":"MIT OR Apache-2.0"});
    let symbol = json!({
        "format":"pcbcraft-symbol/1","id":"input-pin","revision":1,"name":"Input pin",
        "reference_prefix":"U","default_value":"Input",
        "terminals":[{"id":"1","electrical_type":kind}],
        "units":[{"id":"main","drawing":[{"type":"circle","center_nm":[0,-1_905_000],"radius_nm":635_000}],
                 "pins":[{"terminal":"1","at_nm":[0,0]}]}]
    });
    app.run(sources::LOAD, &json!({"source":"custom","documents":{"library.json":library.to_string(),"symbols/input.json":symbol.to_string()}}));
    let definition = app.session.libraries().latest_symbol("erc-fixture", "input-pin").unwrap();
    for x_nm in [0, 12_700_000] {
        let revision = app.session.revision();
        app.place_catalog_symbol(&definition, json!({"x_nm":x_nm,"y_nm":0,"expected_revision":revision}));
    }
    let symbols = app.session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect::<Vec<_>>();
    app.run(
        CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":app.session.revision()}),
    );
    assert!(app.message.is_none(), "{:?}", app.message);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    assert_eq!(report.no_connect().unwrap().total_findings, 0);
    let expected = if kind == "output" { 2 } else { 1 };
    assert_eq!(report.total_findings, expected);
    let name = match kind {
        "input" => &report.undriven_input().unwrap().findings[0].net_name,
        "open_collector" => &report.missing_pull().unwrap().findings[0].net_name,
        _ => &report.multiply_driven().unwrap().findings[0].net_name,
    };
    h.get_by_label(&format!("No-connect markers: 0 · Findings: {expected}"));
    h.get_by_label(&format!("{name} · {summary}"));
    assert!(h.query_by_label("No problems found.").is_none());
    click(&mut h, &format!("Show {name}"));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(symbols[0].as_str()));
}

/// A schematic with nothing to report says so plainly instead of showing an empty list.
#[test]
fn erc_dialog_empty_state_says_no_problems_found() {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    h.get_by_label("No-connect markers: 0 · Findings: 0");
    h.get_by_label("No problems found.");
    let (report, _) = h.state().session.erc_report().unwrap();
    assert_eq!((report.total_findings, report.no_connect().unwrap().total_markers), (0, 0));
    assert!(h.query_by_label("Remove marker").is_none());
    h.get_by_label("Run again");
}

/// Verify the ERC dialog displays the reversed capacitor message, matches live MCP `erc.report`,
/// and selects the affected symbol when Show is clicked.
#[test]
fn capacitor_polarity_dialog_and_live_report_navigate_to_the_part() {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    app.run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"capacitor-polarized","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let symbol = &app.session.project().unwrap().symbols()[0];
    let (id, pins) = (symbol.id(), symbol.pins());
    for ((name, value), pin) in [("GND", "0"), ("VCC", "12")].into_iter().zip(pins) {
        app.run(
            pcbcraft_engine::net_labels::ADD,
            &json!({"name":name,"style":"local","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":app.session.revision()}),
        );
        let project = app.session.project().unwrap();
        let registry = project.inspect_net_registry().unwrap();
        let net = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap();
        let address = json!({"project":project.id(),"scope":registry["scope"],"net":net["id"]});
        let voltage = json!({"magnitude":{"value":value,"unit":"V"},"reference":{"kind":"earth"},"basis":"dc"});
        app.run("electrical_intent.set", &json!({"expected_revision":app.session.revision(),"version":1,"target":{"kind":"net","address":address},"intent":{"working_voltage":voltage}}));
    }
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    let (shown, _) = h.state().session.erc_report().unwrap();
    let finding = &shown.capacitor_polarity().unwrap().findings[0];
    h.get_by_label(&finding.message);
    let ctx = h.ctx.clone();
    let request = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::erc::REPORT,"params":{},"inspect":false}});
    let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
    let read = pcbcraft_mcp::live::call_editor(&mut editor, &request).unwrap();
    assert_eq!(read["erc_report"], json!(&*shown));
    click(&mut h, &format!("Show {}", finding.reference));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(id.as_str()));
}

/// Live MCP can read the revision and findings shown in the open ERC dialog without rerunning
/// the check or relaxing other modal refusals. An MCP rerun is what the dialog shows next;
/// after an MCP edit both say the report is stale. `check_no_connects` is unchanged.
#[test]
fn erc_dialog_and_live_mcp_read_the_same_report() {
    use pcbcraft_engine::erc;
    let mut h = marked_editor();
    open_erc(&mut h);
    h.get_by_label("Electrical rules check");
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)));
    let (shown, _) = h.state().session.erc_report().unwrap();
    let ctx = h.ctx.clone();
    let call = |h: &mut Harness<'static, PcbApp>, command: &str, params: Value| {
        let request = json!({"method":"engine.execute","params":{"command":command,"params":params,"inspect":false}});
        let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
        pcbcraft_mcp::live::call_editor(&mut editor, &request)
    };
    let read = call(&mut h, erc::REPORT, json!({})).unwrap();
    assert_eq!(read, json!({"revision":shown.revision,"status":"current","erc_report":serde_json::to_value(&*shown).unwrap()}));
    assert!(Arc::ptr_eq(&shown, &h.state().session.erc_report().unwrap().0), "reading never reruns");
    let check = &read["erc_report"]["rules"][0]["result"]["no_connect_check"];
    // The dialog leaves out voltage ratings while no part was compared.
    let titles = read["erc_report"]["rules"].as_array().unwrap().iter().filter(|rule| rule["rule"] != "voltage_rating");
    let titles = titles.map(|rule| rule["title"].as_str().unwrap()).collect::<Vec<_>>().join(" · ");
    h.get_by_label(&format!("Revision {} · {titles}", read["revision"]));
    h.get_by_label(&format!("No-connect markers: {} · Findings: {}", check["total_markers"], read["erc_report"]["total_findings"]));
    let findings = check["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 3);
    for (finding, pin) in findings.iter().zip(["2", "3", "4"]) {
        assert_eq!(finding["target"]["terminal"], pin);
        assert_eq!(finding["rule"], "unconnected_pin");
        h.get_by_label(&format!("J1 pin {pin} · Unconnected pin"));
    }
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)));
    for (command, params) in [
        ("project.rename", json!({"name":"Changed"})),
        ("file.save", json!({})),
        (erc::RUN, json!({})),
        (pcbcraft_engine::no_connect::CHECK, json!({})),
    ] {
        let error = call(&mut h, command, params).unwrap_err();
        assert_eq!(error.code(), "unavailable");
        assert_eq!(
            error.message(),
            format!("The Electrical rules check dialog is open in window 0; close it (`erc_report:close`) or finish it before running `{command}`"),
            "{command}: {error}"
        );
    }
    assert_eq!(h.state().session.revision(), shown.revision);
    assert!(Arc::ptr_eq(&shown, &h.state().session.erc_report().unwrap().0), "the modal still prevents a rerun");
    click(&mut h, "Close");

    let check = shown.no_connect().unwrap();
    let focused = call(&mut h, pcbcraft_engine::no_connect::CHECK, json!({})).unwrap();
    assert_eq!(focused["no_connect_check"], serde_json::to_value(check).unwrap());

    let rerun = call(&mut h, erc::RUN, json!({})).unwrap();
    let (latest, _) = h.state().session.erc_report().unwrap();
    assert!(!Arc::ptr_eq(&shown, &latest));
    assert_eq!(rerun["erc_report"], serde_json::to_value(&*latest).unwrap());
    assert_eq!(rerun["erc_report"], read["erc_report"], "same revision, same bytes");
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert!(Arc::ptr_eq(&latest, &h.state().session.erc_report().unwrap().0), "showing the dialog reads, it does not rerun");
    click(&mut h, "Close");

    let revision = h.state().session.revision();
    call(&mut h, "project.rename", json!({"name":"Changed"})).unwrap();
    let stale = call(&mut h, erc::REPORT, json!({})).unwrap();
    assert_eq!(stale, json!({"revision":h.state().session.revision(),"status":"stale","report_revision":revision,"rerun":erc::RUN}));
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();
    h.get_by_label("The schematic changed since this check. Run again to refresh.");
    h.get_by_label("Run again");
    assert!(h.query_by_label("Show J1 pin 2").is_none());

    h.state_mut().dialog = Dialog::About;
    let error = call(&mut h, erc::REPORT, json!({})).unwrap_err();
    assert_eq!(error.code(), "unavailable");
    assert_eq!(
        error.message(),
        format!("The About PCBCraft dialog is open in window 0; close it (`dialog:about:close`) or finish it before running `{}`", erc::REPORT),
        "{error}"
    );
}

/// Releasing the source view's input (focus, layout or host changes do this) at an unchanged
/// revision leaves the report current: the dialog keeps its rows and wording, as MCP does, and
/// Show still navigates with the view's new input.
#[test]
fn erc_dialog_keeps_a_current_report_when_the_view_releases_input() {
    let mut h = marked_editor();
    open_erc(&mut h);
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the ERC dialog is open") };
    let view = inspection.source.view();
    let (shown, _) = h.state().session.erc_report().unwrap();
    h.state_mut().views.view_mut(view).unwrap().release_input();
    h.run();
    assert_eq!(h.state().session.erc_report().unwrap().1, pcbcraft_engine::erc::Status::Current);
    assert!(Arc::ptr_eq(&shown, &h.state().session.erc_report().unwrap().0));
    assert!(h.query_by_label_contains("The schematic changed").is_none());
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert!(!h.get_by_label("Show J1 pin 2").accesskit_node().is_disabled());
    click(&mut h, "Show J1 pin 2");
    assert!(matches!(h.state().dialog, Dialog::None), "navigation uses the view's new input");
}

/// With no view able to take input, the dialog stays open with its report, says why actions
/// are unavailable, and disables Show, Remove marker and Run again instead of vanishing.
#[test]
fn erc_dialog_without_a_schematic_view_disables_actions_and_stays_open() {
    let mut h = marked_editor();
    open_erc(&mut h);
    let (shown, _) = h.state().session.erc_report().unwrap();
    h.state_mut().views.active.library = Some(Default::default());
    h.run();
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)));
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    h.get_by_label("Open a schematic view to navigate.");
    for disabled in ["Show J1 pin 2", "Remove marker", "Run again"] {
        assert!(h.get_by_label(disabled).accesskit_node().is_disabled(), "{disabled}");
    }
    h.get_by_label("Run again").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "a disabled Run again leaves the dialog open");
    assert!(Arc::ptr_eq(&shown, &h.state().session.erc_report().unwrap().0));
}

/// Tab moves through the finding rows in order, then Run again, Voltage ratings and Close; Escape closes the
/// dialog and keeps the session's report.
#[test]
fn erc_dialog_keyboard_focus_moves_through_rows_then_actions() {
    let mut h = marked_editor();
    open_erc(&mut h);
    let (shown, _) = h.state().session.erc_report().unwrap();
    h.get_by_label("Show J1 pin 2").focus();
    h.run();
    assert!(h.get_by_label("Show J1 pin 2").is_focused());
    let waive = "Waive…";
    for next in [waive, "Show J1 pin 3", waive, "Show J1 pin 4", waive, "Show J1 pin 1", "Remove marker", "Run again", "Voltage ratings…", "Close"]
    {
        h.key_press(Key::Tab);
        h.run();
        assert!(h.get_all_by_label(next).any(|node| node.is_focused()), "Tab reaches {next}");
    }
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(Arc::ptr_eq(&shown, &h.state().session.erc_report().unwrap().0), "Escape keeps the report");
}

/// Waive… asks for a reason and takes the finding out of the count, and the waived finding can be
/// shown or counted again. Connecting the pin makes the waiver stale. Cancel changes nothing.
#[test]
fn an_erc_finding_is_waived_with_a_reason_and_restored() {
    let mut h = marked_editor();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    open_erc(&mut h);
    let key = h.state().session.erc_report().unwrap().0.no_connect().unwrap().findings[0].key.clone();
    let waive = format!("dialog:no_connect_check:waive:{key}");
    let revision = h.state().session.revision();

    live_click(&mut h, &waive);
    h.get_by_label("J1 pin 2 · Unconnected pin");
    assert!(h.get_by_label("Waive").accesskit_node().is_disabled(), "a reason is required");
    live_click(&mut h, "dialog:waive_erc_finding:cancel");
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert_eq!(h.state().session.revision(), revision);

    live_click(&mut h, &waive);
    h.event(egui::Event::Text("Spare pin".into()));
    h.run();
    live_click(&mut h, "dialog:waive_erc_finding:waive");
    finish_erc(&mut h);
    h.get_by_label("No-connect markers: 1 · Findings: 2");
    h.get_by_label("Waived: 1 · Stale waivers: 0");
    h.get_by_label("Waived · J1 pin 2 · Unconnected pin");
    h.get_by_label("Spare pin");
    h.get_by_label("Show J1 pin 2");
    assert_eq!(h.state().session.revision(), revision + 1);

    live_click(&mut h, &format!("dialog:no_connect_check:remove_waiver:{key}"));
    finish_erc(&mut h);
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert!(h.query_by_label_contains("Waived").is_none());

    // Marking the pin ends its finding, so the waiver restored by Undo has nothing to accept.
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    click(&mut h, "Run again");
    finish_erc(&mut h);
    h.get_by_label("Waived: 1 · Stale waivers: 0");
    let target = h.state().session.erc_report().unwrap().0.waived[0].finding.clone();
    let pcbcraft_engine::erc::waivers::Finding::Pin(finding) = target else { panic!("a pin was waived") };
    let mark = json!({"target":finding.target,"marked":true,"expected_revision":h.state().session.revision()});
    h.state_mut().run(pcbcraft_engine::no_connect::SET, &mark);
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Run again");
    finish_erc(&mut h);
    h.get_by_label("Waived: 0 · Stale waivers: 1");
    h.get_by_label("Waived finding no longer found · J1 pin 2 · Unconnected pin");
    h.get_by_label("Spare pin");
}

/// A save that renames the project changes the net name of a `${PROJECTNAME}` label and drops the
/// check. An open Waive form is then refused, without an edit, instead of binding its reason to a
/// circuit that was not reviewed.
#[test]
fn a_waiver_is_refused_after_a_save_changes_net_names() {
    let mut h = marked_editor();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    let sheet = h.state().session.project().unwrap().sheet_target().id();
    let label =
        json!({"sheet":sheet,"name":"${PROJECTNAME}","style":"local","x_nm":0,"y_nm":40_000_000,"expected_revision":h.state().session.revision()});
    h.state_mut().run(pcbcraft_engine::net_labels::ADD, &label);
    assert_eq!(h.state().message, None);
    h.run();
    open_erc(&mut h);
    let key = h.state().session.erc_report().unwrap().0.no_connect().unwrap().findings[0].key.clone();
    live_click(&mut h, &format!("dialog:no_connect_check:waive:{key}"));
    h.event(egui::Event::Text("Spare pin".into()));
    h.run();

    let original = h.state().session.snapshot().unwrap();
    let saved = Arc::new(original.renamed("Saved copy").unwrap());
    assert!(h.state_mut().session.adopt_saved_name(&original, &saved));
    assert!(h.state().session.erc_report().is_none(), "the renamed label drops the check");
    let revision = h.state().session.revision();
    // The dialog behind the form redraws without the report, so publish the new handles first.
    h.run();
    live_click(&mut h, "dialog:waive_erc_finding:waive");
    assert!(h.query_by_label_contains("The check results changed since this finding was listed").is_some());
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().session.project().unwrap().erc_waivers().is_empty());
}

/// Showing the dialog before any run says "Not run" and offers Run again.
#[test]
fn erc_dialog_not_run_state_offers_run_again() {
    let mut h = marked_editor();
    assert!(h.state().session.erc_report().is_none());
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();
    h.get_by_label("Not run");
    assert!(h.query_by_label_contains("No-connect markers").is_none());
    click(&mut h, "Run again");
    finish_erc(&mut h);
    assert_eq!(h.state().session.erc_report().unwrap().1, pcbcraft_engine::erc::Status::Current);
    h.get_by_label("No-connect markers: 1 · Findings: 3");
}

/// Build a 1,000-component schematic whose first 744 parts are clean (NoConnect pins) and
/// whose last 256 parts each carry one unconnected pin finding.
fn late_target_erc_project(total_components: usize, late_findings: usize) -> Arc<pcbcraft_engine::Project> {
    use pcbcraft_engine::{
        Session,
        authoring::{Action, Item, Kind, Primitive, publishing},
        persistence::{ENTRY_POINT, decode_documents},
        schematic::{ElectricalType, GRID_NM, MAX_CENTER_NM},
    };
    const SIDE: usize = 32;
    let publish_one = |lib_name: &str, electrical: ElectricalType| {
        let item = Item::new(Kind::Symbol).unwrap();
        let mut pin_one = item.objects[&1].clone();
        let Primitive::Pin { electrical_type, .. } = &mut pin_one else { panic!("expected starter pin 1") };
        *electrical_type = electrical;
        let mut pin_two = item.objects[&3].clone();
        let Primitive::Pin { electrical_type, .. } = &mut pin_two else { panic!("expected starter pin 2") };
        *electrical_type = ElectricalType::NoConnect;
        let mut editor = pcbcraft_engine::authoring::Session::new(item, false).unwrap();
        editor.execute(0, Action::ReplaceMany { primitives: std::collections::BTreeMap::from([(1, pin_one), (3, pin_two)]) }).unwrap();
        let manifest = publishing::new_library(lib_name, "Synthetic ERC fixture", "MIT OR Apache-2.0").unwrap();
        let published = publishing::prepare_copy(editor.snapshot(), &manifest).unwrap();
        let item = published.item().clone();
        let mut library = published.documents().clone();
        library.insert("library.json".into(), manifest);
        (item, library)
    };
    let (clean_item, clean_lib) = publish_one("erc-fixture-clean", ElectricalType::NoConnect);
    let (open_item, open_lib) = publish_one("erc-fixture-open", ElectricalType::Passive);
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    for (source, library, item, x_nm) in [("erc-fixture-clean", clean_lib, &clean_item, 0), ("erc-fixture-open", open_lib, &open_item, 10 * GRID_NM)]
    {
        session.execute("library.load_source", &json!({"source":source,"documents":library})).unwrap();
        let symbol = session.libraries().symbol(&item.library, &item.id, item.revision).unwrap();
        let digest = pcbcraft_engine::library::sources::symbol_digest(&symbol).unwrap();
        session
            .apply(
                PLACE_SYMBOL,
                &json!({"library":item.library,"definition":item.id,"definition_revision":item.revision,"definition_digest":digest,"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let mut docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    let path = entry["sheets"][0]["file"].as_str().unwrap().to_owned();
    let mut sheet: Value = serde_json::from_slice(&docs[&path]).unwrap();
    let clean_comp = entry["components"][0].clone();
    let open_comp = entry["components"][1].clone();
    let clean_sym = sheet["symbols"][0].clone();
    let open_sym = sheet["symbols"][1].clone();
    let prefix = clean_comp["reference"].as_str().unwrap().trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
    let clean_count = total_components - late_findings;
    let mut components = Vec::with_capacity(total_components);
    let mut symbols = Vec::with_capacity(total_components);
    for index in 0..total_components {
        let component_id = 2 * index + 1;
        let (base_comp, base_sym) = if index < clean_count { (&clean_comp, &clean_sym) } else { (&open_comp, &open_sym) };
        let mut part = base_comp.clone();
        part["id"] = json!(component_id);
        part["reference_number"] = json!(index + 1);
        part["reference"] = json!(format!("{prefix}{}", index + 1));
        components.push(part);
        let mut placement = base_sym.clone();
        placement["id"] = json!(component_id + 1);
        placement["component"] = json!(component_id);
        let x = (index % SIDE) as i64 * 10 * GRID_NM;
        let y = (index / SIDE) as i64 * 10 * GRID_NM;
        assert!(x.max(y) <= MAX_CENTER_NM);
        placement["x_nm"] = json!(x);
        placement["y_nm"] = json!(y);
        symbols.push(placement);
    }
    entry["components"] = Value::Array(components);
    sheet["symbols"] = Value::Array(symbols);
    entry["numeric_id_high_water"] = json!(2 * total_components);
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    docs.insert(path, serde_json::to_vec(&sheet).unwrap());
    decode_documents(&docs).unwrap()
}

/// With 1,000 components and 256 findings on the last 256 components, the ERC dialog resolves
/// only the visible rows once via keyed lookup and performs zero component lookups on a second
/// unchanged frame, rebuilding visible rows once on Run again and clearing its cache when stale.
#[test]
fn erc_dialog_uses_keyed_component_lookups_once_per_report_for_late_targets() {
    let project = late_target_erc_project(1000, 256);
    assert_eq!(project.components().count(), 1000);
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.browser.open = false;
    app.home = false;
    app.session.open_snapshot(project);
    let sheet = app.session.project().unwrap().sheet_target();
    app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(sheet), &app.session);
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();

    crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.set(0);
    open_erc(&mut h);
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    let check = report.no_connect().unwrap();
    assert_eq!((check.total_markers, check.total_findings, check.findings.len()), (0, 256, 256));
    assert!(!check.truncated, "all 256 late-target findings fit without truncation");
    assert_eq!(check.findings.first().unwrap().target, no_connect::Target { part: "component-1489".into(), terminal: "1".into() });
    assert_eq!(check.findings.last().unwrap().target, no_connect::Target { part: "component-1999".into(), terminal: "1".into() });
    let snapshot = h.state().session.project().unwrap();
    assert_eq!(snapshot.component_by_id("component-1489").unwrap().reference(), "U745");
    assert_eq!(snapshot.component_by_id("component-1999").unwrap().reference(), "U1000");
    let first_lookups = crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.get();
    assert!((1..=32).contains(&first_lookups), "first report resolves only visible findings via keyed lookup, got {first_lookups}");
    h.get_by_label("No-connect markers: 0 · Findings: 256");
    h.get_by_label("Show U745 pin 1");

    crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.set(0);
    h.step();
    assert_eq!(crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.get(), 0, "an unchanged frame reuses cached rows with zero component lookups");
    h.get_by_label("Show U745 pin 1");

    crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.set(0);
    click(&mut h, "Run again");
    finish_erc(&mut h);
    let rerun_lookups = crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.get();
    assert!((1..=32).contains(&rerun_lookups), "Run again resolves visible rows once for the fresh report, got {rerun_lookups}");

    crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.set(0);
    h.step();
    assert_eq!(crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.get(), 0, "unchanged frame after Run again reuses cached rows");

    crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.set(0);
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    assert_eq!(crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.get(), 0, "stale report drops cached rows without querying components");
    h.get_by_label("The schematic changed since this check. Run again to refresh.");
    assert!(h.query_by_label("Show U745 pin 1").is_none());
}

/// The ERC dialog lists reference designator findings alongside no-connect findings, lets Show
/// navigate to the part without offering Remove marker, and clears them after renaming.
#[test]
fn erc_dialog_lists_and_navigates_reference_designator_findings() {
    let mut h = marked_editor();
    let (symbol_id, part_id, value) = {
        let project = h.state().session.project().unwrap();
        let symbol = &project.symbols()[0];
        (symbol.id(), symbol.component_id(), project.value(symbol).to_owned())
    };
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol_id,"reference":"J?","value":value,"expected_revision":revision}));
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);

    open_erc(&mut h);
    h.get_by_label("No-connect markers: 1 · Findings: 4");
    h.get_by_label(&format!("J? ({part_id}) · Unannotated reference designator"));
    assert_eq!(h.query_all_by_label("Remove marker").count(), 1, "only the intentional no-connect marker can be removed");
    click(&mut h, &format!("Show {symbol_id}"));
    assert!(matches!(h.state().dialog, Dialog::None), "Show navigates and closes the dialog");
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(symbol_id.as_str()));

    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol_id,"reference":"J1","value":value,"expected_revision":revision}));
    h.run();
    open_erc(&mut h);
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert!(h.query_by_label_contains("Unannotated reference designator").is_none());
}

#[test]
fn erc_dialog_shows_channel_identity_and_navigates_to_the_drawing() {
    let mut h = marked_editor();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().set_automation_observing(true);
    let snapshot = h.state().session().snapshot().unwrap();
    let revision = h.state().session().revision();
    let symbol = &snapshot.symbols()[0];
    let mut records = snapshot.repeat_sheet(snapshot.sheet_target(), 2).unwrap();
    let channel = records.circuit_uses.last().unwrap().id;
    let occurrence = records.sheet_occurrences.iter().find(|row| row.circuit_use == channel).unwrap().id;
    let part = records
        .component_instances
        .iter_mut()
        .find(|p| p.circuit_use == channel && format!("component-{}", p.definition) == symbol.component_id())
        .unwrap();
    part.reference = "J?".into();
    let part_id = format!("component-{}", part.id);
    let label = format!("J? ({part_id}) · Unannotated reference designator");
    let finding_key = format!("{}/{part_id}", pcbcraft_engine::erc::references::UNANNOTATED_REFERENCE);

    let mut invalid = records.clone();
    invalid.component_instances[0].id = invalid.component_instances[1].id;
    assert!(h.state_mut().set_erc_instances(Some(invalid)).is_err());

    h.state_mut().set_erc_instances(Some(records.clone())).unwrap();
    open_erc(&mut h);
    h.get_by_label(&label);
    h.get_by_label_contains(&format!("occurrence {occurrence}"));
    click(&mut h, &format!("Show {}", symbol.id()));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(symbol.id().as_str()));
    assert_eq!(h.state().session().revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &h.state().session().snapshot().unwrap()));

    // Waiving the channel-only finding from the ERC dialog probes the active expansion and
    // retains the channels across the automatic rerun; removing the waiver restores it.
    open_erc(&mut h);
    live_click(&mut h, &format!("dialog:no_connect_check:waive:{finding_key}"));
    h.get_by_label(&label);
    h.event(egui::Event::Text("Channel 2 spare".into()));
    h.run();
    live_click(&mut h, "dialog:waive_erc_finding:waive");
    finish_erc(&mut h);
    h.get_by_label("Waived: 1 · Stale waivers: 0");
    h.get_by_label(&format!("Waived · {label}"));
    assert!(h.query_by_label(&label).is_none());

    live_click(&mut h, &format!("dialog:no_connect_check:remove_waiver:{finding_key}"));
    finish_erc(&mut h);
    h.get_by_label(&label);
    h.get_by_label_contains(&format!("occurrence {occurrence}"));
    assert!(h.query_by_label_contains("Waived").is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn host_set_erc_instances_feeds_live_mcp_and_retires_obsolete_jobs() {
    use pcbcraft_engine::erc;
    use std::{sync::mpsc, time::Instant};

    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    let revision = app.session().revision();
    app.run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let snapshot = app.session().snapshot().unwrap();
    let mut records = snapshot.repeat_sheet(snapshot.sheet_target(), 2).unwrap();
    records.component_instances[1].reference = "R?".into();
    let expected_part = format!("component-{}", records.component_instances[1].id);
    let expected_occ = records.sheet_occurrences.iter().find(|row| row.circuit_use == records.component_instances[1].circuit_use).unwrap().id;

    app.set_erc_instances(Some(records.clone())).unwrap();
    app.live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    let make_request = |app: &PcbApp| {
        let (reply, receive) = mpsc::sync_channel(1);
        let authority = Arc::new(crate::live_control::RequestAuthority::default());
        (
            crate::live_control::Request::for_erc_test(
                json!({"method":"engine.execute","params":{"command":erc::RUN,"params":{},"inspect":false}}),
                Instant::now() + std::time::Duration::from_secs(10),
                reply,
                app.live_control.as_ref().unwrap().current(),
                authority,
            ),
            receive,
        )
    };

    let (req, reply) = make_request(&app);
    app.start_remote_erc(&ctx, req, false);
    for _ in 0..16 {
        app.poll_erc(&ctx);
    }
    let response = reply.try_recv().unwrap();
    let finding = &response["result"]["erc_report"]["rules"][10]["result"]["reference_designators"]["findings"][0];
    assert_eq!(finding["parts"], json!([expected_part]));
    assert_eq!(finding["appearances"][0]["occurrence"], expected_occ.to_string());
    assert!(Arc::ptr_eq(&snapshot, &app.session().snapshot().unwrap()));

    // Changing host ERC instances while a live ERC request is active retires the obsolete job.
    let (in_flight, reply) = make_request(&app);
    app.start_remote_erc(&ctx, in_flight, false);
    assert!(app.erc_jobs.busy());
    app.set_erc_instances(None).unwrap();
    assert!(!app.erc_jobs.busy());
    assert_eq!(reply.try_recv().unwrap()["code"], "stale_revision");
}

/// A grouped report must expose the non-first R1 claimant's own sheet and symbol, without
/// adding a finding, editing the document, or turning either reference location into a marker.
#[test]
fn erc_dialog_shows_the_second_duplicate_claimant_on_its_sheet() {
    use crate::editor_view::DocumentTarget;
    use pcbcraft_engine::erc::{self, references};

    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    let main = app.session.project().unwrap().sheet_target();
    let revision = app.session.revision();
    app.run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = app.session.project().unwrap().sheets().nth(1).unwrap().target;
    for sheet in [main, second] {
        let revision = app.session.revision();
        app.run(PLACE_SYMBOL, &json!({"sheet":sheet.id(),"definition":"resistor","x_nm":25_400_000,"y_nm":12_700_000,"expected_revision":revision}));
        assert!(app.message.is_none(), "{:?}", app.message);
    }
    let snapshot = app.session.snapshot().unwrap();
    let revision = app.session.revision();
    let before = app.session.inspect();
    let appearances = [main, second].map(|sheet| {
        let project = snapshot.for_sheet(sheet).unwrap();
        let symbol = &project.symbols()[0];
        references::Appearance {
            part: symbol.component_id(),
            sheet,
            occurrence: None,
            symbol: symbol.id(),
            unit: symbol.unit_id().to_owned(),
            at: symbol.position,
        }
    });
    let parts = appearances.iter().map(|at| at.part.clone()).collect::<Vec<_>>();
    let [first, later] = appearances.clone();
    assert_ne!(first.part, later.part);
    // Native edits and loads refuse duplicate designators. Supply the typed finding that the
    // engine's duplicate fixture exercises, using real command-created navigation addresses.
    let mut report = erc::run(&snapshot, revision);
    let rule = report.rules.iter_mut().find(|rule| rule.rule == erc::REFERENCE_DESIGNATORS.id).unwrap();
    let erc::RuleResult::ReferenceDesignators(references) = &mut rule.result else { panic!("reference report expected") };
    assert_eq!(references.total_findings, 0);
    references.findings.push(references::Finding {
        key: format!("duplicate_reference/R1/{}", parts.join(",")),
        rule: references::DUPLICATE_REFERENCE,
        severity: "error",
        reference: "R1".into(),
        parts,
        appearances: appearances.into(),
    });
    references.total_findings = 1;
    rule.total_findings = 1;
    report.total_findings += 1;
    let expected_total = report.total_findings;
    let report = Arc::new(report);
    let source = app.views.active.input(&app.session).unwrap();
    app.dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(
        move |ui, app: &mut PcbApp| {
            if let Dialog::NoConnects(inspection) = std::mem::replace(&mut app.dialog, Dialog::None) {
                app.show_erc_report(ui.ctx(), inspection, Some((&report, erc::Status::Current)));
            }
        },
        app,
    );
    h.run();
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(main)));
    h.get_by_label(&format!("No-connect markers: 0 · Findings: {expected_total}"));
    h.get_by_label("R1 (2 parts) · Duplicate reference designator");
    for (sheet, at) in [("Main", &first), ("Second", &later)] {
        h.get_by_label(&format!("{sheet} · unit {} · {} / {}", at.unit, at.part, at.symbol));
        h.get_by_label(&format!("Show {}", at.symbol));
        h.get_by_label(&format!("Claimant: {}", at.part));
    }
    assert!(h.query_by_label("Remove marker").is_none());
    click(&mut h, &format!("Show {}", later.symbol));
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(second)));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(later.symbol.as_str()));
    #[cfg(not(target_arch = "wasm32"))]
    {
        let center = h.state().views.active.camera.center();
        assert!(center.x_nm.abs_diff(later.at.x_nm) < 100 && center.y_nm.abs_diff(later.at.y_nm) < 100, "{center:?}");
    }
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), before);
}

/// The real Analyze action also exposes later units of one unannotated part on other sheets.
#[test]
fn erc_dialog_shows_the_second_unit_of_an_unannotated_part() {
    use crate::editor_view::DocumentTarget;

    let mut h = editor(1400., true);
    h.state_mut().run("project.new", &json!({}));
    h.state_mut().run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"units","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    let definition = h.state().session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let revision = h.state().session.revision();
    h.state_mut().place_catalog_symbol(&definition, json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let first = h.state().session.project().unwrap().symbols()[0].clone();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_UNIT,
        &json!({"sheet":second.id(),"component":first.component_id(),"unit":"b","x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::SET_SYMBOL_FIELDS,
        &json!({"symbol":first.id(),"reference":"U?","value":"dual-amplifier","expected_revision":revision}),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let snapshot = h.state().session.snapshot().unwrap();
    let second_symbol = snapshot.for_sheet(second).unwrap().symbols()[0].id();
    open_erc(&mut h);
    let (report, _) = h.state().session.erc_report().unwrap();
    let references = report.reference_designators().unwrap();
    assert_eq!(references.total_findings, 1);
    assert_eq!(references.findings[0].appearances.len(), 2);
    h.get_by_label(&format!("Second · unit b · {} / {second_symbol}", first.component_id()));
    assert!(h.query_by_label("Remove marker").is_none());
    click(&mut h, &format!("Show {second_symbol}"));
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(second)));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(second_symbol.as_str()));
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// Starting ERC from the ribbon (`run_erc`) or from `Run again` after dialog geometry is cached
/// must immediately schedule a repaint on the launch frame and keep scheduling repaints while the
/// running modal is displayed (covering reactive desktop and wasm32 loops even when `poll_erc`
/// already ran idle earlier in the frame).
#[test]
fn erc_dialog_run_and_rerun_schedule_repaints_while_running() {
    use std::time::Duration;

    let click_single_step = |h: &mut Harness<'_, PcbApp>, label: &str| {
        let at = h.get_by_label(label).rect().center();
        h.hover_at(at);
        h.run();
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.input_mut().events.extend([button(true), button(false)]);
        h.step();
    };

    let mut h = large_erc_editor();
    // Run once and close so the `erc_report` window geometry is already cached in `egui::Memory`.
    open_erc(&mut h);
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));

    // 1. Analyze -> Run electrical rules check runs after `poll_erc` already ran idle this frame.
    click(&mut h, "Analyze");
    click_single_step(&mut h, "Run electrical rules check");
    assert!(h.state().erc_jobs.busy(), "ribbon Analyze -> ERC must start an active ERC job");
    assert_eq!(
        h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        Duration::ZERO,
        "run_erc must schedule an immediate repaint on the launch frame"
    );
    h.step();
    h.get_by_label("Running electrical rules check…");
    assert!(
        h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay <= Duration::from_millis(8),
        "running ERC modal must keep scheduling repaints while active"
    );
    finish_erc(&mut h);
    assert_eq!(h.state().session.erc_report().unwrap().1, pcbcraft_engine::erc::Status::Current);

    // 2. Clicking Run again also runs after `poll_erc` was idle and must schedule an immediate repaint.
    click_single_step(&mut h, "Run again");
    assert!(h.state().erc_jobs.busy(), "Run again must start an active ERC job");
    assert_eq!(
        h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        Duration::ZERO,
        "Run again must schedule an immediate repaint on the click frame"
    );
    h.step();
    h.get_by_label("Running electrical rules check…");
    assert!(
        h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay <= Duration::from_millis(8),
        "running ERC modal after Run again must keep scheduling repaints"
    );
    finish_erc(&mut h);
    assert_eq!(h.state().session.erc_report().unwrap().1, pcbcraft_engine::erc::Status::Current);

    // 3. Even when `show_erc_report` runs without `poll_erc` (e.g. wasm32 before the next frame),
    // the running branch itself schedules a repaint on every pass so progress cannot stall.
    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    app.run_erc(&ctx);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400., 900.));
    for pass in 0..2 {
        let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            if let Dialog::NoConnects(inspection) = std::mem::replace(&mut app.dialog, Dialog::None) {
                app.show_erc_report(ui.ctx(), inspection, None);
            }
        });
        output.textures_delta.clear();
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay <= Duration::from_millis(8),
            "show_erc_report pass {pass} must schedule a repaint while running even without poll_erc"
        );
        assert!(matches!(app.dialog, Dialog::NoConnects(_)));
    }
}

/// Long ERC finding summaries that truncate in a narrow dialog reveal their full text on hover.
#[test]
fn erc_dialog_truncated_finding_label_shows_full_text_on_hover() {
    let mut h = editor(300., true);
    h.ctx.global_style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    let revision = h.state().session.revision();
    let long_ref = "CONNECTOR_MAIN_BOARD_HEADER_0001";
    h.state_mut()
        .run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":long_ref,"value":"Header","expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();

    let ctx = h.ctx.clone();
    h.state_mut().run_erc(&ctx);
    finish_erc(&mut h);

    let summary = format!("{long_ref} pin 1 · Unconnected pin");
    let painted_full = |h: &Harness<'_, PcbApp>| {
        h.output()
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == summary && !glyphs.galley.elided))
            .count()
    };
    let painted_truncated = |h: &Harness<'_, PcbApp>| {
        h.output()
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == summary && glyphs.galley.elided))
    };
    assert!(painted_truncated(&h), "long finding summary should truncate in the narrow dialog");
    assert_eq!(painted_full(&h), 0, "full untruncated summary is not painted before hover");

    let row_label = h.get_by_label(summary.as_str()).rect();
    h.hover_at(row_label.center());
    h.run_steps(3);
    assert_eq!(painted_full(&h), 1, "hovering the truncated finding label shows the full summary tooltip");
}

/// The ERC dialog resolves component references by keyed lookup and caches visible labels
/// for the current report snapshot: steady-state frames do not rebuild rows, edits drop the cache,
/// and Run again rebuilds it once for the new report.
#[test]
fn erc_dialog_caches_indexed_rows_across_frames_and_large_schematics() {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    for index in 0..200 {
        let revision = app.session.revision();
        app.run(
            PLACE_SYMBOL,
            &json!({"definition":"header-4","x_nm":(index % 20) * 40_000_000,"y_nm":(index / 20) * 40_000_000,"expected_revision":revision}),
        );
        assert!(app.message.is_none(), "{:?}", app.message);
    }
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the ERC dialog is open") };
    assert_eq!(inspection.row_builds, 1);
    assert!(inspection.has_cached_rows());
    h.get_by_label("No-connect markers: 0 · Findings: 800");
    h.get_by_label("J1 pin 1 · Unconnected pin");

    for _ in 0..5 {
        h.run();
    }
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the ERC dialog stays open") };
    assert_eq!(inspection.row_builds, 1, "steady-state frames reuse cached rows without rebuilding");

    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the stale ERC dialog stays open") };
    assert!(!inspection.has_cached_rows(), "a stale report drops cached rows");
    assert_eq!(inspection.row_builds, 1);

    click(&mut h, "Run again");
    finish_erc(&mut h);
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the refreshed ERC dialog stays open") };
    assert!(inspection.has_cached_rows());
    assert_eq!(inspection.row_builds, 2, "Run again rebuilds cached rows once for the fresh report");

    for _ in 0..3 {
        h.run();
    }
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the refreshed ERC dialog stays open") };
    assert_eq!(inspection.row_builds, 2);
}

/// Unmatched hierarchical label findings appear in the ERC dialog with Show navigation and no
/// Remove marker action, opening the sheet that owns the label, and clear once placed on a parent.
#[test]
fn erc_dialog_lists_hierarchy_pairing_findings_and_navigates() {
    use pcbcraft_engine::{
        hierarchy::{ADD_LABEL, PLACE_SHEET},
        sheets::CREATE_SHEET,
    };
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let main = app.session.project().unwrap().sheet_target();
    app.run(CREATE_SHEET, &json!({"name": "Sub", "expected_revision": app.session.revision()}));
    let sub = app.session.project().unwrap().sheets().find(|sheet| sheet.name == "Sub").unwrap().target;
    app.run(ADD_LABEL, &json!({"sheet": sub.id(), "name": "CLK", "direction": "input", "x_nm": 5_080_000, "y_nm": 2_540_000, "expected_revision": app.session.revision()}));
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    h.get_by_label("No-connect markers: 0 · Findings: 1");
    h.get_by_label("CLK (Sub) · Hierarchical label has no parent sheet placement");
    assert!(h.query_by_label("Remove marker").is_none());
    click(&mut h, "Show CLK (Sub)");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.target(), Some(crate::editor_view::DocumentTarget::Sheet(sub)));

    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SHEET, &json!({"sheet": main.id(), "child": sub.id(), "x_nm": 10_160_000, "y_nm": 0, "expected_revision": revision}));
    h.run();
    open_erc(&mut h);
    h.get_by_label("No-connect markers: 0 · Findings: 0");
    h.get_by_label("No problems found.");
}

/// The ERC dialog lists multi-unit consistency findings with every appearance navigable across
/// sheets, offers no marker removal for them, and leaves the project strictly unchanged.
#[test]
fn erc_dialog_lists_and_navigates_multi_unit_consistency_findings() {
    use crate::editor_view::DocumentTarget;
    use pcbcraft_engine::{PLACE_UNIT, erc, net_labels};

    let mut h = editor(1400., true);
    h.state_mut().run("project.new", &json!({}));
    h.state_mut().run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"mu-dialog","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    let definition = h.state().session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let main = h.state().session.project().unwrap().sheet_target();
    let revision = h.state().session.revision();
    h.state_mut().place_catalog_symbol(&definition, json!({"sheet":main.id(),"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let sym_a = h.state().session.project().unwrap().symbols()[0].clone();
    let part_id = sym_a.component_id();

    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut()
        .run(PLACE_UNIT, &json!({"sheet":second.id(),"component":part_id,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":revision}));
    let sym_b = h.state().session.project().unwrap().for_sheet(second).unwrap().symbols()[0].clone();

    let pin_a = h
        .state()
        .session
        .project()
        .unwrap()
        .for_sheet(main)
        .unwrap()
        .terminal_position(sym_a.terminals().into_iter().find(|t| t.number() == "3").unwrap())
        .unwrap();
    let pin_b = h
        .state()
        .session
        .project()
        .unwrap()
        .for_sheet(second)
        .unwrap()
        .terminal_position(sym_b.terminals().into_iter().find(|t| t.number() == "3").unwrap())
        .unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(
        net_labels::ADD,
        &json!({"sheet":main.id(),"name":"VCC","style":"global","x_nm":pin_a.x_nm,"y_nm":pin_a.y_nm,"expected_revision":revision}),
    );
    let revision = h.state().session.revision();
    h.state_mut().run(
        net_labels::ADD,
        &json!({"sheet":second.id(),"name":"GND","style":"global","x_nm":pin_b.x_nm,"y_nm":pin_b.y_nm,"expected_revision":revision}),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);

    let snapshot = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let before = h.state().session.inspect();
    open_erc(&mut h);
    let (report, _) = h.state().session.erc_report().unwrap();
    let mu = report.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 1);
    assert_eq!(mu.findings[0].rule, erc::multi_unit::SHARED_PIN_NET_CONFLICT);
    assert_eq!(mu.findings[0].appearances.len(), 2);

    h.get_by_label("U1 pin 3 (GND, VCC) · Shared pin wired to conflicting nets");
    h.get_by_label(&format!("Main · unit a · {part_id} / {}", sym_a.id()));
    h.get_by_label(&format!("Second · unit b · {part_id} / {}", sym_b.id()));
    h.get_by_label(&format!("Show {}", sym_a.id()));
    h.get_by_label(&format!("Show {}", sym_b.id()));
    assert!(h.query_by_label("Remove marker").is_none());

    click(&mut h, &format!("Show {}", sym_b.id()));
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(second)));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(sym_b.id().as_str()));
    #[cfg(not(target_arch = "wasm32"))]
    {
        let center = h.state().views.active.camera.center();
        assert!(center.x_nm.abs_diff(pin_b.x_nm) < 100 && center.y_nm.abs_diff(pin_b.y_nm) < 100, "{center:?}");
    }
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), before);
}

/// The ERC dialog lists an unplaced unit with its input pins and every placed appearance, lets
/// Show select and frame the part's placed unit without offering Remove marker, and clears the row
/// after placing the missing unit through the shared command while leaving the project unchanged.
#[test]
fn erc_dialog_lists_and_navigates_unplaced_unit_findings() {
    use pcbcraft_engine::PLACE_UNIT;

    let mut h = editor(1400., true);
    h.state_mut().run("project.new", &json!({}));
    h.state_mut().run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"app-erc-units","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    let definition = h.state().session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let main = h.state().session.project().unwrap().sheet_target();
    let revision = h.state().session.revision();
    h.state_mut().place_catalog_symbol(&definition, json!({"sheet":main.id(),"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let sym_a = h.state().session.project().unwrap().symbols()[0].clone();
    let part_id = sym_a.component_id();

    let snapshot = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let before = h.state().session.inspect();
    open_erc(&mut h);
    h.get_by_label("U1 unit b (pins 5) · Unit not placed");
    h.get_by_label(&format!("Main · unit a · {part_id} / {}", sym_a.id()));
    assert!(h.query_by_label("Remove marker").is_none());
    // Pan away first so the framing check proves that Show moved the view onto the part.
    let away = pcbcraft_engine::schematic::Point { x_nm: sym_a.position.x_nm + 254_000_000, y_nm: sym_a.position.y_nm + 127_000_000 };
    h.state_mut().views.active.camera.center_on(away);
    click(&mut h, &format!("Show {}", sym_a.id()));
    assert!(matches!(h.state().dialog, Dialog::None), "Show navigates and closes the dialog");
    assert_eq!(h.state().views.active.target(), Some(crate::editor_view::DocumentTarget::Sheet(main)));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(sym_a.id().as_str()));
    #[cfg(not(target_arch = "wasm32"))]
    {
        let center = h.state().views.active.camera.center();
        let at = sym_a.position;
        assert!(center.x_nm.abs_diff(at.x_nm) < 100 && center.y_nm.abs_diff(at.y_nm) < 100, "Show frames the part: {center:?}");
    }
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), before);

    // Place the missing unit on a second sheet: the unplaced-unit warning clears on rerun.
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut()
        .run(PLACE_UNIT, &json!({"sheet":second.id(),"component":part_id,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    open_erc(&mut h);
    assert_eq!(h.state().session.erc_report().unwrap().0.unit_placement().unwrap().total_findings, 0);
    assert!(h.query_by_label("U1 unit b (pins 5) · Unit not placed").is_none());
}

/// An output-only unplaced unit has no input pins to list, shows the general missing-unit label
/// with the part ID, and still navigates to select and frame the placed unit when Show is clicked.
#[test]
fn erc_dialog_lists_and_navigates_output_only_unplaced_unit_findings() {
    let mut symbol: serde_json::Value = serde_json::from_str(include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json")).unwrap();
    for terminal in symbol["terminals"].as_array_mut().unwrap() {
        if terminal["id"] == "5" {
            terminal["electrical_type"] = json!("output");
        }
    }
    let mut h = editor(1400., true);
    h.state_mut().run("project.new", &json!({}));
    h.state_mut().run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"app-erc-units-output","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":symbol.to_string(),
        }}),
    );
    let definition = h.state().session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let main = h.state().session.project().unwrap().sheet_target();
    let revision = h.state().session.revision();
    h.state_mut().place_catalog_symbol(&definition, json!({"sheet":main.id(),"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let sym_a = h.state().session.project().unwrap().symbols()[0].clone();
    let part_id = sym_a.component_id();

    open_erc(&mut h);
    h.get_by_label(&format!("U1 unit b ({part_id}) · Unit not placed"));
    h.get_by_label(&format!("Main · unit a · {part_id} / {}", sym_a.id()));
    assert!(h.query_by_label("Remove marker").is_none());
    let away = pcbcraft_engine::schematic::Point { x_nm: sym_a.position.x_nm + 254_000_000, y_nm: sym_a.position.y_nm + 127_000_000 };
    h.state_mut().views.active.camera.center_on(away);
    click(&mut h, &format!("Show {}", sym_a.id()));
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(sym_a.id().as_str()));
    #[cfg(not(target_arch = "wasm32"))]
    {
        let center = h.state().views.active.camera.center();
        let at = sym_a.position;
        assert!(center.x_nm.abs_diff(at.x_nm) < 100 && center.y_nm.abs_diff(at.y_nm) < 100, "Show frames the part: {center:?}");
    }
}

/// A grouped duplicate-unit finding lists every claimant part and every placed appearance across
/// sheets, lets Show open the second sheet, select the part's drawing and frame it there without
/// offering Remove marker, and leaves the snapshot, revision and inspection state strictly unchanged.
#[test]
fn erc_dialog_shows_and_navigates_duplicate_unit_appearances_across_sheets() {
    use crate::editor_view::DocumentTarget;
    use pcbcraft_engine::{
        PLACE_UNIT,
        erc::{self, unit_placement},
    };

    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"app-erc-dup-units","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    let definition = app.session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let main = app.session.project().unwrap().sheet_target();
    let revision = app.session.revision();
    app.run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = app.session.project().unwrap().sheets().nth(1).unwrap().target;
    // The second sheet's drawings sit away from the origin, so framing them is observable.
    for (sheet, x_nm, y_nm) in [(main, 0_i64, 0_i64), (second, 101_600_000, 25_400_000)] {
        let revision = app.session.revision();
        app.place_catalog_symbol(&definition, json!({"sheet":sheet.id(),"unit":"a","x_nm":x_nm,"y_nm":y_nm,"expected_revision":revision}));
        assert!(app.message.is_none(), "{:?}", app.message);
        let part_id = app.session.project().unwrap().for_sheet(sheet).unwrap().symbols()[0].component_id();
        let revision = app.session.revision();
        let unit_b = json!({"sheet":sheet.id(),"component":part_id,"unit":"b","x_nm":x_nm + 50_800_000,"y_nm":y_nm,"expected_revision":revision});
        app.run(PLACE_UNIT, &unit_b);
        assert!(app.message.is_none(), "{:?}", app.message);
    }
    let snapshot = app.session.snapshot().unwrap();
    let revision = app.session.revision();
    let before = app.session.inspect();
    let appearances = [main, second].map(|sheet| {
        let project = snapshot.for_sheet(sheet).unwrap();
        let symbol = project.symbols().iter().find(|symbol| symbol.unit_id() == "a").unwrap();
        unit_placement::Appearance {
            part: symbol.component_id(),
            sheet,
            occurrence: None,
            symbol: symbol.id(),
            unit: symbol.unit_id().to_owned(),
            at: symbol.position,
        }
    });
    let parts = appearances.iter().map(|at| at.part.clone()).collect::<Vec<_>>();
    let [first, later] = appearances.clone();
    assert_ne!(first.part, later.part);
    assert_ne!(first.symbol, later.symbol);
    // Native edits and loads refuse duplicate references. Supply the typed duplicate-unit finding
    // that the engine's duplicate fixture exercises, using real command-created addresses.
    let mut report = erc::run(&snapshot, revision);
    let rule = report.rules.iter_mut().find(|rule| rule.rule == erc::UNIT_PLACEMENT.id).unwrap();
    let erc::RuleResult::UnitPlacement(placement) = &mut rule.result else { panic!("unit placement report expected") };
    assert_eq!(placement.total_findings, 0);
    placement.findings.push(unit_placement::Finding {
        key: format!("duplicate_unit/{}/a", parts.join(",")),
        rule: unit_placement::DUPLICATE_UNIT,
        severity: "error",
        reference: "U1".into(),
        parts,
        unit: "a".into(),
        pins: Vec::new(),
        appearances: appearances.into(),
    });
    placement.total_findings = 1;
    placement.total_errors = 1;
    rule.total_findings = 1;
    report.total_findings += 1;
    let expected_total = report.total_findings;
    let report = Arc::new(report);
    let source = app.views.active.input(&app.session).unwrap();
    app.dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(
        move |ui, app: &mut PcbApp| {
            if let Dialog::NoConnects(inspection) = std::mem::replace(&mut app.dialog, Dialog::None) {
                app.show_erc_report(ui.ctx(), inspection, Some((&report, erc::Status::Current)));
            } else {
                app.frame(ui);
            }
        },
        app,
    );
    h.run();
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(main)));
    h.get_by_label(&format!("No-connect markers: 0 · Findings: {expected_total}"));
    h.get_by_label("U1 unit a (2 parts) · Unit placed more than once");
    for (sheet, at) in [("Main", &first), ("Second", &later)] {
        h.get_by_label(&format!("{sheet} · unit {} · {} / {}", at.unit, at.part, at.symbol));
        h.get_by_label(&format!("Show {}", at.symbol));
        h.get_by_label(&format!("Part: {}", at.part));
    }
    assert!(h.query_by_label("Remove marker").is_none());
    click(&mut h, &format!("Show {}", later.symbol));
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(second)));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(later.symbol.as_str()));
    assert_ne!(later.at, first.at, "the second drawing is away from the first sheet's view");
    #[cfg(not(target_arch = "wasm32"))]
    {
        let center = h.state().views.active.camera.center();
        let at = later.at;
        assert!(center.x_nm.abs_diff(at.x_nm) < 100 && center.y_nm.abs_diff(at.y_nm) < 100, "Show frames the part on its sheet: {center:?}");
    }
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), before);
}

/// A run whose only finding a waiver accepts says how many findings were waived instead of
/// claiming that nothing was found.
#[test]
fn erc_dialog_counts_waived_findings_instead_of_no_problems() {
    use pcbcraft_engine::{erc, hierarchy::ADD_LABEL, sheets::CREATE_SHEET};
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    app.run(CREATE_SHEET, &json!({"name": "Sub", "expected_revision": app.session.revision()}));
    let sub = app.session.project().unwrap().sheets().find(|sheet| sheet.name == "Sub").unwrap().target;
    app.run(ADD_LABEL, &json!({"sheet": sub.id(), "name": "CLK", "direction": "input", "x_nm": 5_080_000, "y_nm": 2_540_000, "expected_revision": app.session.revision()}));
    app.run(erc::RUN, &json!({}));
    let key = app.session.erc_report().unwrap().0.hierarchy_pairing().unwrap().findings[0].key.clone();
    app.run(
        erc::waivers::WAIVE,
        &json!({"finding": {"key": key}, "reason": "Driven by the test fixture", "expected_revision": app.session.revision()}),
    );
    assert_eq!(app.message, None);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    h.get_by_label("No-connect markers: 0 · Findings: 0");
    h.get_by_label("Waived: 1 · Stale waivers: 0");
    assert!(h.query_by_label("No problems found.").is_none(), "an accepted finding is still reported");
    assert_eq!(h.state().session.erc_report().unwrap().0.waived[0].reason, "Driven by the test fixture");
}

/// Unit placement findings offer Waive… in the ERC dialog, render under Waived with Show and
/// Remove waiver, and report as stale once the missing unit is placed.
#[test]
fn erc_dialog_waives_and_restores_unit_placement_findings() {
    use pcbcraft_engine::PLACE_UNIT;

    // Keep pin 5 as unit b's input while marking the other pins no_connect so the dialog shows
    // only the unit placement finding, its waived row and its stale row at the top of the list.
    let mut symbol: serde_json::Value = serde_json::from_str(include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json")).unwrap();
    for terminal in symbol["terminals"].as_array_mut().unwrap() {
        if terminal["id"] != "5" {
            terminal["electrical_type"] = json!("no_connect");
        }
    }
    let mut h = editor(1400., true);
    h.state_mut().run("project.new", &json!({}));
    h.state_mut().run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"app-erc-unit-waive","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":symbol.to_string(),
        }}),
    );
    let definition = h.state().session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let main = h.state().session.project().unwrap().sheet_target();
    let revision = h.state().session.revision();
    h.state_mut().place_catalog_symbol(&definition, json!({"sheet":main.id(),"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let sym_a = h.state().session.project().unwrap().symbols()[0].clone();
    let part_id = sym_a.component_id();

    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    open_erc(&mut h);
    let before_total = h.state().session.erc_report().unwrap().0.total_findings;
    let key = h.state().session.erc_report().unwrap().0.unit_placement().unwrap().findings[0].key.clone();
    let waive = format!("dialog:no_connect_check:waive:{key}");
    let revision = h.state().session.revision();

    live_click(&mut h, &waive);
    h.get_by_label("U1 unit b (pins 5) · Unit not placed");
    h.event(egui::Event::Text("Spare channel unused".into()));
    h.run();
    live_click(&mut h, "dialog:waive_erc_finding:waive");
    finish_erc(&mut h);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.erc_report().unwrap().0.unit_placement().unwrap().total_findings, 0);
    h.get_by_label(&format!("No-connect markers: 0 · Findings: {}", before_total - 1));
    h.get_by_label("Waived: 1 · Stale waivers: 0");
    h.get_by_label("Waived · U1 unit b (pins 5) · Unit not placed");
    h.get_by_label("Spare channel unused");
    h.get_by_label("Show U1 unit b");

    // Clicking Remove waiver restores the active unplaced-unit finding.
    live_click(&mut h, &format!("dialog:no_connect_check:remove_waiver:{key}"));
    finish_erc(&mut h);
    assert_eq!(h.state().session.erc_report().unwrap().0.unit_placement().unwrap().total_findings, 1);
    assert!(h.query_by_label_contains("Waived · U1 unit b").is_none());

    // Undo restores the waiver; placing unit b then makes it stale (not_found).
    h.state_mut().run("edit.undo", &json!({}));
    let rev = h.state().session.revision();
    h.state_mut().run(PLACE_UNIT, &json!({"sheet":main.id(),"component":part_id,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":rev}));
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Run again");
    finish_erc(&mut h);
    h.get_by_label("Waived: 0 · Stale waivers: 1");
    h.get_by_label("Waived finding no longer found · U1 unit b · Unit not placed");
}

/// The ERC dialog takes Show to the rendered title-block text and never offers marker removal.
#[test]
fn erc_dialog_navigates_unresolved_title_block_reference() {
    use pcbcraft_engine::parameters;
    let mut h = editor(1400., true);
    h.state_mut().run("project.new", &json!({}));
    let sheet = h.state().session.project().unwrap().sheet_target();
    let revision = h.state().session.revision();
    h.state_mut()
        .run(parameters::SET, &json!({"scope":"sheet","sheet":sheet.id(),"name":"Revision","value":"@project.REV","expected_revision":revision}));
    let frame = h.state().session.project().unwrap().frame().unwrap();
    let point = frame.texts.iter().find(|text| text.text == "@project.REV").unwrap().at;
    let revision = h.state().session.revision();
    h.run();
    open_erc(&mut h);
    h.get_by_label("@project.REV · Unresolved title block reference");
    assert_eq!(h.query_all_by_label("Remove marker").count(), 0);
    click(&mut h, "Show @project.REV");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
    let mut centered = h.state().views.active.camera.clone();
    centered.center_on(point);
    assert_eq!(h.state().views.active.camera.center(), centered.center());
}

/// Parameter findings offer Show (selecting and framing the first affected part) and Waive… in the
/// ERC dialog, render under Waived with Show and Remove waiver, and go stale once fixed.
#[test]
fn erc_dialog_navigates_and_waives_parameter_findings() {
    use pcbcraft_engine::{
        DRAW_WIRE, PLACE_SYMBOL, SET_SYMBOL_FIELDS, parameters,
        schematic::fields::{Field, Metadata},
    };
    let mut h = editor(1400., true);
    h.state_mut().run("project.new", &json!({}));
    let sheet = h.state().session.project().unwrap().sheet_target();
    let rev = h.state().session.revision();
    h.state_mut().run(parameters::SET, &json!({"scope":"sheet","sheet":sheet.id(),"name":"Revision","value":"@project.REV","expected_revision":rev}));

    // First verify waiving & restoring an unresolved title-block reference in the ERC dialog.
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    open_erc(&mut h);
    let key = h.state().session.erc_report().unwrap().0.parameters().unwrap().findings[0].key.clone();
    live_click(&mut h, &format!("dialog:no_connect_check:waive:{key}"));
    h.get_by_label("@project.REV · Unresolved title block reference");
    h.event(egui::Event::Text("Filled at release".into()));
    h.run();
    live_click(&mut h, "dialog:waive_erc_finding:waive");
    finish_erc(&mut h);
    assert_eq!(h.state().session.erc_report().unwrap().0.parameters().unwrap().total_findings, 0);
    h.get_by_label("Waived: 1 · Stale waivers: 0");
    h.get_by_label("Waived · @project.REV · Unresolved title block reference");
    h.get_by_label("Filled at release");
    h.get_by_label("Show @project.REV");

    live_click(&mut h, &format!("dialog:no_connect_check:remove_waiver:{key}"));
    finish_erc(&mut h);
    assert_eq!(h.state().session.erc_report().unwrap().0.parameters().unwrap().total_findings, 1);

    // Close and verify Show selects and frames the first resistor for a mixed field value type.
    click(&mut h, "Close");
    let rev = h.state().session.revision();
    h.state_mut().run(parameters::SET, &json!({"scope":"project","name":"REV","value":"A","expected_revision":rev}));
    for y_nm in [0, 25_400_000] {
        let rev = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":y_nm,"expected_revision":rev}));
    }
    let symbols: Vec<String> = h.state().session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    for (symbol, (reference, value, id)) in
        symbols.iter().zip([("R1", "tight", "2b6f0c1e-4a57-4d3e-9a51-0c8e2f7d1a01"), ("R2", "1 %", "2b6f0c1e-4a57-4d3e-9a51-0c8e2f7d1a02")])
    {
        let mut metadata = Metadata::default();
        metadata.fields.insert(id.into(), Field { name: "Tolerance".into(), value: value.into() });
        let rev = h.state().session.revision();
        h.state_mut()
            .run(SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":reference,"value":"10k","metadata":metadata,"expected_revision":rev}));
    }
    // Wire the two resistors together so no unconnected-pin rows precede the parameter finding.
    let pairs: Vec<_> = {
        let syms = h.state().session.project().unwrap().symbols();
        syms[0].terminals().into_iter().zip(syms[1].terminals()).collect()
    };
    for (from, to) in pairs {
        let rev = h.state().session.revision();
        h.state_mut().run(DRAW_WIRE, &json!({"from":from.inspect(),"to":to.inspect(),"bends":[],"expected_revision":rev}));
    }
    h.run();
    open_erc(&mut h);
    let finding = h.state().session.erc_report().unwrap().0.parameters().unwrap().findings[0].clone();
    let expected_symbol = finding.appearances[0].symbol.clone();
    let expected_point = finding.appearances[0].at;
    let first_ref = &finding.values[0].reference;
    let first_val = &finding.values[0].value;
    let second_ref = &finding.values[1].reference;
    let second_val = &finding.values[1].value;
    let label = format!("Tolerance: {first_ref} {first_val}, {second_ref} {second_val}");
    h.get_by_label(&format!("{label} · Field is a quantity on some instances and text on others"));
    click(&mut h, &format!("Show {label}"));
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.schematic.selection, Selection::one_symbol(expected_symbol));
    let mut centered = h.state().views.active.camera.clone();
    centered.center_on(expected_point);
    assert_eq!(h.state().views.active.camera.center(), centered.center());
}

/// When the detail budget elides every waived row (`waived_truncated: true` with zero active,
/// waived, and stale rows), the ERC dialog still reports the shortened waived list and never
/// prints "No problems found.", preserving exact counts and MCP truncation parity.
#[test]
fn erc_dialog_reports_shortened_waivers_even_with_zero_retained_rows() {
    use pcbcraft_engine::erc;
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    let mut report = erc::run(app.session.project().unwrap(), app.session.revision());
    assert_eq!((report.total_findings, report.waived.len(), report.stale_waivers.len(), report.waived_truncated), (0, 0, 0, false));
    report.waived_truncated = true;
    let serialized = serde_json::to_value(&report).unwrap();
    assert_eq!(serialized["total_findings"], json!(0));
    assert_eq!(serialized.get("waived"), None);
    assert_eq!(serialized.get("stale_waivers"), None);
    assert_eq!(serialized["waived_truncated"], json!(true));

    let report = Arc::new(report);
    let source = app.views.active.input(&app.session).unwrap();
    app.dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(
        move |ui, app: &mut PcbApp| {
            if let Dialog::NoConnects(inspection) = std::mem::replace(&mut app.dialog, Dialog::None) {
                app.show_erc_report(ui.ctx(), inspection, Some((&report, erc::Status::Current)));
            } else {
                app.frame(ui);
            }
        },
        app,
    );
    h.run();
    h.get_by_label("No-connect markers: 0 · Findings: 0");
    h.get_by_label("Waived: 0 (list shortened) · Stale waivers: 0");
    assert!(h.query_by_label("No problems found.").is_none(), "shortened waived list must not report no problems");
}
