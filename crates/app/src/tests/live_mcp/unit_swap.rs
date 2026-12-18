use super::*;
use pcbcraft_engine::{CONNECT_PINS, SWAP_UNITS, library::sources, schematic::SymbolPlacement, sheets::CREATE_SHEET};

/// Build through the same commands used to edit a project. Background candidates and wires
/// contribute to both whole-project preparation and the chooser, but are not on screen.
pub(crate) fn wired_units(h: &mut Harness<'_, PcbApp>, background: usize) -> [SymbolPlacement; 2] {
    new_project(h);
    let session = &mut h.state_mut().session;
    let mut symbol: Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json")).unwrap();
    for terminal in symbol["terminals"].as_array_mut().unwrap() {
        match terminal["id"].as_str().unwrap() {
            "1" | "6" => terminal["name"] = json!("OUT"),
            "2" | "5" => terminal["name"] = json!("IN"),
            _ => {}
        }
    }
    for unit in symbol["units"].as_array_mut().unwrap() {
        unit["swap_group"] = json!("amplifiers");
    }
    symbol["units"][1]["drawing"] = symbol["units"][0]["drawing"].clone();
    session
        .execute(
            sources::LOAD,
            &json!({"source":"swap-test","documents":{
                "library.json":include_str!("../../../../../examples/native-parts/library.json"),
                "symbols/dual.json":symbol.to_string(),
            }}),
        )
        .unwrap();
    let definition = session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let digest = sources::symbol_digest(&definition).unwrap();
    let root = session.project().unwrap().sheet_target();
    let place = |session: &mut pcbcraft_engine::Session, sheet: pcbcraft_engine::SheetTarget, unit, x, y| {
        session
            .apply(
                PLACE_SYMBOL,
                &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,
        "definition_digest":digest,"sheet":sheet.id(),"unit":unit,"x_nm":x,"y_nm":y,"auto_heal":false,"expected_revision":session.revision()}),
            )
            .unwrap();
    };
    place(session, root, "a", 0_i64, 0_i64);
    let owner = session.project().unwrap().symbols()[0].component_id();
    session
        .apply(pcbcraft_engine::PLACE_UNIT, &json!({"component":owner,"unit":"b","x_nm":25_400_000,"y_nm":0,"expected_revision":session.revision()}))
        .unwrap();
    let symbols = session.project().unwrap().symbols();
    let pair = [symbols[0].clone(), symbols[1].clone()];
    let wire = |session: &mut pcbcraft_engine::Session, sheet: pcbcraft_engine::SheetTarget, id: String, from, to| {
        session
            .apply(
                CONNECT_PINS,
                &json!({"sheet":sheet.id(),"from":{"symbol":id,"terminal":from},
        "to":{"symbol":id,"terminal":to},"expected_revision":session.revision()}),
            )
            .unwrap();
    };
    wire(session, root, pair[0].id(), "1", "2");
    wire(session, root, pair[1].id(), "5", "6");
    if background != 0 {
        session.apply(CREATE_SHEET, &json!({"name":"Background","expected_revision":session.revision()})).unwrap();
        let sheet = session.project().unwrap().sheets().nth(1).unwrap().target;
        for i in 0..background as i64 {
            place(session, sheet, "a", (i % 32) * 25_400_000, (i / 32) * 25_400_000);
        }
        let ids: Vec<_> = session.project().unwrap().for_sheet(sheet).unwrap().symbols().iter().map(|s| s.id()).take(128).collect();
        for id in ids {
            wire(session, sheet, id, "1", "2");
        }
    }
    h.run();
    pair
}

/// Wait only for a visible dialog state; count frame work, not worker wait time.
fn until_visible(h: &mut Harness<'_, PcbApp>, label: &str) -> Duration {
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut max = Duration::ZERO;
    while h.query_by_label(label).is_none() && Instant::now() < deadline {
        let frame = Instant::now();
        h.step();
        max = max.max(frame.elapsed());
        thread::sleep(Duration::from_millis(2));
    }
    assert!(h.query_by_label(label).is_some(), "no {label}");
    max
}

