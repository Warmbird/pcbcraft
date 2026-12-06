//! The full ERC run as a background snapshot job: starting it returns at once, Escape or
//! Close cancels it, an edit during the run discards it, and a finished run equals the shared
//! command's report.
use super::*;
use pcbcraft_engine::erc;

/// A schematic of `parts` resistors on a grid, each with one pin wired to an open end, built
/// through the shared commands: two findings per part. Manual mode keeps `live_erc` off so
/// tests can verify Not-run, Escape cancel and overtaken-run discard without automatic reruns.
fn large_editor(parts: usize) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.preferences.live_erc = false;
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    for i in 0..parts {
        let (x, y) = ((i % 20) as i64 * 25_400_000, (i / 20) as i64 * 25_400_000);
        app.run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":y,"expected_revision":app.session.revision()}));
        let pin = app.session.project().unwrap().symbols()[i].terminals()[0];
        let at = app.session.project().unwrap().terminal_position(pin).unwrap();
        let to = json!({"x_nm":at.x_nm - 5_080_000,"y_nm":at.y_nm});
        app.run(pcbcraft_engine::DRAW_WIRE, &json!({"from":pin.inspect(),"to":to,"bends":[],"expected_revision":app.session.revision()}));
        assert!(app.message.is_none(), "{:?}", app.message);
    }
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// On a 300-part schematic, Analyze → ERC returns before any rule runs and the dialog says
/// which revision is being checked. Escape stops the run and leaves no report; a rerun that an
/// edit overtakes is discarded instead of published; a run left alone publishes exactly the
/// report `schematic.run_erc` returns for that revision, and no run changes the project.
#[test]
fn erc_job_cancels_on_escape_discards_on_edit_and_matches_the_command() {
    let mut h = large_editor(300);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();

    // Size the modal once before starting the single-frame run so egui's initial Area sizing
    // pass (which is invisible and emits no AccessKit nodes) does not hide the first checking frame.
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();
    h.state_mut().dialog = Dialog::None;
    h.run();

    h.state_mut().run_erc();
    assert_eq!(h.state().erc.pending(), Some(revision), "the run is captured, not evaluated, on the input path");
    assert!(h.state().session.erc_report().is_none());
    // Step frame by frame: tests run one batch of snapshot work per frame.
    h.step();
    assert_eq!(h.state().erc.pending(), Some(revision), "one frame does one bounded step");
    h.get_by_label_contains(&format!("Checking revision {revision}"));
    assert!(h.get_by_label("Run again").accesskit_node().is_disabled(), "one run at a time");
    h.key_press(Key::Escape);
    h.step();
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "the first Escape stops the run and keeps the dialog");
    assert_eq!(h.state().erc.pending(), None);
    h.run();
    h.get_by_label("Check canceled");
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().session.erc_report().is_none(), "a canceled run never publishes");

    h.get_by_label("Run again").click();
    h.step();
    assert_eq!(h.state().erc.pending(), Some(revision), "the rerun is still running");
    h.state_mut().run("project.rename", &json!({"name":"Changed during check"}));
    h.step();
    assert_eq!(h.state().erc.pending(), None);
    h.run();
    h.get_by_label("Schematic changed; check discarded");
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().session.erc_report().is_none(), "an overtaken run never becomes the report");

    let changed = h.state().session.snapshot().unwrap();
    let current = h.state().session.revision();
    let bytes = pcbcraft_engine::persistence::encode_documents(changed.clone()).unwrap();
    click(&mut h, "Run again");
    settle_erc(&mut h);
    let (shown, status) = h.state().session.erc_report().unwrap();
    assert_eq!((shown.revision, status, shown.total_findings), (current, erc::Status::Current, 600));
    assert!(h.query_by_label_contains("Checking revision").is_none());
    h.get_by_label("No-connect markers: 0 · Findings: 600");
    assert!(Arc::ptr_eq(&changed, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), current);
    assert_eq!(pcbcraft_engine::persistence::encode_documents(changed).unwrap(), bytes);
    assert!(!Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    let shown = serde_json::to_vec(&*shown).unwrap();
    let ran = h.state_mut().session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&ran["erc_report"]).unwrap(), serde_json::to_vec(&serde_json::from_slice::<Value>(&shown).unwrap()).unwrap());
}

