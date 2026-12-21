//! The Annotate review previews through the shared commands, applies one undo step and never
//! applies a proposal for a design that changed after it was reviewed.
use super::*;
use pcbcraft_engine::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_SYMBOL, SET_SYMBOL_FIELDS, SessionScope, sheets::CREATE_SHEET};

/// Place a symbol on `sheet` through the shared command, then set its displayed reference.
fn part(h: &mut Harness<'_, PcbApp>, sheet: uuid::Uuid, definition: &str, x_mm: i64, reference: &str) {
    lockable_part(h, sheet, definition, x_mm, reference, false);
}

/// Place a symbol like [`part`] and set whether its designator is locked.
fn lockable_part(h: &mut Harness<'_, PcbApp>, sheet: uuid::Uuid, definition: &str, x_mm: i64, reference: &str, locked: bool) {
    let before: Vec<_> = h.state().session.project().unwrap().all_symbols().map(|unit| unit.id()).collect();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(PLACE_SYMBOL, &json!({"sheet":sheet,"definition":definition,"x_nm":x_mm * 1_000_000,"y_nm":0,"expected_revision":revision}))
        .unwrap();
    let symbol = h.state().session.project().unwrap().all_symbols().map(|unit| unit.id()).find(|id| !before.contains(id)).unwrap();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            SET_SYMBOL_FIELDS,
            &json!({"sheet":sheet,"symbol":symbol,"reference":reference,"designator_locked":locked,"value":"fixture","expected_revision":revision}),
        )
        .unwrap();
    h.run();
}

/// Sorted displayed designators, the authoritative state Apply and Undo change.
fn references(h: &Harness<'_, PcbApp>) -> Vec<String> {
    let mut references: Vec<_> = h.state().session.project().unwrap().components().map(|part| part.reference().to_owned()).collect();
    references.sort();
    references
}

/// The sheet the active view shows and the other sheet, with their names.
struct Sheets {
    shown: String,
    other: String,
}

/// R1, R? and C? on the shown sheet and D? on a second sheet, all made by the shared commands.
fn fixture() -> (Harness<'static, PcbApp>, Sheets) {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    new_project(&mut h);
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let Some(crate::editor_view::DocumentTarget::Sheet(shown)) = h.state().views.active.target() else { panic!("the view shows no sheet") };
    let project = h.state().session.project().unwrap();
    let name = |target| project.sheets().find(|sheet| sheet.target == target).unwrap().name.to_owned();
    let other = project.sheets().map(|sheet| sheet.target).find(|target| *target != shown).unwrap();
    let sheets = Sheets { shown: name(shown), other: name(other) };
    part(&mut h, shown.id(), "resistor", 0, "R1");
    part(&mut h, shown.id(), "resistor", 20, "R?");
    part(&mut h, shown.id(), "capacitor", 40, "C?");
    part(&mut h, other.id(), "led", 0, "D?");
    (h, sheets)
}

/// Open the review from the Analyze ribbon tool, as a person does.
fn open(h: &mut Harness<'_, PcbApp>) {
    h.remove_cursor();
    h.run();
    click_tab(h, "Analyze");
    click(h, "Annotate schematic references");
    h.get_by_label("Annotate Schematic");
}

/// Scroll a review text field into view, focus it by clicking, replace its contents and settle.
fn replace_text_field(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).type_text(text);
    h.run();
}