/// Open, select, preview, reject and commit from the keyboard in the real editor.
#[test]
fn swap_units_editor_keyboard_and_large_chooser() {
    let mut h = harness();
    let [a, b] = wired_units(&mut h, 512);
    let initial = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().views.active.schematic.selection = crate::Selection::one_symbol(a.id());
    for key in [Key::Escape, Key::Enter] {
        let started = Instant::now();
        h.key_press_modifiers(Modifiers::ALT, Key::U);
        h.step();
        let opening = started.elapsed();
        let choices = until_visible(&mut h, "Use Up or Down to choose, Enter to swap, or Esc to cancel.");
        // A destination at the end of the background sheet must not mount an off-screen widget.
        let sheet = initial.sheets().nth(1).unwrap().target;
        let offscreen = initial.for_sheet(sheet).unwrap();
        let tail = offscreen.symbols().iter().max_by_key(|symbol| symbol.display_reference(&offscreen.reference(symbol))).unwrap();
        let label = format!("{} — Background", tail.display_reference(&offscreen.reference(tail)));
        assert!(h.query_by_label(&label).is_none());
        let started = Instant::now();
        h.key_press(Key::ArrowDown);
        h.step();
        let choosing = started.elapsed();
        let started = Instant::now();
        h.step();
        let choosing = choosing.max(started.elapsed());
        let preparing_or_ready = h.query_by_label("Preparing unit swap…").is_some()
            || h.query_by_label("Wires stay in place. Review any PCB net changes separately.").is_some();
        assert!(preparing_or_ready, "expected preparing or preview state after ArrowDown");
        assert_eq!(h.state().session.revision(), revision);
        assert!(Arc::ptr_eq(&initial, &h.state().session.snapshot().unwrap()));
        let preview = until_visible(&mut h, "Wires stay in place. Review any PCB net changes separately.");
        assert_eq!(h.state().session.revision(), revision);
        assert!(Arc::ptr_eq(&initial, &h.state().session.snapshot().unwrap()));
        let started = Instant::now();
        h.key_press(key);
        h.step();
        let confirming = started.elapsed();
        let max_frame = opening.max(choices).max(choosing).max(preview).max(confirming);
        eprintln!(
            "unit_swap_editor_frames opening_us={} choices_us={} choosing_us={} preview_us={} confirming_us={}",
            opening.as_micros(),
            choices.as_micros(),
            choosing.as_micros(),
            preview.as_micros(),
            confirming.as_micros(),
        );
        assert!(max_frame < Duration::from_secs(5), "editor frame exceeded 5s liveness ceiling: {max_frame:?}");
        assert!(!matches!(h.state().dialog, crate::Dialog::SwapUnits(_)));
    }
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().symbols()[0].unit_id(), b.unit_id());
    h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&initial, &h.state().session.snapshot().unwrap()));
}

/// Authenticated live swaps require the stated command API version before doing preparation.
#[test]
fn swap_units_live_checks_command_api_version() {
    use pcbcraft_engine::command_api::COMMAND_API_VERSION;

    let mut h = harness();
    let [a, b] = wired_units(&mut h, 0);
    let (port, token) = connect(&mut h);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let preview = |version| {
        json!({"command":SWAP_UNITS,"version":version,"inspect":false,"params":{
            "a":{"part_instance":a.component_id(),"unit":"a"},"b":{"part_instance":b.component_id(),"unit":"b"},
            "expected_revision":revision,"dry_run":true
        }})
    };
    let refused = tool(&mut h, (port, &token), "execute", preview(COMMAND_API_VERSION + 1));
    assert_eq!(refused["structuredContent"]["error"]["code"], "version_mismatch");
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    let accepted = payload(tool(&mut h, (port, &token), "execute", preview(COMMAND_API_VERSION)));
    assert_eq!(accepted["revision"], revision);
    assert_eq!(accepted["changes"][0]["to_part"], b.component_id());
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Verify authenticated Remote dispatch, no-op preview, one undo and bounded frame work.
#[test]
fn swap_units_live_large_project_keeps_frames_responsive() {
    let mut h = harness();
    let [a, b] = wired_units(&mut h, 512);
    let (port, token) = connect(&mut h);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let request = |dry_run| {
        json!({"command":SWAP_UNITS,"inspect":false,"params":{
        "a":{"part_instance":a.component_id(),"unit":"a"},"b":{"part_instance":b.component_id(),"unit":"b"},
        "expected_revision":revision,"dry_run":dry_run}})
    };
    let (result, preview_frame) = timed_tool(&mut h, (port, &token), "execute", request(true));
    let preview = payload(result);
    assert_eq!(preview["revision"], revision);
    assert_eq!(preview["changes"][0]["to_part"], b.component_id());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let (result, apply_frame) = timed_tool(&mut h, (port, &token), "execute", request(false));
    let applied = payload(result);
    assert_eq!(applied["changes"], preview["changes"]);
    assert_eq!(applied["revision"], revision + 1);
    let after = h.state().session.snapshot().unwrap();
    assert_eq!(after.symbols()[0].unit_id(), b.unit_id());
    let stale = tool(&mut h, (port, &token), "execute", request(false));
    assert_eq!(stale["structuredContent"]["error"]["code"], "stale_revision");
    assert!(Arc::ptr_eq(&after, &h.state().session.snapshot().unwrap()));
    h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert!(preview_frame > Duration::ZERO && apply_frame > Duration::ZERO);
    eprintln!("unit_swap_live_frames preview_us={} apply_us={}", preview_frame.as_micros(), apply_frame.as_micros());
    assert!(preview_frame.max(apply_frame) < Duration::from_secs(5), "preview {preview_frame:?}, apply {apply_frame:?}");
}