/// Clicking Close during a rerun cancels it, disables row navigation while checking, keeps the
/// previous current report intact, and clears the one-shot cancel notice when the dialog closes.
#[test]
fn close_button_cancels_rerun_keeps_previous_report_and_clears_notice_on_close() {
    let mut h = large_editor(2);
    h.state_mut().run_erc();
    settle_erc(&mut h);
    let (kept, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    let revision = kept.revision;

    h.state_mut().run_erc();
    h.step();
    assert_eq!(h.state().erc.pending(), Some(revision));
    assert!(h.get_by_label("Run again").accesskit_node().is_disabled());
    assert!(h.get_by_label("Show R1 pin 2").accesskit_node().is_disabled(), "row actions wait for the run to finish");

    // Deliver hover, press and release in one frame as a native click arrives; `Node::click()`
    // + `step()` splits them across three frames, letting the two-step incremental job finish
    // on the hover frame before the button press lands.
    let close = h.get_by_label("Close").rect().center();
    h.input_mut().events.extend([
        egui::Event::PointerMoved(close),
        egui::Event::PointerButton { pos: close, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        egui::Event::PointerButton { pos: close, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
    ]);
    h.step();
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "first Close cancels instead of closing");
    assert_eq!(h.state().erc.pending(), None);
    h.run();
    h.get_by_label("Check canceled");
    assert!(Arc::ptr_eq(&kept, &h.state().session.erc_report().unwrap().0), "canceling keeps the previous report");
    assert!(!h.get_by_label("Show R1 pin 2").accesskit_node().is_disabled());

    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().erc.notice().is_none(), "closing clears the one-shot cancel notice");
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();
    assert!(h.query_by_label("Check canceled").is_none());
}

/// Escape with no run in flight still closes the dialog and keeps the report, as before.
#[test]
fn escape_without_a_run_closes_and_keeps_the_report() {
    let mut h = large_editor(2);
    h.state_mut().run_erc();
    settle_erc(&mut h);
    let (kept, _) = h.state().session.erc_report().unwrap();
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(Arc::ptr_eq(&kept, &h.state().session.erc_report().unwrap().0));
}

/// Start a fresh schematic editor with default preferences (Live ERC enabled).
fn live_editor() -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    assert!(app.preferences.live_erc, "Live ERC defaults on");
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Live ERC updates canvas markers and the open Analyze → ERC dialog automatically on edits
/// and Undo without running a check command, runs incrementally for sheet-local changes, never
/// displays stale markers as current, and matches `schematic.run_erc` byte-for-byte.
#[test]
fn live_erc_updates_canvas_markers_and_dialog_on_edit_and_undo() {
    let mut h = live_editor();
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Current);
    assert_eq!(h.state().session.erc_report().unwrap().0.total_findings, 0);
    assert_eq!(h.state().erc.live_runs().full, 1);

    // Place a resistor without running Analyze → ERC: canvas markers appear automatically.
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":rev}));
    assert!(h.state().erc_canvas_report().is_none(), "stale report never paints as current");
    h.run();
    let placed_snapshot = h.state().session.snapshot().unwrap();
    let placed_rev = h.state().session.revision();
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!((report.revision, status, report.total_findings), (placed_rev, erc::Status::Current, 2));
    assert_eq!(h.state().erc.live_runs().incremental, 1, "sheet-local placement runs incrementally");
    assert_eq!(h.state().erc.live_runs().full, 1);
    h.get_by_label("ERC: R1 pin 1 · Unconnected pin");
    h.get_by_label("ERC: R1 pin 2 · Unconnected pin");
    let shown = serde_json::to_vec(&*report).unwrap();
    let direct = h.state_mut().session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&direct["erc_report"]).unwrap(), serde_json::to_vec(&serde_json::from_slice::<Value>(&shown).unwrap()).unwrap());
    assert!(Arc::ptr_eq(&placed_snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), placed_rev);

    // Draw a wire from pin 1 to a free end: pin 1 marker clears and dangling wire marker appears.
    let pin = h.state().session.project().unwrap().symbols()[0].terminals()[0];
    let at = h.state().session.project().unwrap().terminal_position(pin).unwrap();
    let to = json!({"x_nm": at.x_nm - 5_080_000, "y_nm": at.y_nm});
    h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":pin.inspect(),"to":to,"bends":[],"expected_revision":placed_rev}));
    assert!(h.state().erc_canvas_report().is_none(), "markers hide while stale");
    h.step();
    assert!(h.query_by_label("ERC: R1 pin 1 · Unconnected pin").is_none(), "old marker is never painted while pending");
    h.run();
    let wired_rev = h.state().session.revision();
    assert_eq!(h.state().session.erc_report().unwrap().0.revision, wired_rev);
    assert_eq!(h.state().erc.live_runs().incremental, 2, "wire edit runs incrementally");
    assert_eq!(h.state().erc.live_runs().full, 1);
    assert!(h.query_by_label("ERC: R1 pin 1 · Unconnected pin").is_none());
    h.get_by_label("ERC: wire end · Unterminated wire end");
    h.get_by_label("ERC: R1 pin 2 · Unconnected pin");

    // Open the Analyze → ERC dialog and Undo while it stays open: rows, header and canvas update live.
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();
    h.get_by_label(&format!("Revision {wired_rev} · No-connect and unconnected pins"));
    h.get_by_label("wire end · Unterminated wire end");

    h.state_mut().run("edit.undo", &json!({}));
    let undone_wire_rev = h.state().session.revision();
    h.step();
    h.step();
    h.get_by_label_contains(&format!("Checking revision {undone_wire_rev}"));
    assert!(h.query_by_label("wire end · Unterminated wire end").is_none(), "stale rows stay hidden while checking");
    h.run();
    h.get_by_label(&format!("Revision {undone_wire_rev} · No-connect and unconnected pins"));
    h.get_by_label("R1 pin 1 · Unconnected pin");
    assert!(h.query_by_label("wire end · Unterminated wire end").is_none());
    h.get_by_label("ERC: R1 pin 1 · Unconnected pin");
    assert!(h.query_by_label("ERC: wire end · Unterminated wire end").is_none());
    assert_eq!(h.state().erc.live_runs().incremental, 3);

    // Undo placing the resistor: all markers and dialog findings disappear automatically.
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    let empty_rev = h.state().session.revision();
    assert_eq!(h.state().session.erc_report().unwrap().0.revision, empty_rev);
    h.get_by_label("No-connect markers: 0 · Findings: 0");
    h.get_by_label("No problems found.");
    assert!(h.query_by_label("ERC: R1 pin 1 · Unconnected pin").is_none());
    assert!(h.query_by_label("ERC: R1 pin 2 · Unconnected pin").is_none());
    assert_eq!(h.state().erc.live_runs().incremental, 4);
}