/// Opening previews the whole project without an edit; the scope switch re-previews one
/// sheet. Apply renames every proposal as one edit and one Undo restores all designators.
#[test]
fn annotate_reviews_project_or_current_sheet_and_applies_one_undo_step() {
    let (mut h, sheets) = fixture();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    open(&mut h);
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.get_by_label(&format!("R? → R2 · {}", sheets.shown));
    h.get_by_label(&format!("C? → C1 · {}", sheets.shown));
    h.get_by_label(&format!("D? → D1 · {}", sheets.other));

    click(&mut h, &format!("Current sheet: {}", sheets.shown));
    h.get_by_label(&format!("R? → R2 · {}", sheets.shown));
    h.get_by_label(&format!("C? → C1 · {}", sheets.shown));
    assert!(h.query_by_label(&format!("D? → D1 · {}", sheets.other)).is_none());
    assert_eq!(h.state().session.revision(), revision);

    click(&mut h, "Entire project");
    h.get_by_label(&format!("D? → D1 · {}", sheets.other));
    click(&mut h, "Annotate");
    assert_eq!(references(&h), ["C1", "D1", "R1", "R2"]);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.get_by_label("Annotated 3 parts. Undo restores the previous designators.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());

    click(&mut h, "Close");
    assert!(h.query_by_label("Annotate Schematic").is_none());
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(references(&h), ["C?", "D?", "R1", "R?"]);
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// A design edited after the preview disables Apply with the reason until it is previewed
/// again; a preview replaced by another client is refused by the engine with a plain reason.
#[test]
fn annotate_refuses_a_stale_or_replaced_preview_and_changes_nothing() {
    let (mut h, sheets) = fixture();
    open(&mut h);
    // An edit reaches the session behind the open review (the desktop editor refuses its own).
    h.state_mut().session.apply("project.rename", &json!({"name":"Renamed"})).unwrap();
    h.run();
    let after_edit = h.state().session.snapshot().unwrap();
    h.get_by_label("The design changed after this preview. Preview again before annotating.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    click(&mut h, "Annotate");
    assert!(Arc::ptr_eq(&after_edit, &h.state().session.snapshot().unwrap()));
    assert_eq!(references(&h), ["C?", "D?", "R1", "R?"]);

    click(&mut h, "Preview again");
    assert!(h.query_by_label("The design changed after this preview. Preview again before annotating.").is_none());
    h.get_by_label(&format!("R? → R2 · {}", sheets.shown));
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());

    // A preview made behind the review replaces its token without changing the revision.
    h.state_mut().session.execute(pcbcraft_engine::annotation::PREVIEW, &json!({})).unwrap();
    click(&mut h, "Annotate");
    h.get_by_label("Another preview replaced this one. Preview again before annotating.");
    assert!(Arc::ptr_eq(&after_edit, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Preview again");
    click(&mut h, "Annotate");
    assert_eq!(references(&h), ["C1", "D1", "R1", "R2"]);
}

/// A read-only session previews the same proposals but cannot apply them, and says why.
#[test]
fn annotate_in_a_read_only_session_previews_without_apply() {
    let (mut h, sheets) = fixture();
    let snapshot = h.state().session.snapshot().unwrap();
    let mut session = pcbcraft_engine::Session::with_scope(SessionScope::ReadOnly);
    session.open_snapshot(snapshot.clone());
    let app = h.state_mut();
    app.session = session;
    app.views.sync(&app.session);
    h.run();
    open(&mut h);
    h.get_by_label(&format!("R? → R2 · {}", sheets.shown));
    h.get_by_label("This session is read-only. You can review annotation but not apply it.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    click(&mut h, "Annotate");
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// A fully numbered design says there is nothing to annotate; Close and Escape change nothing.
#[test]
fn annotate_says_when_nothing_needs_numbers_and_close_changes_nothing() {
    let (mut h, _) = fixture();
    let before = h.state().session.snapshot().unwrap();
    open(&mut h);
    click(&mut h, "Close");
    assert!(h.query_by_label("Annotate Schematic").is_none());
    open(&mut h);
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Annotate Schematic").is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    open(&mut h);
    click(&mut h, "Annotate");
    click(&mut h, "Close");
    let annotated = h.state().session.snapshot().unwrap();
    open(&mut h);
    h.get_by_label("Every part in this scope already has a designator.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    click(&mut h, "Annotate");
    assert!(Arc::ptr_eq(&annotated, &h.state().session.snapshot().unwrap()));
}

/// After the engine refuses a replaced token, Annotate stays unavailable with the report kept,
/// so repeated clicks cannot repeat the refusal; only a successful new preview enables it.
#[test]
fn annotate_stays_unavailable_after_a_refused_token_until_a_new_preview() {
    let (mut h, sheets) = fixture();
    open(&mut h);
    let before = h.state().session.snapshot().unwrap();
    h.state_mut().session.execute(pcbcraft_engine::annotation::PREVIEW, &json!({})).unwrap();
    click(&mut h, "Annotate");
    h.get_by_label("Another preview replaced this one. Preview again before annotating.");
    h.get_by_label(&format!("R? → R2 · {}", sheets.shown));
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Preview again");
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());
}

/// A scope whose only placeholder is locked says no unlocked placeholder can be annotated,
/// never that every part already has a designator.
#[test]
fn annotate_with_only_a_locked_placeholder_does_not_claim_completion() {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    new_project(&mut h);
    let Some(crate::editor_view::DocumentTarget::Sheet(shown)) = h.state().views.active.target() else { panic!("the view shows no sheet") };
    lockable_part(&mut h, shown.id(), "resistor", 0, "R?", true);
    open(&mut h);
    let name = h.state().session.project().unwrap().sheets().next().unwrap().name.to_owned();
    h.get_by_label(&format!("R? · {name} is locked and stays unnumbered."));
    h.get_by_label("No unlocked placeholder can be annotated.");
    assert!(h.query_by_label("Every part in this scope already has a designator.").is_none());
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
}

/// Displayed designator of every unit on each sheet, keyed by sheet name, from the session.
fn sheet_references(h: &Harness<'_, PcbApp>) -> Vec<(String, Vec<String>)> {
    let project = h.state().session.project().unwrap();
    project
        .sheets()
        .map(|sheet| {
            let on_sheet = project.for_sheet(sheet.target).unwrap();
            let mut references: Vec<_> = on_sheet.symbols().iter().map(|unit| project.component(unit).unwrap().reference().to_owned()).collect();
            references.sort();
            (sheet.name.to_owned(), references)
        })
        .collect()
}

/// A dual amplifier with unit A on Main and unit B on Second shares one `U?` reference. Reviewing
/// only Main names both sheets for the rename, and Apply changes exactly the sheets it named.
#[test]
fn annotate_current_sheet_names_every_sheet_of_a_shared_multi_unit_reference() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"units","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    let definition = app.session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    app.place_catalog_symbol(&definition, json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    app.run(CREATE_SHEET, &json!({"name":"Second","expected_revision":app.session.revision()}));
    assert!(app.message.is_none(), "{:?}", app.message);
    let (main, second) = {
        let project = app.session.project().unwrap();
        let mut sheets = project.sheets().map(|sheet| sheet.target);
        (sheets.next().unwrap(), sheets.next().unwrap())
    };
    let part = app.session.project().unwrap().components().next().unwrap().id();
    app.run(
        pcbcraft_engine::PLACE_UNIT,
        &json!({"sheet":second.id(),"component":part,"unit":"b","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
    );
    let symbol = app.session.project().unwrap().for_sheet(main).unwrap().symbols()[0].id();
    app.run(
        SET_SYMBOL_FIELDS,
        &json!({"sheet":main.id(),"symbol":symbol,"reference":"U?","designator_locked":false,"value":"fixture","expected_revision":app.session.revision()}),
    );
    assert!(app.message.is_none(), "{:?}", app.message);
    app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(main), &app.session);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let before = sheet_references(&h);
    assert_eq!(before, [("Main".to_owned(), vec!["U?".to_owned()]), ("Second".to_owned(), vec!["U?".to_owned()])]);

    open(&mut h);
    click(&mut h, "Current sheet: Main");
    h.get_by_label("U? → U1 · Main, Second");
    click(&mut h, "Annotate");
    let after = sheet_references(&h);
    let changed: Vec<_> = before.iter().zip(&after).filter(|(old, new)| old != new).map(|(old, _)| old.0.as_str()).collect();
    assert_eq!(changed, ["Main", "Second"], "Apply changed exactly the sheets the preview named");
    assert_eq!(after, [("Main".to_owned(), vec!["U1".to_owned()]), ("Second".to_owned(), vec!["U1".to_owned()])]);
}

/// Ordering, renumbering and per-sheet numbering options run through the shared preview command:
/// editing sheet numbering text disables Annotate until Preview again, and Apply publishes all
/// renames as one undo step.
#[test]
fn annotate_options_renumber_and_sheet_numbering_apply_as_one_undo_step() {
    let (mut h, sheets) = fixture();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    open(&mut h);
    click(&mut h, "Renumber all unlocked part instances");
    click(&mut h, "Sheet numbering");
    let start_label = format!("Start number for {}", sheets.other);
    let suffix_label = format!("Designator suffix for {}", sheets.other);
    click(&mut h, &start_label);
    h.get_by_label(&start_label).type_text("300");
    h.run();
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    h.get_by_label("Settings changed. Preview again before annotating.");

    click(&mut h, &suffix_label);
    h.get_by_label(&suffix_label).type_text("B");
    h.run();
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());

    click(&mut h, "Preview again");
    h.get_by_label(&format!("D? → D300B · {}", sheets.other));
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);

    click(&mut h, "Annotate");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(references(&h), ["C1", "D300B", "R1", "R2"]);
    click(&mut h, "Close");
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// Invalid sheet starts and start collisions against reserved designators explain the problem
/// and keep Annotate unavailable without modifying the project.
#[test]
fn annotate_invalid_start_and_start_collision_block_apply() {
    let (mut h, sheets) = fixture();
    let before = h.state().session.snapshot().unwrap();
    open(&mut h);
    click(&mut h, "Sheet numbering");
    let start_label = format!("Start number for {}", sheets.shown);
    click(&mut h, &start_label);
    h.get_by_label(&start_label).type_text("0");
    h.run();
    click(&mut h, "Preview again");
    h.get_by_label(&format!("Enter a positive whole-number start for {}.", sheets.shown));
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());

    // Replacing 0 with 1 collides with kept R1 on the shown sheet while renumber is off.
    click(&mut h, &start_label);
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    h.get_by_label(&start_label).type_text("1");
    h.run();
    click(&mut h, "Preview again");
    h.get_by_label(&format!("{}: the requested start would use R1, which is already reserved.", sheets.shown));
    h.get_by_label("Fix the errors listed below before annotating.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// In a short host viewport, the bounded scrolling review keeps options, Annotate and Close
/// reachable, and Close leaves the project untouched.
#[test]
fn annotate_short_viewport_keeps_controls_and_close_usable() {
    let (mut h, _) = fixture();
    h.set_size(egui::vec2(900.0, 350.0));
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let view = h.state().views.active.id();
    h.state_mut().begin_annotation(view).unwrap();
    h.run();
    click(&mut h, "Renumber all unlocked part instances");
    assert_eq!(h.get_by_label("Renumber all unlocked part instances").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, "Close");
    assert!(h.query_by_label("Annotate Schematic").is_none());
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A range draft cannot be previewed or lost silently; saving applies one shared sheet edit
/// and refreshes the review against the new saved numbering pool.
#[test]
fn annotation_dialog_saves_ranges_and_protects_the_unsaved_draft() {
    let (mut h, _) = fixture();
    let revision = h.state().session.revision();
    open(&mut h);
    click(&mut h, "Current sheet's saved ranges");
    click(&mut h, "Add range");
    assert!(h.get_by_label("Preview again").accesskit_node().is_disabled());
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    click(&mut h, "Close");
    click(&mut h, "Keep editing");
    for (label, value) in [("First number", "100"), ("Last number", "199")] {
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).scroll_to_me();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).click();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).type_text(value);
        h.run();
    }
    click(&mut h, "Save sheet ranges");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().annotation_ranges()[0].start, 100);
    assert!(!h.get_by_label("Preview again").accesskit_node().is_disabled());
    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    assert!(h.state().session.project().unwrap().annotation_ranges().is_empty());
}

/// A concurrent `annotate.set_sheet_ranges` on the same sheet between drafting and Save must not
/// be overwritten silently: the intervening rule and Undo history survive, the user's draft is
/// retained, and explicit refresh/reconciliation is required before saving or previewing again.
#[test]
fn annotation_dialog_blocks_stale_range_save_and_requires_explicit_reconciliation() {
    use pcbcraft_engine::annotation::ranges::{Range, SET};

    let fill_range_draft = |h: &mut Harness<'_, PcbApp>, prefix: &str, start: &str, end: &str| {
        for (label, value) in [("Prefix (blank for fallback)", prefix), ("First number", start), ("Last number", end)] {
            h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).scroll_to_me();
            h.run();
            h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).click();
            h.run();
            h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).type_text(value);
            h.run();
        }
    };

    // Case 1: Save clicked immediately after an intervening SET (without a prior repaint) must
    // neither replace the C rule nor add an undo step; Reload saved ranges adopts C cleanly.
    let (mut h, _) = fixture();
    let Some(crate::editor_view::DocumentTarget::Sheet(shown)) = h.state().views.active.target() else { panic!("the view shows no sheet") };
    open(&mut h);
    click(&mut h, "Current sheet's saved ranges");
    click(&mut h, "Add range");
    fill_range_draft(&mut h, "R", "100", "199");
    h.get_by_label("Save sheet ranges").scroll_to_me();
    h.run();
    assert!(!h.get_by_label("Save sheet ranges").accesskit_node().is_disabled());

    let external_rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(SET, &json!({"sheet": shown.id(), "ranges": [{"prefix": "C", "start": 200, "end": 299}], "expected_revision": external_rev}))
        .unwrap();
    let after_external_rev = h.state().session.revision();
    let after_external_snapshot = h.state().session.snapshot().unwrap();

    // Clicking Save directly without an intervening frame still sees the stale baseline and refuses.
    click(&mut h, "Save sheet ranges");
    assert_eq!(h.state().session.revision(), after_external_rev);
    assert!(Arc::ptr_eq(&after_external_snapshot, &h.state().session.snapshot().unwrap()));
    let c_rule = vec![Range { prefix: Some("C".into()), start: 200, end: 299 }];
    assert_eq!(h.state().session.project().unwrap().for_sheet(shown).unwrap().annotation_ranges(), c_rule.as_slice());
    assert!(h.get_by_label("Save sheet ranges").accesskit_node().is_disabled());
    h.get_by_label(
        "Saved ranges changed outside this dialog (now: C 200–299). Reload saved ranges or keep your draft on the current revision before saving.",
    );
    h.get_by_label("Saved ranges changed outside this dialog. Reload or reconcile them before saving.");
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Prefix (blank for fallback)").value().as_deref(), Some("R"));
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "First number").value().as_deref(), Some("100"));
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Last number").value().as_deref(), Some("199"));

    // Reload saved ranges discards the draft, loads C 200–299, and preserves Undo history.
    click(&mut h, "Reload saved ranges");
    assert_eq!(h.state().session.revision(), after_external_rev);
    assert!(!h.get_by_label("Preview again").accesskit_node().is_disabled());
    assert_eq!(h.state().session.project().unwrap().for_sheet(shown).unwrap().annotation_ranges(), c_rule.as_slice());
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Prefix (blank for fallback)").value().as_deref(), Some("C"));
    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    assert!(h.state().session.project().unwrap().for_sheet(shown).unwrap().annotation_ranges().is_empty());

    // Case 2: Explicit reconciliation via "Keep draft on current revision" retains the draft without
    // writing yet, then allows an intentional Save on the new revision whose Undo restores C.
    let (mut h, _) = fixture();
    let Some(crate::editor_view::DocumentTarget::Sheet(shown)) = h.state().views.active.target() else { panic!("the view shows no sheet") };
    open(&mut h);
    click(&mut h, "Current sheet's saved ranges");
    click(&mut h, "Add range");
    fill_range_draft(&mut h, "R", "100", "199");

    let external_rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(SET, &json!({"sheet": shown.id(), "ranges": [{"prefix": "C", "start": 200, "end": 299}], "expected_revision": external_rev}))
        .unwrap();
    h.run();
    let after_external_rev = h.state().session.revision();
    assert!(h.get_by_label("Save sheet ranges").accesskit_node().is_disabled());

    click(&mut h, "Keep draft on current revision");
    assert_eq!(h.state().session.revision(), after_external_rev);
    assert_eq!(h.state().session.project().unwrap().for_sheet(shown).unwrap().annotation_ranges(), c_rule.as_slice());
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Prefix (blank for fallback)").value().as_deref(), Some("R"));
    assert!(!h.get_by_label("Save sheet ranges").accesskit_node().is_disabled());

    click(&mut h, "Save sheet ranges");
    assert_eq!(h.state().session.revision(), after_external_rev + 1);
    assert_eq!(
        h.state().session.project().unwrap().for_sheet(shown).unwrap().annotation_ranges(),
        &[Range { prefix: Some("R".into()), start: 100, end: 199 }]
    );
    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(h.state().session.project().unwrap().for_sheet(shown).unwrap().annotation_ranges(), c_rule.as_slice());
}

