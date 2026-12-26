//! The ERC report as a window beside the schematic: findings on two sheets are inspected one
//! after another without closing it, and wiring two outputs together marks them while drawing.
use super::*;
use crate::editor_view::DocumentTarget;
use pcbcraft_engine::{CONNECT_PINS, PLACE_SYMBOL, Project, SheetTarget, erc, sheets::CREATE_SHEET};

/// Place two amplifiers on a sheet, leaving their outputs apart.
fn place_pair(app: &mut PcbApp, sheet: SheetTarget) {
    for x in [0, 50_800_000] {
        let revision = app.session.revision();
        app.run(PLACE_SYMBOL, &json!({"sheet":sheet.id(),"definition":"op-amp","x_nm":x,"y_nm":0,"expected_revision":revision}));
        assert!(app.message.is_none(), "{:?}", app.message);
    }
}

/// Wire the outputs of a sheet's two amplifiers together.
fn join_outputs(app: &mut PcbApp, sheet: SheetTarget) {
    let drawing = app.session.project().unwrap().for_sheet(sheet).unwrap();
    let output = |index: usize| drawing.symbols()[index].terminals().into_iter().find(|pin| pin.number() == "OUT").unwrap().inspect();
    let revision = app.session.revision();
    app.run(CONNECT_PINS, &json!({"sheet":sheet.id(),"from":output(0),"to":output(1),"expected_revision":revision}));
    assert!(app.message.is_none(), "{:?}", app.message);
}

fn plain_app(live_erc: bool) -> PcbApp {
    let mut app = PcbApp::default();
    app.preferences.live_erc = live_erc;
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    app
}

fn show(app: PcbApp) -> Harness<'static, PcbApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

fn window(h: &Harness<'_, PcbApp>) -> egui::Rect {
    h.state().erc_report_rect().expect("the report window is open")
}

/// Drag with the primary button from one point to another. A held window edge or header keeps
/// repainting, so these frames are counted instead of run until nothing changes.
fn drag(h: &mut Harness<'_, PcbApp>, from: egui::Pos2, to: egui::Pos2) {
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run_steps(2);
    h.hover_at(to);
    h.run_steps(2);
    h.drop_at(to);
    h.run();
}

/// Turn the wheel and wait for the smooth scroll or zoom to end.
fn wheel(h: &mut Harness<'_, PcbApp>, at: egui::Pos2, unit: egui::MouseWheelUnit, y: f32) {
    h.hover_at(at);
    h.run();
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        unit,
        delta: egui::vec2(0.0, y),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    h.run_steps(16);
    h.run();
}

/// Scroll the report until the control is fully in view, as a person would, and return its rect.
fn reach(h: &mut Harness<'_, PcbApp>, label: &str) -> egui::Rect {
    let area = window(h);
    let body = egui::Rect::from_min_max(area.min + egui::vec2(0., 70.), area.max - egui::vec2(0., 110.));
    wheel(h, area.center(), egui::MouseWheelUnit::Point, 10_000.);
    for _ in 0..80 {
        if let Some(found) = h.query_by_label(label).map(|node| node.rect())
            && body.top() <= found.top()
            && found.bottom() <= body.bottom()
        {
            return found;
        }
        wheel(h, area.center(), egui::MouseWheelUnit::Point, -60.);
    }
    panic!("{label} is not in the report");
}

fn current_row(h: &Harness<'_, PcbApp>) -> (String, String) {
    let (summary, detail) = h.state().erc_report.as_ref().unwrap().current_row().expect("a current row");
    (summary.to_owned(), detail.to_owned())
}

/// Show a finding from its row and check that only the canvas moved: the report keeps its place,
/// size and scroll position. Returns the current row's text and place.
fn inspect(h: &mut Harness<'_, PcbApp>, label: &str, sheet: SheetTarget) -> (String, String) {
    let button = reach(h, label);
    let area = window(h);
    let scrolled = |h: &Harness<'_, PcbApp>| h.get_by_label_contains("Errors (").rect().top();
    let before = scrolled(h);
    same_frame_click(h, button.center());
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(sheet)), "{label}");
    assert_eq!(window(h), area, "{label} leaves the window alone");
    assert!((scrolled(h) - before).abs() < 0.5, "{label} keeps the scroll position");
    let selected = &h.state().views.active.schematic.selection.symbols;
    assert_eq!(selected.len(), 1, "{label} selects its symbol");
    current_row(h)
}