/// Switching Live ERC off stops automatic updates and clears canvas markers when the ERC dialog
/// is closed, while manual Analyze → ERC and `schematic.run_erc` remain completely unchanged.
#[test]
fn live_erc_toggle_off_clears_canvas_markers_and_preserves_full_run() {
    let mut h = live_editor();
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":rev}));
    h.run();
    h.get_by_label("ERC: R1 pin 1 · Unconnected pin");

    click(&mut h, "Analyze");
    choose(&mut h, "Electrical menu", "Live ERC");
    assert!(!h.state().preferences.live_erc);
    h.run();
    assert!(h.query_by_label("ERC: R1 pin 1 · Unconnected pin").is_none(), "turning Live ERC off hides canvas markers when dialog is closed");

    // Editing while Live ERC is off leaves the report stale and triggers no background run.
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":25_400_000,"y_nm":0,"expected_revision":rev}));
    h.run();
    assert_eq!(h.state().erc.pending(), None);
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Stale);
    assert!(h.query_by_label("ERC: R2 pin 1 · Unconnected pin").is_none());

    // Manual Analyze → ERC still produces the exact full run and shows markers while open.
    h.state_mut().run_erc();
    settle_erc(&mut h);
    let (manual, status) = h.state().session.erc_report().unwrap();
    assert_eq!((status, manual.total_findings), (erc::Status::Current, 4));
    h.get_by_label("ERC: R1 pin 1 · Unconnected pin");
    h.get_by_label("ERC: R2 pin 1 · Unconnected pin");
    let shown = serde_json::to_vec(&*manual).unwrap();
    let direct = h.state_mut().session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&direct["erc_report"]).unwrap(), serde_json::to_vec(&serde_json::from_slice::<Value>(&shown).unwrap()).unwrap());

    click(&mut h, "Close");
    assert!(h.query_by_label("ERC: R1 pin 1 · Unconnected pin").is_none(), "closing dialog hides markers while Live ERC is off");

    // Turning Live ERC back on restores markers for the current report immediately.
    choose(&mut h, "Electrical menu", "Live ERC");
    assert!(h.state().preferences.live_erc);
    h.run();
    h.get_by_label("ERC: R1 pin 1 · Unconnected pin");
    h.get_by_label("ERC: R2 pin 1 · Unconnected pin");

    // Disabling Live ERC while an automatic run is in flight cancels it without publishing.
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":50_800_000,"y_nm":0,"expected_revision":rev}));
    let pending_rev = h.state().session.revision();
    h.step();
    assert_eq!(h.state().erc.pending(), Some(pending_rev));
    h.state_mut().preferences.live_erc = false;
    h.run();
    assert_eq!(h.state().erc.pending(), None);
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Stale);
    assert!(h.query_by_label("ERC: R3 pin 1 · Unconnected pin").is_none());
}