/// Overlaps for two prefixes on one sheet pair must be distinguishable in the review.
#[test]
fn annotation_dialog_displays_each_overlapping_prefix_and_its_bounds() {
    let (mut h, _) = fixture();
    let session = &mut h.state_mut().session;
    let sheet_ids: Vec<_> = session.project().unwrap().sheets().map(|s| s.target.id()).collect();
    let (root, peer) = (sheet_ids[0], sheet_ids[1]);
    session.apply("sheet.rename", &json!({"sheet":root,"name":"First","expected_revision":session.revision()})).unwrap();
    session.apply("sheet.rename", &json!({"sheet":peer,"name":"Second","expected_revision":session.revision()})).unwrap();
    for (sheet, c, r) in [(root, 100, 200), (peer, 105, 205)] {
        session
            .apply(
                "annotate.set_sheet_ranges",
                &json!({"sheet":sheet,"expected_revision":session.revision(),
                    "ranges":[{"prefix":"C","start":c,"end":c+10},{"prefix":"R","start":r,"end":r+10}],
                }),
            )
            .unwrap();
    }
    h.run();
    open(&mut h);
    h.get_by_label("Saved ranges overlap: First (C 100–110) and Second (C 105–115).");
    h.get_by_label("Saved ranges overlap: First (R 200–210) and Second (R 205–215).");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
}

