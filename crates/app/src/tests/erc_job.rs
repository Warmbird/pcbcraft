//! The full ERC run as a background snapshot job: starting it returns at once, Escape or
//! Close cancels it, an edit during the run discards it, and a finished run equals the shared
//! command's report.
use super::*;
use pcbcraft_engine::erc;

/// Click a screen position in one frame, as a native click arrives, so an in-flight two-step
/// incremental ERC job cannot finish during the harness's separate hover frame before press.
fn step_click_at(h: &mut Harness<'_, PcbApp>, at: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([egui::Event::PointerMoved(at), button(true), button(false)]);
    h.step();
}

/// Press Escape in one frame, as a native key press arrives, so kittest's queued key-up frame
/// does not advance the two-step incremental ERC job after the press frame.
fn step_escape(h: &mut Harness<'_, PcbApp>) {
    let key = |pressed| egui::Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([key(true), key(false)]);
    h.step();
}

/// Click a visible button in one frame, as a native click arrives, so an in-flight two-step
/// incremental ERC job cannot finish during the harness's separate hover frame before press.
fn step_click(h: &mut Harness<'_, PcbApp>, label: &str) {
    step_click_at(h, h.get_by_label(label).rect().center());
}

/// A schematic of `parts` resistors on a grid, each with one pin wired to an open end, built
/// through the shared commands: two findings per part.
fn large_app(parts: usize) -> PcbApp {
    let mut app = PcbApp::default();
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
    app
}

fn large_editor(parts: usize) -> Harness<'static, PcbApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), large_app(parts));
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

    step_click(&mut h, "Close");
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

/// The dialog's opening sizing pass discards without double-polling the incremental ERC job or
/// letting an opening-frame Escape dismiss the dialog, and the first painted Escape cancels the
/// run without closing the dialog or clearing "Check canceled".
#[test]
fn opening_sizing_pass_and_first_escape_keep_dialog_and_cancel_once() {
    let mut h = large_editor(2);
    let revision = h.state().session.revision();
    h.state_mut().run_erc();
    step_escape(&mut h);
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "opening sizing pass keeps the dialog open");
    assert_eq!(h.state().erc.pending(), Some(revision), "sizing pass discard does not double-poll the job");

    step_escape(&mut h);
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "first Escape cancels without closing");
    assert_eq!(h.state().erc.pending(), None);
    assert_eq!(h.state().erc.notice(), Some("Check canceled"));
    h.run();
    h.get_by_label("Check canceled");

    step_escape(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None), "second Escape closes the dialog");
    assert_eq!(h.state().erc.notice(), None, "closing clears the cancel notice");
}

/// Reserving the status line keeps Close at a steady vertical position across reruns (including
/// right after clicking Run again), and Close, header close, Escape, or a backdrop click on an
/// externally discarded pass cancels once without closing the dialog or clearing "Check canceled".
#[test]
fn dismiss_on_discarded_pass_cancels_without_closing_and_keeps_height_steady() {
    let discard_once = std::rc::Rc::new(std::cell::Cell::new(false));
    let discard_flag = std::rc::Rc::clone(&discard_once);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(
        move |ui, app: &mut PcbApp| {
            if discard_flag.take() {
                ui.ctx().request_discard("external widget layout pass");
            }
            app.frame(ui);
        },
        large_app(2),
    );
    h.run();

    h.state_mut().run_erc();
    settle_erc(&mut h);
    let close_y = h.get_by_label("Close").rect().center().y;
    let revision = h.state().session.revision();

    // Clicking Run again keeps the Close button steady on the first checking frame, and Escape on
    // that frame cancels without closing or clearing "Check canceled".
    step_click(&mut h, "Run again");
    assert_eq!(h.state().erc.pending(), Some(revision));
    step_escape(&mut h);
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "Escape right after Run again cancels instead of closing");
    assert_eq!(h.state().erc.pending(), None);
    assert_eq!(h.state().erc.notice(), Some("Check canceled"));
    h.run();
    h.get_by_label("Check canceled");
    assert!((h.get_by_label("Close").rect().center().y - close_y).abs() < 1.0, "status line height stays steady after Run again and cancel");

    // Starting a rerun keeps the Close button steady instead of shifting the modal height.
    h.state_mut().run_erc();
    h.step();
    assert_eq!(h.state().erc.pending(), Some(revision));
    assert!((h.get_by_label("Close").rect().center().y - close_y).abs() < 1.0, "status line height stays steady during rerun");

    // Close click during a discarded pass cancels and keeps the dialog and notice.
    discard_once.set(true);
    step_click(&mut h, "Close");
    assert!(!discard_once.get(), "test discard pass ran");
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "Close on discarded pass cancels instead of closing");
    assert_eq!(h.state().erc.pending(), None);
    assert_eq!(h.state().erc.notice(), Some("Check canceled"));
    h.get_by_label("Check canceled");
    assert!((h.get_by_label("Close").rect().center().y - close_y).abs() < 1.0, "status line height stays steady after cancel");

    // Header close button during a discarded pass cancels and keeps the dialog and notice.
    h.state_mut().run_erc();
    h.step();
    assert_eq!(h.state().erc.pending(), Some(revision));
    discard_once.set(true);
    step_click(&mut h, "Close Electrical rules check");
    assert!(!discard_once.get(), "test discard pass ran");
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "header close on discarded pass cancels instead of closing");
    assert_eq!(h.state().erc.pending(), None);
    assert_eq!(h.state().erc.notice(), Some("Check canceled"));
    h.get_by_label("Check canceled");

    // Backdrop click during a discarded pass cancels and keeps the dialog and notice.
    h.state_mut().run_erc();
    h.step();
    assert_eq!(h.state().erc.pending(), Some(revision));
    discard_once.set(true);
    step_click_at(&mut h, egui::pos2(10., 10.));
    assert!(!discard_once.get(), "test discard pass ran");
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "backdrop click on discarded pass cancels instead of closing");
    assert_eq!(h.state().erc.pending(), None);
    assert_eq!(h.state().erc.notice(), Some("Check canceled"));
    h.get_by_label("Check canceled");

    // Escape during a discarded pass cancels and keeps the dialog and notice.
    h.state_mut().run_erc();
    h.step();
    assert_eq!(h.state().erc.pending(), Some(revision));
    discard_once.set(true);
    step_escape(&mut h);
    assert!(!discard_once.get(), "test discard pass ran");
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "Escape on discarded pass cancels instead of closing");
    assert_eq!(h.state().erc.pending(), None);
    assert_eq!(h.state().erc.notice(), Some("Check canceled"));
    h.get_by_label("Check canceled");

    // On a later frame with no run pending, Escape closes the dialog and clears the notice.
    step_escape(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().erc.notice(), None);
}