/// Canvas markers stay scoped to the displayed sheet, and cross-sheet edits fall back to a full
/// background check whose report equals `schematic.run_erc` byte-for-byte.
#[test]
fn live_erc_isolates_markers_by_sheet_and_falls_back_on_global_net() {
    use crate::editor_view::DocumentTarget;
    let mut h = live_editor();
    let main = h.state().session.project().unwrap().sheet_target();
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":rev}));
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":rev}));
    let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"sheet":second.id(),"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":rev}));
    h.run();

    // Main sheet shows only R1's markers; Second sheet shows only R2's markers.
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(main)));
    h.get_by_label("ERC: R1 pin 1 · Unconnected pin");
    assert!(h.query_by_label("ERC: R2 pin 1 · Unconnected pin").is_none());

    let app = h.state_mut();
    app.views.active.open_document(DocumentTarget::Sheet(second), &app.session);
    h.run();
    h.get_by_label("ERC: R2 pin 1 · Unconnected pin");
    assert!(h.query_by_label("ERC: R1 pin 1 · Unconnected pin").is_none());

    // Global net label crosses sheet boundaries: falls back to full run in background.
    let full_before = h.state().erc.live_runs().full;
    let pin = h.state().session.project().unwrap().for_sheet(second).unwrap().symbols()[0].terminals()[0];
    let at = h.state().session.project().unwrap().for_sheet(second).unwrap().terminal_position(pin).unwrap();
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::net_labels::ADD,
        &json!({"sheet":second.id(),"name":"VIN","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":rev}),
    );
    h.run();
    assert!(h.state().erc.live_runs().full > full_before, "cross-sheet net label triggers full fallback");
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    let shown = serde_json::to_vec(&*report).unwrap();
    let direct = h.state_mut().session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&direct["erc_report"]).unwrap(), serde_json::to_vec(&serde_json::from_slice::<Value>(&shown).unwrap()).unwrap());
}