/// Closing an Annotate dialog with an unsaved range draft after the project opening changes
/// must close immediately rather than trapping the modal open without a discard button.
#[test]
fn annotation_dialog_closes_unsaved_range_draft_after_project_change() {
    for (trigger_confirm, use_escape) in [(false, false), (false, true), (true, false)] {
        let (mut h, _) = fixture();
        open(&mut h);
        click(&mut h, "Current sheet's saved ranges");
        click(&mut h, "Add range");
        assert!(h.get_by_label("Preview again").accesskit_node().is_disabled());
        if trigger_confirm {
            click(&mut h, "Close");
            h.get_by_label("Discard unsaved ranges");
        }
        // Open a different project behind the modal so annotation_context becomes false.
        let app = h.state_mut();
        app.session.apply("project.new", &json!({})).unwrap();
        app.views.sync(&app.session);
        h.run();
        let after_change = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        h.get_by_label("The project changed. Close this review and open Annotate again.");
        assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
        if use_escape {
            h.key_press(Key::Escape);
            h.run();
        } else {
            click(&mut h, "Close");
        }
        assert!(h.query_by_label("Annotate Schematic").is_none());
        assert_eq!(h.state().session.revision(), revision);
        assert!(Arc::ptr_eq(&after_change, &h.state().session.snapshot().unwrap()));
    }
}