fn sheet_name(project: &Project, target: SheetTarget) -> String {
    project.sheets().find(|sheet| sheet.target == target).unwrap().name.to_owned()
}

/// Errors and warnings on two sheets are inspected in turn from one narrow report window that
/// was moved out of the way. The schematic pans and zooms beside it; an edit refuses the old
/// targets until Run again, and closing leaves the last place in view.
#[test]
fn erc_report_stays_open_while_findings_on_two_sheets_are_inspected() {
    let mut app = plain_app(false);
    app.run(CREATE_SHEET, &json!({"name":"Power","expected_revision":app.session.revision()}));
    let sheets: Vec<SheetTarget> = app.session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    assert_eq!(sheets.len(), 2);
    for &sheet in &sheets {
        place_pair(&mut app, sheet);
        join_outputs(&mut app, sheet);
    }
    let mut h = show(app);
    click(&mut h, "Analyze");
    click(&mut h, "Run electrical rules check");
    settle_erc(&mut h);

    let (ran, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    let errors = ran.total_errors();
    let warnings = ran.total_findings - errors;
    assert!(errors >= 2 && warnings >= 2, "{errors} errors, {warnings} warnings");
    h.get_by_label(&format!("Errors ({errors})"));
    h.get_by_label(&format!("Warnings ({warnings})"));
    assert!(h.query_by_label_contains("Waived (").is_none(), "empty groups are left out");

    // Narrow the window by its left edge, then move it by its header.
    let opened = window(&h);
    let edge = egui::pos2(opened.left(), opened.center().y);
    drag(&mut h, edge, edge + egui::vec2(220., 0.));
    let narrow = window(&h);
    assert!(narrow.width() < 360. && narrow.width() >= 300., "{narrow:?} from {opened:?}");
    let header = narrow.min + egui::vec2(60., 14.);
    drag(&mut h, header, header + egui::vec2(-30., 40.));
    let moved = window(&h);
    assert!((moved.min - narrow.min - egui::vec2(-30., 40.)).length() < 2., "{moved:?} from {narrow:?}");
    assert!((moved.size() - narrow.size()).length() < 2.);

    // The long conflict row wraps instead of being cut.
    let project = h.state().session.snapshot().unwrap();
    let conflicts = ran.pin_conflict().unwrap().findings.clone();
    assert_eq!(conflicts.len(), 2);
    let places: Vec<SheetTarget> = conflicts
        .iter()
        .map(|finding| match &finding.members[0].endpoint {
            erc::pin_conflict::Endpoint::Pin { appearances, .. } => appearances[0].sheet,
            other => panic!("expected an output pin, not {other:?}"),
        })
        .collect();
    assert_ne!(places[0], places[1], "one conflict on each sheet");
    reach(&mut h, "Show pin conflict 1");
    let wrapped = h.output().shapes.iter().any(|shape| {
        let egui::Shape::Text(text) = &shape.shape else { return false };
        let row = text.galley.job.text.starts_with("error") && text.galley.job.text.contains(&conflicts[0].net);
        row && !text.galley.elided && text.galley.rows.len() > 1
    });
    assert!(wrapped, "the whole conflict row is painted over several lines");

    // Warnings on both sheets, with the errors folded away.
    let errors_heading = format!("Errors ({errors})");
    let at = reach(&mut h, &errors_heading).center();
    same_frame_click(&mut h, at);
    assert!(h.query_by_label("Show pin conflict 1").is_none());
    let unused = ran.no_connect().unwrap().findings.clone();
    for &sheet in &sheets {
        let finding = unused.iter().find(|finding| finding.appearances[0].sheet == sheet).expect("an unused pin on each sheet");
        let reference = project.component_by_id(&finding.target.part).unwrap().reference();
        let terminal = &finding.target.terminal;
        let (summary, detail) = inspect(&mut h, &format!("Show {reference} pin {terminal}"), sheet);
        assert!(summary.starts_with(&format!("{reference} pin {terminal}")), "{summary}");
        for part in [reference.to_owned(), terminal.clone(), format!("Sheet {}", sheet_name(&project, sheet))] {
            assert!(detail.contains(&part), "{part} in {detail}");
        }
        assert!(h.query_by_label("Show pin conflict 1").is_none(), "Errors stays folded across jumps");
    }

    // Errors on both sheets, with the warnings folded away.
    let at = reach(&mut h, &errors_heading).center();
    same_frame_click(&mut h, at);
    let at = reach(&mut h, &format!("Warnings ({warnings})")).center();
    same_frame_click(&mut h, at);
    let folded = |h: &Harness<'_, PcbApp>| h.get_by_label_contains("Warnings (").accesskit_node().data().is_expanded() == Some(false);
    for (index, finding) in conflicts.iter().enumerate() {
        let (summary, detail) = inspect(&mut h, &format!("Show pin conflict {}", index + 1), places[index]);
        assert!(summary.contains(&finding.net), "{summary}");
        for part in [format!("Net {}", finding.net), "pin OUT".into(), format!("Sheet {}", sheet_name(&project, places[index]))] {
            assert!(detail.contains(&part), "{part} in {detail}");
        }
        assert!(folded(&h), "Warnings stays folded across jumps");
    }

    // Pan and zoom the schematic beside the window.
    let kept = current_row(&h);
    let canvas = h.get_by_label("Schematic canvas").rect();
    let free = egui::pos2(canvas.left() + 200., canvas.center().y);
    assert!(!window(&h).contains(free) && canvas.contains(free));
    let shown = h.state().views.active.camera.saved_state();
    wheel(&mut h, free, egui::MouseWheelUnit::Line, 4.);
    let zoomed = h.state().views.active.camera.saved_state();
    assert_ne!(zoomed, shown, "the wheel zooms the schematic");
    let middle = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed, modifiers: Modifiers::NONE };
    h.event(middle(free, true));
    h.run();
    h.hover_at(free + egui::vec2(60., 40.));
    h.run();
    h.event(middle(free + egui::vec2(60., 40.), false));
    h.run();
    assert_ne!(h.state().views.active.camera.saved_state(), zoomed, "the middle button pans the schematic");
    assert_eq!(current_row(&h), kept);
    assert_eq!(window(&h), moved);

    // An edit refuses the old targets at once, by button and by row.
    let last = places[1];
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"sheet":last.id(),"definition":"resistor","x_nm":0,"y_nm":50_800_000,"expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert!(h.state().erc_canvas_report().is_none(), "no marker outlives the edit");
    h.run();
    h.get_by_label("The schematic changed since this check. Run again to refresh.");
    let camera = h.state().views.active.camera.saved_state();
    let selection = h.state().views.active.schematic.selection.clone();
    let dead = reach(&mut h, "Show pin conflict 1");
    assert!(h.get_by_label("Show pin conflict 1").accesskit_node().is_disabled());
    same_frame_click(&mut h, dead.center());
    same_frame_click(&mut h, dead.center() - egui::vec2(0., 30.));
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(last)), "an outdated target is not opened");
    assert_eq!(h.state().views.active.camera.saved_state(), camera);
    assert_eq!(h.state().views.active.schematic.selection, selection);
    assert_eq!(current_row(&h), kept);

    // Run again in place: new counts, same current row, same folded group.
    let again = h.get_by_label("Run again").rect().center();
    same_frame_click(&mut h, again);
    settle_erc(&mut h);
    let (fresh, status) = h.state().session.erc_report().unwrap();
    assert_eq!((fresh.revision, status), (h.state().session.revision(), erc::Status::Current));
    assert_eq!(fresh.total_findings, ran.total_findings + 2, "the new resistor has two unused pins");
    h.get_by_label(&format!("Warnings ({})", warnings + 2));
    assert!(h.query_by_label_contains("The schematic changed").is_none());
    assert_eq!(current_row(&h), kept);
    assert!(folded(&h));
    inspect(&mut h, "Show pin conflict 1", places[0]);
    inspect(&mut h, "Show pin conflict 2", last);

    // Close at the last place.
    let camera = h.state().views.active.camera.saved_state();
    let selection = h.state().views.active.schematic.selection.clone();
    let close = h.get_by_label("Close").rect().center();
    same_frame_click(&mut h, close);
    assert!(h.state().erc_report.is_none());
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(last)));
    assert_eq!(h.state().views.active.camera.saved_state(), camera);
    assert_eq!(h.state().views.active.schematic.selection, selection);
}