/// Canceling a live check in the ERC dialog suppresses automatic restarts for that revision
/// instead of looping, then resumes automatically on the next edit.
#[test]
fn live_erc_cancel_suppresses_current_revision_until_next_edit() {
    let mut h = live_editor();
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();

    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":rev}));
    let placed_rev = h.state().session.revision();
    h.step();
    assert_eq!(h.state().erc.pending(), Some(placed_rev));

    h.key_press(Key::Escape);
    h.step();
    assert_eq!(h.state().erc.pending(), None);
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)));
    h.run();
    h.get_by_label("Check canceled");
    assert_eq!(h.state().erc.pending(), None, "canceled revision does not restart in a loop");
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Stale);

    // Next edit clears suppression and resumes live checking automatically.
    h.state_mut().run("project.rename", &json!({"name":"Resumed"}));
    h.run();
    let resumed_rev = h.state().session.revision();
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!((report.revision, status, report.total_findings), (resumed_rev, erc::Status::Current, 2));
    h.get_by_label("No-connect markers: 0 · Findings: 2");
    h.get_by_label("ERC: R1 pin 1 · Unconnected pin");
}

/// Live ERC finding markers must not steal canvas hover over unconnected pins or dangling wire
/// ends: idle hover shows the ERC tooltip, Q marks immediately instead of arming BeginNoConnect,
/// and Tool::Wire preserves its crosshair cursor, pin snap target ring, and Enter completion
/// without ERC tooltip obstruction.
#[test]
fn live_erc_markers_do_not_block_q_wire_hover_or_idle_tooltips() {
    let mut h = live_editor();
    h.state_mut().browser.open = false;
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":rev}));
    let pin1 = h.state().session.project().unwrap().symbols()[0].terminals()[0];
    let pin1_at = h.state().session.project().unwrap().terminal_position(pin1).unwrap();
    let pin2_at = h.state().session.project().unwrap().symbols()[0].pins()[1];
    let bend = pcbcraft_engine::schematic::Point { x_nm: pin1_at.x_nm, y_nm: pin1_at.y_nm + 5_080_000 };
    let wire_end = pcbcraft_engine::schematic::Point { x_nm: pin2_at.x_nm, y_nm: bend.y_nm };
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":pin1.inspect(),"to":wire_end,"bends":[bend],"expected_revision":rev}));
    h.run();

    let canvas = h.get_by_label("Schematic canvas").rect();
    let pin2_screen = h.state().views.active.camera.screen(pin2_at, canvas);
    let wire_end_screen = h.state().views.active.camera.screen(wire_end, canvas);
    let pin_tip = "ERC: R1 pin 2 · Unconnected pin";
    let wire_tip = "ERC: wire end · Unterminated wire end";
    assert!(h.get_by_label(pin_tip).rect().center().distance(pin2_screen) < 0.5);
    assert!(h.get_by_label(wire_tip).rect().center().distance(wire_end_screen) < 0.5);

    // Idle hover over the ERC diamond renders a non-blocking tooltip.
    h.ctx.global_style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    h.hover_at(pin2_screen);
    h.run_steps(3);
    assert!(
        h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == pin_tip)),
        "idle hover over a live ERC pin marker shows its tooltip"
    );

    // Q quick-mark works directly over both pin and dangling wire-end ERC diamonds.
    h.hover_at(pin2_screen);
    h.key_press(Key::Q);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none(), "Q over an ERC pin marker marks immediately");
    h.get_by_label("No connect R1 pin 2");
    assert!(h.query_by_label(pin_tip).is_none());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    h.get_by_label(pin_tip);

    h.hover_at(wire_end_screen);
    h.key_press(Key::Q);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none(), "Q over an ERC wire-end marker marks immediately");
    h.get_by_label("No connect wire end");
    assert!(h.query_by_label(wire_tip).is_none());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    h.get_by_label(wire_tip);

    // Tool::Wire preserves cursor, pin snap target ring, Enter finish, and suppresses ERC tooltips.
    h.hover_at(pin2_screen);
    h.key_press(Key::W);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
    h.hover_at(pin2_screen);
    h.run_steps(2);
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None, "Tool::Wire keeps its custom cursor over an ERC marker");
    let target_r = pcbcraft_chrome::theme::WIRE_CURSOR_TARGET_RADIUS;
    let has_snap_ring =
        h.output().shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Circle(c) if (c.radius - target_r).abs() < 0.01 && c.center.distance(pin2_screen) < 0.5),
        );
    assert!(has_snap_ring, "Tool::Wire shows the pin snap ring over a live ERC marker");
    assert!(
        !h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == pin_tip)),
        "active Tool::Wire suppresses idle ERC tooltips"
    );
    click_canvas_at(&mut h, pin2_screen);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(_), .. })));
    h.hover_at(wire_end_screen);
    h.run_steps(2);
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert!(h.query_by_label(pin_tip).is_none(), "wiring pin 2 clears its live ERC marker");
    assert!(h.query_by_label(wire_tip).is_none(), "connecting the wire end clears its live ERC marker");
}