/// With parts selected on the canvas, the Selection scope previews and applies only those parts
/// in one undo step; without a selection the scope is not offered.
#[test]
fn annotate_selection_scope_renames_only_the_selected_parts() {
    let (mut h, sheets) = fixture();
    open(&mut h);
    assert!(h.query_by_label_contains("Selection:").is_none());
    click(&mut h, "Close");

    let project = h.state().session.project().unwrap();
    let placeholder = project.all_symbols().find(|unit| project.component(unit).unwrap().reference() == "C?").unwrap().id();
    h.state_mut().views.active.schematic.selection = pcbcraft_engine::selection::Selection::one_symbol(placeholder);
    h.run();
    let revision = h.state().session.revision();
    open(&mut h);
    click(&mut h, "Selection: 1 part");
    h.get_by_label(&format!("C? → C1 · {}", sheets.shown));
    assert!(h.query_by_label(&format!("R? → R2 · {}", sheets.shown)).is_none());
    assert!(h.query_by_label(&format!("D? → D1 · {}", sheets.other)).is_none());
    assert_eq!(h.state().session.revision(), revision);

    click(&mut h, "Annotate");
    assert_eq!(references(&h), ["C1", "D?", "R1", "R?"]);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.get_by_label("Annotated 1 part. Undo restores the previous designators.");
    click(&mut h, "Close");
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(references(&h), ["C?", "D?", "R1", "R?"]);
}

/// Build a two-branch merge fixture where two resistors share `R5`, plus an untouched `R1`
/// and `R?`, decoded through the native split-document reader.
fn duplicate_merge_harness(first_locked: bool, second_locked: bool) -> (Harness<'static, PcbApp>, String) {
    let mut base = pcbcraft_engine::Session::default();
    base.apply("project.new", &json!({})).unwrap();
    let sheet = base.project().unwrap().sheet_target().id();
    let sheet_name = base.project().unwrap().sheets().next().unwrap().name.to_owned();
    for (x_mm, reference, locked) in [(0, "R1", false), (10, "R?", false), (20, "R5", first_locked), (40, "R6", second_locked)] {
        let rev = base.revision();
        base.apply(PLACE_SYMBOL, &json!({"sheet":sheet,"definition":"resistor","x_nm":x_mm * 1_000_000,"y_nm":0,"expected_revision":rev})).unwrap();
        let symbol = base.project().unwrap().symbols().last().unwrap().id();
        let rev = base.revision();
        base.apply(
            SET_SYMBOL_FIELDS,
            &json!({"sheet":sheet,"symbol":symbol,"reference":reference,"designator_locked":locked,"value":"fixture","expected_revision":rev}),
        )
        .unwrap();
    }
    let mut docs = pcbcraft_engine::persistence::encode_documents(base.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[pcbcraft_engine::persistence::ENTRY_POINT]).unwrap();
    entry["components"][3]["reference"] = json!("R5");
    docs.insert(pcbcraft_engine::persistence::ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    let loaded = pcbcraft_engine::persistence::decode_documents(&docs).unwrap();

    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    let app = h.state_mut();
    app.home = false;
    app.session.open_snapshot(loaded);
    app.views.sync(&app.session);
    h.run();
    (h, sheet_name)
}

/// A proposed rename cannot enable Annotate while other parts outside the selection share
/// a designator. Both ordinary and renumber previews point to a project-wide repair.
#[test]
fn annotate_selection_blocks_renames_for_outside_duplicates() {
    let (mut h, sheet_name) = duplicate_merge_harness(false, false);
    let project = h.state().session.project().unwrap();
    let placeholder = project.all_symbols().find(|unit| project.component(unit).unwrap().reference() == "R?").unwrap().id();
    h.state_mut().views.active.schematic.selection = pcbcraft_engine::selection::Selection::one_symbol(placeholder);
    h.run();
    let revision = h.state().session.revision();
    open(&mut h);
    click(&mut h, "Selection: 1 part");
    for renumber in [false, true] {
        if renumber {
            click(&mut h, "Renumber all unlocked part instances");
        }
        h.get_by_label(&format!("R? → R2 · {sheet_name}"));
        h.get_by_label("R5 is used by 2 parts outside this scope. Choose Entire project and Reset duplicates only.");
        assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
        assert_eq!(h.state().session.revision(), revision);
    }
    click(&mut h, "Entire project");
    click(&mut h, "Reset duplicates only");
    h.get_by_label(&format!("R5 → R2 · {sheet_name}"));
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);
}