/// A merged project can have two C8s. Showing the second unchecked capacitor must not put
/// the current row and its highlight on the first one, even after refreshing the report.
#[test]
fn unchecked_parts_with_duplicate_references_keep_their_own_highlight() {
    use pcbcraft_engine::persistence::{ENTRY_POINT, decode_documents, encode_documents};

    let mut app = plain_app(false);
    app.run(CREATE_SHEET, &json!({"name":"Power","expected_revision":app.session.revision()}));
    let sheets: Vec<_> = app.session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    for sheet in sheets {
        let revision = app.session.revision();
        app.run(PLACE_SYMBOL, &json!({"sheet":sheet.id(),"definition":"capacitor-polarized","x_nm":50800000,"y_nm":0,"expected_revision":revision}));
    }
    let mut docs = encode_documents(app.session.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    for part in entry["components"].as_array_mut().unwrap() {
        part["reference"] = json!("C8");
    }
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    app.session.open_snapshot(decode_documents(&docs).unwrap());
    app.views.sync(&app.session);
    let mut h = show(app);
    click(&mut h, "Analyze");
    click(&mut h, "Run electrical rules check");
    settle_erc(&mut h);
    let (report, _) = h.state().session.erc_report().unwrap();
    let parts = &report.capacitor_polarity().unwrap().not_checked;
    assert_eq!(parts.len(), 2);
    let second = &parts[1].appearances[0];
    assert_ne!(parts[0].appearances[0].sheet, second.sheet);
    let warnings = report.total_findings - report.total_errors();
    let heading = reach(&mut h, &format!("Warnings ({warnings})")).center();
    same_frame_click(&mut h, heading);
    let button = h.query_all_by_label("Show C8").nth(1).unwrap().rect();
    same_frame_click(&mut h, button.center());
    let sheet = sheet_name(h.state().session.project().unwrap(), second.sheet);
    let check = |h: &Harness<'_, PcbApp>| {
        assert_eq!(current_row(h).1, format!("Component C8 · Sheet {sheet}"));
        let view = &h.state().views.active;
        assert_eq!(view.target(), Some(DocumentTarget::Sheet(second.sheet)));
        assert_eq!(view.schematic.selection.single_symbol(), Some(second.symbol.as_str()));
        let canvas = h.get_by_label("Schematic canvas").rect();
        let center = view.camera.screen(second.at, canvas);
        assert!(canvas.contains(center) && !window(h).contains(center));
        assert!(h.output().shapes.iter().any(|shape| {
            let egui::Shape::Circle(ring) = &shape.shape else { return false };
            ring.stroke.width == 2.5 && ring.center.distance(center) < 1.
        }));
    };
    check(&h);
    click(&mut h, "Run again");
    settle_erc(&mut h);
    check(&h);
}

/// Wiring two outputs together marks both on the canvas without a command or an open report,
/// and Undo removes the marks.
#[test]
fn joining_two_outputs_marks_them_live_until_undo() {
    let mut app = plain_app(true);
    let sheet = app.session.project().unwrap().sheet_target();
    place_pair(&mut app, sheet);
    let mut h = show(app);
    settle_erc(&mut h);
    let marks = |h: &Harness<'_, PcbApp>| h.query_all_by_label_contains("· Connection types conflict · ").count();
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Current);
    assert_eq!(marks(&h), 0);

    join_outputs(h.state_mut(), sheet);
    h.run();
    settle_erc(&mut h);
    assert!(h.state().erc_report.is_none(), "no report was asked for");
    assert_eq!(marks(&h), 2, "one mark on each output");

    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    settle_erc(&mut h);
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Current);
    assert_eq!(marks(&h), 0, "Undo removes the marks");
}