/// Live ERC diamonds hide while a transient move preview is active so stale markers never float
/// at pre-drag coordinates, then restore at the original position on Escape or the new position
/// after commit.
#[test]
fn live_erc_markers_hide_during_move_preview_and_restore_on_cancel_or_commit() {
    let mut h = live_editor();
    h.state_mut().browser.open = false;
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":rev}));
    h.run();

    let pin1_label = "ERC: R1 pin 1 · Unconnected pin";
    let pin2_label = "ERC: R1 pin 2 · Unconnected pin";
    let pin1_before = h.get_by_label(pin1_label).rect().center();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let center = h.state().views.active.camera.screen(h.state().session.project().unwrap().symbols()[0].position, canvas);
    let destination = center + egui::vec2(100., 60.);

    h.hover_at(center);
    h.key_press(Key::G);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Move { .. })));
    h.hover_at(destination);
    h.run();
    assert!(h.query_by_label(pin1_label).is_none(), "ERC diamonds hide during move preview");
    assert!(h.query_by_label(pin2_label).is_none(), "ERC diamonds hide during move preview");

    h.key_press(Key::Escape);
    h.run();
    assert!(h.get_by_label(pin1_label).rect().center().distance(pin1_before) < 0.5, "cancel restores markers at original coordinates");

    h.hover_at(center);
    h.key_press(Key::G);
    h.run();
    h.hover_at(destination);
    h.run();
    assert!(h.query_by_label(pin1_label).is_none());
    click_canvas_at(&mut h, destination);
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(h.get_by_label(pin1_label).rect().center().distance(pin1_before) > 20., "commit updates markers to the new coordinates");
}

/// Auxiliary panes (Library, Definition, Manufacturing, Render) and board-only views must not
/// count as visible schematic views or schedule Live ERC runs while the ERC dialog is closed.
#[test]
fn live_erc_does_not_schedule_for_auxiliary_or_board_only_views_when_dialog_closed() {
    let mut h = live_editor();
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":rev}));
    h.run();
    assert!(h.state().views.has_schematic_view());
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Current);

    // An auxiliary Library view keeps workspace == Workspace::Schematic, yet displays no sheet.
    h.state_mut().views.active.library = Some(Default::default());
    assert!(!h.state().views.has_schematic_view());
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":25_400_000,"y_nm":0,"expected_revision":rev}));
    h.run();
    assert_eq!(h.state().erc.pending(), None, "auxiliary Library pane does not schedule Live ERC");
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Stale);

    // Definition panes are likewise excluded from schematic view detection.
    {
        let app = h.state_mut();
        app.views.active.library = None;
        app.new_library_item(pcbcraft_engine::authoring::Kind::Symbol);
    }
    assert!(!h.state().views.has_schematic_view());
    h.run();
    assert_eq!(h.state().erc.pending(), None, "auxiliary Definition pane does not schedule Live ERC");
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Stale);

    // Switching the sole visible pane to PCB Layout also excludes parked schematic spares.
    {
        let app = h.state_mut();
        app.views.active.definition = None;
        app.views.active.switch(Workspace::Board, &app.session);
    }
    assert!(!h.state().views.has_schematic_view());
    h.run();
    assert_eq!(h.state().erc.pending(), None, "board-only view does not schedule Live ERC");
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Stale);

    // Returning to a visible schematic sheet schedules Live ERC immediately.
    {
        let app = h.state_mut();
        app.views.active.switch(Workspace::Schematic, &app.session);
    }
    assert!(h.state().views.has_schematic_view());
    h.run();
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!((status, report.total_findings), (erc::Status::Current, 4));
}