/// Opening a merged project with duplicate `R5` shows a persistent notice that survives saving,
/// opens Annotate in Reset duplicates only mode, repairs only the duplicate in one undo step,
/// clears the notice, and restores both bytes and notice on Undo.
#[test]
fn annotate_duplicate_notice_persists_across_save_and_repairs_via_reset_duplicates_only() {
    let (mut h, sheet_name) = duplicate_merge_harness(false, false);
    let expected_notice = "Duplicate references: R5 (2 parts). Open Analyze → Annotate and enable Reset duplicates only to repair them.";
    assert!(h.query_all_by_label(expected_notice).next().is_some());
    h.get_by_label("Repair duplicates…");

    // Saving a project while duplicates remain is allowed and never hides the notice.
    let saved_with_dup = pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let reopened_with_dup = pcbcraft_engine::persistence::decode_documents(&saved_with_dup).unwrap();
    assert_eq!(reopened_with_dup.duplicate_references().len(), 1);
    h.state_mut().file_notice = Some("Project saved".into());
    h.run();
    assert!(h.query_all_by_label(expected_notice).next().is_some());

    // Clicking Repair duplicates… opens Annotate with Reset duplicates only already enabled.
    let before_bytes = pcbcraft_engine::persistence::encode_packed(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Repair duplicates…");
    h.get_by_label("Annotate Schematic");
    assert_eq!(h.get_by_label("Reset duplicates only").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(h.get_by_label("Renumber all unlocked part instances").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    h.get_by_label(&format!("R5 → R2 · {sheet_name}"));
    assert!(h.query_by_label(&format!("R? → R2 · {sheet_name}")).is_none());
    assert!(h.query_by_label(&format!("R? → R3 · {sheet_name}")).is_none());

    // Renumber all unlocked and Reset duplicates only are mutually exclusive in the UI.
    click(&mut h, "Renumber all unlocked part instances");
    assert_eq!(h.get_by_label("Renumber all unlocked part instances").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(h.get_by_label("Reset duplicates only").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    click(&mut h, "Reset duplicates only");
    assert_eq!(h.get_by_label("Reset duplicates only").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(h.get_by_label("Renumber all unlocked part instances").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    h.get_by_label(&format!("R5 → R2 · {sheet_name}"));

    // Apply commits in one undo step and clears the persistent notice.
    click(&mut h, "Annotate");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(references(&h), ["R1", "R2", "R5", "R?"]);
    h.get_by_label("Annotated 1 part. Undo restores the previous designators.");
    click(&mut h, "Close");
    assert!(h.query_all_by_label(expected_notice).next().is_none());
    assert!(h.query_by_label("Repair duplicates…").is_none());

    // Saving and reopening the repaired project keeps no duplicates and no notice.
    let saved_clean = pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let reopened_clean = pcbcraft_engine::persistence::decode_documents(&saved_clean).unwrap();
    assert!(reopened_clean.duplicate_references().is_empty());

    // One undo restores exact pre-repair bytes and brings the notice back.
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(pcbcraft_engine::persistence::encode_packed(h.state().session.snapshot().unwrap()).unwrap(), before_bytes);
    assert!(h.query_all_by_label(expected_notice).next().is_some());
}

/// Two locked parts sharing `R5` show a conflict error in Reset duplicates only mode and keep
/// Annotate disabled until one is unlocked.
#[test]
fn annotate_reset_duplicates_flags_two_locked_parts_as_conflict() {
    let (mut h, sheet_name) = duplicate_merge_harness(true, true);
    let revision = h.state().session.revision();
    click(&mut h, "Repair duplicates…");
    h.get_by_label(&format!("R5 is locked on more than one of 2 parts · {sheet_name}. Unlock all but one before repairing duplicates."));
    h.get_by_label("Fix the errors listed below before annotating.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);
}

/// Open PCB Analyze, focus the annotation action and activate it with Enter.
fn open_board_annotation(h: &mut Harness<'_, PcbApp>) {
    click_tab(h, "Analyze");
    h.get_by_label("Annotate by Board Position").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Annotate(_)));
    wait_for_board_preview(h);
}

/// Wait for the result of the native worker, not an assumed number of repaint frames.
fn wait_for_board_preview(h: &mut Harness<'_, PcbApp>) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    h.step();
    while h.query_by_label("Preparing board annotation…").is_some() {
        assert!(std::time::Instant::now() < until, "board preview did not finish");
        std::thread::yield_now();
        h.step();
    }
}

/// Close an untouched board review directly, but protect each independently edited board option.
#[test]
fn board_annotation_cancel_protects_board_options() {
    let mut h = harness();
    h.set_size(egui::vec2(1000., 700.));
    h.state_mut().start_new_project_in(Workspace::Board);
    h.run();
    let revision = h.state().session.revision();
    open_board_annotation(&mut h);
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));

    for option in ["side", "prefix", "renumber"] {
        open_board_annotation(&mut h);
        match option {
            "side" => {
                h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Board side").click();
                h.run();
                click(&mut h, "Bottom only");
            }
            "prefix" => replace_text_field(&mut h, "Prefix starts (e.g. R=100, C=200)", "R=100"),
            _ => click(&mut h, "Renumber all unlocked part instances"),
        }
        click(&mut h, "Close");
        click(&mut h, "Keep editing");
        click(&mut h, "Close");
        click(&mut h, "Discard annotation");
        assert!(matches!(h.state().dialog, Dialog::None));
    }
    assert_eq!(h.state().session.revision(), revision);
}

/// Closing an edited board annotation dialog after the project opening changes must close
/// immediately rather than trapping the modal open without a discard button.
#[test]
fn board_annotation_dialog_closes_edited_options_after_project_change() {
    for (trigger_confirm, use_escape) in [(false, false), (false, true), (true, false)] {
        let mut h = harness();
        h.set_size(egui::vec2(1000., 700.));
        h.state_mut().start_new_project_in(Workspace::Board);
        h.run();
        open_board_annotation(&mut h);
        replace_text_field(&mut h, "Prefix starts (e.g. R=100, C=200)", "R=100");
        if trigger_confirm {
            click(&mut h, "Close");
            h.get_by_label("Discard annotation");
        }
        let app = h.state_mut();
        app.session.apply("project.new", &json!({})).unwrap();
        app.views.sync(&app.session);
        h.run();
        let after_change = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        h.get_by_label("The project changed. Close this review and open Annotate again.");
        assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
        if use_escape {
            h.key_press(Key::Escape);
            h.run();
        } else {
            click(&mut h, "Close");
        }
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(h.state().session.revision(), revision);
        assert!(Arc::ptr_eq(&after_change, &h.state().session.snapshot().unwrap()));
    }
}

/// Put the existing resistor on the PCB with a name board numbering will change.
fn place_resistor_on_board(h: &mut Harness<'_, PcbApp>) {
    {
        let app = h.state_mut();
        let project = app.session.project().unwrap();
        let component = project.components().next().unwrap().id();
        let symbol = project.symbols()[0].id();
        let package = project.footprint_catalog().into_iter().find(|package| package.id == "resistor-0603").unwrap();
        for (command, mut params) in [
            (SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R42","value":"fixture"})),
            (
                ASSIGN_FOOTPRINT,
                json!({"component":component,"library":package.library,"definition":package.id,
                "definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
            ),
            (PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0})),
        ] {
            params["expected_revision"] = json!(app.session.revision());
            app.session.apply(command, &params).unwrap();
        }
        app.views.active.switch(Workspace::Board, &app.session);
    }
    h.run();
}

/// Withhold receipt while the user switches from all sides to bottom. The top-side
/// R42 rename must never re-enable Annotate, even if its worker already finished.
#[test]
fn board_side_change_during_preparation_never_enables_the_old_rename() {
    let mut h = harness();
    h.set_size(egui::vec2(1100., 700.));
    resistor_with_board_at_origin(&mut h);
    place_resistor_on_board(&mut h);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let view = h.state().views.active.id();
    h.state_mut().begin_annotation(view).unwrap();
    let Dialog::Annotate(edit) = &mut h.state_mut().dialog else { panic!("expected annotation dialog") };
    edit.hold_completion = true;
    h.run();
    h.get_by_label("Preparing board annotation…");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Board side").click();
    h.run();
    click(&mut h, "Bottom only");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    let Dialog::Annotate(edit) = &mut h.state_mut().dialog else { panic!("expected annotation dialog") };
    edit.hold_completion = false;
    wait_for_board_preview(&mut h);
    h.get_by_label("No unlocked designators need to change.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
}

/// A short PCB host can reach the keyboard entry, review a placed part and publish its rename.
#[test]
fn board_analyze_keyboard_annotation_previews_and_applies_in_a_short_host() {
    let mut h = harness();
    h.set_size(egui::vec2(1100., 350.));
    resistor_with_board_at_origin(&mut h);
    place_resistor_on_board(&mut h);
    let revision = h.state().session.revision();
    open_board_annotation(&mut h);
    assert_eq!(h.state().session.revision(), revision);
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());
    click(&mut h, "Annotate");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().reference(), "R1");
    h.get_by_label("Annotated 1 part. Undo restores the previous designators.");
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().reference(), "R42");
}

/// The PCB review explains capped overlaps, where to edit saved ranges, and both board line kinds.
#[test]
fn board_annotation_review_shows_bounded_overlaps_and_where_to_fix_them() {
    let mut h = harness();
    h.set_size(egui::vec2(1320., 900.));
    resistor_with_board_at_origin(&mut h);
    place_resistor_on_board(&mut h);
    let session = &mut h.state_mut().session;
    let root = session.project().unwrap().sheet_target().id();
    session.apply("sheet.rename", &json!({"sheet":root,"name":"First","expected_revision":session.revision()})).unwrap();
    session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"sheet":root,"x_nm":20_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    for i in 1..17 {
        session.apply("sheet.create", &json!({"name":format!("Peer {i}"),"expected_revision":session.revision()})).unwrap();
    }
    let sheets: Vec<_> = session.project().unwrap().sheets().map(|sheet| sheet.target.id()).collect();
    for sheet in sheets {
        session
            .apply(
                "annotate.set_sheet_ranges",
                &json!({"sheet":sheet,"expected_revision":session.revision(),
            "ranges":[{"prefix":"C","start":100,"end":110}]}),
            )
            .unwrap();
    }
    let revision = session.revision();
    h.run();
    open_board_annotation(&mut h);
    h.get_by_label("Edit the listed sheets’ saved ranges in Schematic → Analyze → Annotate.");
    h.get_by_label("More range overlaps are not shown. Fix the listed ranges and preview again.");
    h.get_by_label("Saved ranges overlap: First (C 100–110) and Peer 1 (C 100–110).");
    h.get_by_label("Resolve 129 errors to continue.");
    h.get_by_label("Top · R42 → R1 · First");
    h.get_by_label("First: R2 is not on the board (unchanged).");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);
}

/// Schematic Analyze → Annotate offers Board position when a board exists (and hides it without
/// one), keeps sheet and selection scope controls, invalidates the old schematic preview on source
/// switch, and applies sheet-scoped board order in one undo step without touching outside sheets.
#[test]
fn schematic_analyze_board_source_previews_and_applies_sheet_scope() {
    let (mut without_board, _) = fixture();
    open(&mut without_board);
    assert!(without_board.query_by_role_and_label(egui::accesskit::Role::ComboBox, "Order source").is_none());

    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().start_new_project_in(Workspace::Board);
    {
        let app = h.state_mut();
        app.views.active.switch(Workspace::Schematic, &app.session);
        let revision = app.session.revision();
        app.session.apply(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision})).unwrap();
    }
    h.run();
    let Some(crate::editor_view::DocumentTarget::Sheet(shown)) = h.state().views.active.target() else { panic!("the view shows no sheet") };
    let (shown_name, other) = {
        let project = h.state().session.project().unwrap();
        let shown_name = project.sheets().find(|sheet| sheet.target == shown).unwrap().name.to_owned();
        let other = project.sheets().map(|sheet| sheet.target).find(|target| *target != shown).unwrap();
        (shown_name, other)
    };
    part(&mut h, shown.id(), "resistor", 0, "R10");
    part(&mut h, shown.id(), "resistor", 20, "R20");
    part(&mut h, other.id(), "resistor", 0, "R30");

    let (r10_id, r20_id, r30_id, r20_symbol) = {
        let app = h.state_mut();
        let project = app.session.project().unwrap();
        let package = project.footprint_catalog().into_iter().find(|package| package.id == "resistor-0603").unwrap();
        let component_by_ref = |reference: &str| project.components().find(|component| component.reference() == reference).unwrap().id();
        let r10 = component_by_ref("R10");
        let r20 = component_by_ref("R20");
        let r30 = component_by_ref("R30");
        let r20_symbol = project.all_symbols().find(|unit| project.component(unit).unwrap().reference() == "R20").unwrap().id();
        // Reverse X order on the board relative to schematic, and put outside sheet R30 leftmost.
        for (component, x_nm) in [(r30.clone(), -10_000_000_i64), (r20.clone(), 0), (r10.clone(), 10_000_000)] {
            for (command, mut params) in [
                (
                    ASSIGN_FOOTPRINT,
                    json!({"component":component,"library":package.library,"definition":package.id,
                    "definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
                ),
                (PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x_nm,"y_nm":0})),
            ] {
                params["expected_revision"] = json!(app.session.revision());
                app.session.apply(command, &params).unwrap();
            }
        }
        (r10, r20, r30, r20_symbol)
    };
    h.state_mut().views.active.schematic.selection = pcbcraft_engine::selection::Selection::one_symbol(r20_symbol);
    h.run();

    let revision = h.state().session.revision();
    open(&mut h);
    let sheet_tab = format!("Current sheet: {shown_name}");
    click(&mut h, &sheet_tab);
    click(&mut h, "Renumber all unlocked part instances");
    h.get_by_label(&format!("R10 → R1 · {shown_name}"));
    h.get_by_label(&format!("R20 → R2 · {shown_name}"));
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());

    // Switching Order source to Board position must invalidate the schematic preview immediately
    // while keeping both the Current sheet and Selection scope controls available.
    let Dialog::Annotate(edit) = &mut h.state_mut().dialog else { panic!("expected annotation dialog") };
    edit.hold_completion = true;
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Order source").click();
    h.run();
    click(&mut h, "Board position");
    h.get_by_label("Preparing board annotation…");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    h.get_by_label(&sheet_tab);
    h.get_by_label("Selection: 1 part");

    let Dialog::Annotate(edit) = &mut h.state_mut().dialog else { panic!("expected annotation dialog") };
    edit.hold_completion = false;
    wait_for_board_preview(&mut h);
    h.get_by_label(&format!("Top · R20 → R1 · {shown_name}"));
    h.get_by_label(&format!("Top · R10 → R2 · {shown_name}"));
    assert!(h.query_by_label_contains("R30").is_none());
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);

    click(&mut h, "Annotate");
    assert_eq!(h.state().session.revision(), revision + 1);
    let ref_of = |h: &Harness<'_, PcbApp>, id: &str| {
        h.state().session.project().unwrap().components().find(|component| component.id() == id).unwrap().reference().to_owned()
    };
    assert_eq!(ref_of(&h, &r20_id), "R1");
    assert_eq!(ref_of(&h, &r10_id), "R2");
    assert_eq!(ref_of(&h, &r30_id), "R30");

    click(&mut h, "Close");
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(ref_of(&h, &r20_id), "R20");
    assert_eq!(ref_of(&h, &r10_id), "R10");
    assert_eq!(ref_of(&h, &r30_id), "R30");
}