/// Authored no-connect marks must not steal canvas hover from live ERC conflict tooltips:
/// idle hover directly on a `no_connect_connected` pin mark or a retained
/// `no_connect_not_dangling` wire-end mark still shows the ERC tooltip while keeping both
/// AccessKit labels published at the same coordinate.
#[test]
fn live_erc_conflict_markers_show_idle_tooltips_over_authored_marks() {
    let mut session = pcbcraft_engine::Session::default();
    session.apply("project.new", &json!({"name":"Conflict tooltips"})).unwrap();
    session.apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let (part_id, pin1, pin1_at) = {
        let project = session.project().unwrap();
        let symbol = &project.symbols()[0];
        let pin1 = symbol.terminals()[0];
        (symbol.component_id(), pin1, project.terminal_position(pin1).unwrap())
    };
    let mid = pcbcraft_engine::schematic::Point { x_nm: pin1_at.x_nm - 5_080_000, y_nm: pin1_at.y_nm };
    session.apply(pcbcraft_engine::DRAW_WIRE, &json!({"from":pin1.inspect(),"to":mid,"bends":[],"expected_revision":session.revision()})).unwrap();
    let (mid_target, mid_at) = session.project().unwrap().wire_end_targets().next().unwrap();
    assert_eq!(mid_at, mid);
    let mid_id: u64 = mid_target.junction.strip_prefix("junction-").unwrap().parse().unwrap();
    let far = pcbcraft_engine::schematic::Point { x_nm: mid.x_nm - 5_080_000, y_nm: mid.y_nm };
    session
        .apply(
            pcbcraft_engine::DRAW_WIRE,
            &json!({"from":{"junction":mid_target.junction},"to":far,"bends":[],"auto_heal":false,"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(
            pcbcraft_engine::no_connect::SET,
            &json!({"target":{"part":part_id,"terminal":"1"},"marked":true,"expected_revision":session.revision()}),
        )
        .unwrap();

    // Retain a saved wire-end mark on the now degree-2 junction so reopen yields both
    // `no_connect_connected` (pin) and `no_connect_not_dangling` (wire end).
    let mut docs = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let sheet_path = docs.keys().find(|path| path.starts_with("sheets/")).unwrap().clone();
    let mut sheet: Value = serde_json::from_slice(&docs[&sheet_path]).unwrap();
    sheet["no_connect_ends"] = json!([mid_id]);
    docs.insert(sheet_path, serde_json::to_vec(&sheet).unwrap());
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("conflict-tooltips");
    pcbcraft_storage::save(&root, None, &docs, &mut |_| Ok(())).unwrap();

    let mut h = live_editor();
    h.state_mut().browser.open = false;
    let rev = h.state().session.revision();
    h.state_mut().files.open_path_for_test(&root.join("project.json"), rev);
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert_eq!(h.state().session.erc_report().unwrap().1, erc::Status::Current);

    let canvas = h.get_by_label("Schematic canvas").rect();
    let pin1_screen = h.state().views.active.camera.screen(pin1_at, canvas);
    let mid_screen = h.state().views.active.camera.screen(mid, canvas);
    let pin_tip = "ERC: R1 pin 1 · Marked pin is connected";
    let wire_tip = "ERC: wire end · Marked wire end is connected";
    assert!(h.get_by_label("No connect R1 pin 1").rect().center().distance(pin1_screen) < 0.5);
    assert!(h.get_by_label("No connect wire end").rect().center().distance(mid_screen) < 0.5);
    assert!(h.get_by_label(pin_tip).rect().center().distance(pin1_screen) < 0.5);
    assert!(h.get_by_label(wire_tip).rect().center().distance(mid_screen) < 0.5);

    h.ctx.global_style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    for (center, expected_tip, kind) in [(pin1_screen, pin_tip, "no_connect_connected"), (mid_screen, wire_tip, "no_connect_not_dangling")] {
        h.hover_at(center);
        h.run_steps(3);
        assert!(
            h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == expected_tip)),
            "idle hover at center of authored mark shows {kind} ERC tooltip"
        );
    }
}
