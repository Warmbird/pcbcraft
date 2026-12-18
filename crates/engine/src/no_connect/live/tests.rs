use super::*;
use crate::{
    CONNECT_PINS, DELETE_WIRE, DRAW_WIRE, MOVE_SYMBOL, PLACE_SYMBOL, PLACE_UNIT, Session,
    authoring::{Action, Item, Kind, Primitive},
    library,
    no_connect::SET,
    schematic::{AlternatePinFunction, GRID_NM},
};
use serde_json::{Value, json};
use std::fmt::Write as _;

/// Reset every test work counter before measuring one check.
fn reset_counters() {
    CONNECTIVITY_BUILDS.set(0);
    PART_RECOMPUTES.set(0);
    APPEARANCE_RESOLVES.set(0);
    PIN_TRANSFORMS.set(0);
}

/// A new project with `count` resistors on a 32-column grid, placed through the shared command.
fn resistors(count: i64) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for i in 0..count {
        let (x, y) = ((i % 32) * 20_320_000, (i / 32) * 20_320_000);
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":y,"expected_revision":s.revision()})).unwrap();
    }
    s
}

/// The live report and a fresh full check of the session's snapshot, as JSON bytes.
fn both(live: &mut Live, s: &Session) -> (Vec<u8>, Vec<u8>) {
    let p = s.project().unwrap();
    (serde_json::to_vec(&live.check(p, s.revision())).unwrap(), serde_json::to_vec(&p.check_no_connects(s.revision())).unwrap())
}

/// Bus entries change dangling contacts without changing any wire or junction.
#[test]
fn bus_entry_and_undo_refresh_cached_wire_ends() {
    let mut s = resistors(0);
    let g = GRID_NM;
    let from = json!({"x_nm":6 * g,"y_nm":-2 * g});
    let to = json!({"x_nm":6 * g,"y_nm":-8 * g});
    s.apply(DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":s.revision()})).unwrap();
    let mut live = Live::default();
    assert_eq!(live.check(s.project().unwrap(), s.revision()).wire_findings.len(), 2);
    s.apply(crate::buses::PLACE_ENTRY, &json!({"x_nm":4 * g,"y_nm":0,"direction":"up_right","expected_revision":s.revision()})).unwrap();
    let report = live.check(s.project().unwrap(), s.revision());
    assert_eq!((report.wire_findings.len(), report.total_errors), (1, 0));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(live.check(s.project().unwrap(), s.revision()).wire_findings.len(), 2);
    assert_eq!(live.runs(), Runs { full: 1, incremental: 2 });
}

/// Wire one resistor's first pin to an open end.
fn stub(s: &mut Session, symbol: usize) {
    let pin = s.project().unwrap().symbols()[symbol].terminals()[0];
    let at = s.project().unwrap().terminal_position(pin).unwrap();
    let to = json!({"x_nm": at.x_nm - 5_080_000, "y_nm": at.y_nm});
    s.apply(DRAW_WIRE, &json!({"from":pin.inspect(),"to":to,"bends":[],"expected_revision":s.revision()})).unwrap();
}

/// Wiring, marking and unmarking on a plain sheet use the affected set, and every report equals
/// a fresh full check, including the findings of parts the edit did not touch.
#[test]
fn plain_edits_are_incremental_and_match_a_full_check() {
    let mut s = resistors(3);
    let mut live = Live::default();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs(), Runs { full: 1, incremental: 0 });
    stub(&mut s, 1);
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    let p = s.snapshot().unwrap();
    let target = p.no_connect_target(p.symbols()[2].terminals()[1]).unwrap();
    s.apply(SET, &json!({"target":target,"marked":true,"expected_revision":s.revision()})).unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    s.apply("edit.undo", &json!({})).unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    s.apply("edit.redo", &json!({})).unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    let unchanged = both(&mut live, &s);
    assert_eq!(unchanged.0, unchanged.1);
    assert_eq!(live.runs(), Runs { full: 1, incremental: 5 });
}

/// Edits whose reach is not proven local (net labels, sheet list changes, project swaps,
/// alternate pin functions, power symbols, multi-unit parts, sheet symbols and resets) fall back
/// to a full check while keeping byte parity with `check_no_connects`.
#[test]
fn unproven_changes_fall_back_to_a_full_check() {
    let mut s = resistors(2);
    let mut live = Live::default();
    both(&mut live, &s);
    assert_eq!(live.runs(), Runs { full: 1, incremental: 0 });

    // Net label add + undo.
    s.apply(crate::net_labels::ADD, &json!({"name":"VIN","style":"global","x_nm":-40_640_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs(), Runs { full: 2, incremental: 0 });
    s.apply("edit.undo", &json!({})).unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 3);

    // Power symbol placement + undo.
    let gnd = s.libraries().latest_symbol("power", "gnd").unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "library": "power",
            "definition": "gnd",
            "definition_revision": gnd.revision(),
            "definition_digest": library::sources::symbol_digest(&gnd).unwrap(),
            "value": "GND",
            "x_nm": 40 * GRID_NM,
            "y_nm": 0,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 4);
    s.apply("edit.undo", &json!({})).unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 5);

    // Sheet creation + sheet symbol (`subsheets`) placement + undo.
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":s.revision()})).unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 6);
    let targets = s.project().unwrap().sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    s.apply(
        crate::hierarchy::PLACE_SHEET,
        &json!({"sheet":targets[0].id(),"child":targets[1].id(),"x_nm":40 * GRID_NM,"y_nm":20 * GRID_NM,"expected_revision":s.revision()}),
    )
    .unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 7);
    s.apply("edit.undo", &json!({})).unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 8);

    // Multi-unit part placement (unit a, then unit b).
    let docs: BTreeMap<String, String> = [
        ("library.json".into(), include_str!("../../../../../examples/native-parts/library.json").into()),
        ("symbols/dual-amplifier.json".into(), include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json").into()),
    ]
    .into_iter()
    .collect();
    s.apply(library::sources::LOAD, &json!({"source":"native","documents":docs})).unwrap();
    let dual = s.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "sheet": targets[0].id(),
            "library": "parts-demo",
            "definition": "dual-amplifier",
            "definition_revision": dual.revision(),
            "definition_digest": library::sources::symbol_digest(&dual).unwrap(),
            "unit": "a",
            "x_nm": 60 * GRID_NM,
            "y_nm": 0,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 9);
    let dual_part = s.project().unwrap().for_sheet(targets[0]).unwrap().symbols().last().unwrap().component_id();
    s.apply(
        PLACE_UNIT,
        &json!({"sheet":targets[0].id(),"component":dual_part,"unit":"b","x_nm":80 * GRID_NM,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 10);

    // Project swap, alternate pin-function selection (`pin_functions`), and explicit reset.
    let item = {
        let item = Item::new(Kind::Symbol).unwrap();
        let mut pin = item.objects[&1].clone();
        let Primitive::Pin { name, electrical_type, alternates, .. } = &mut pin else { panic!("expected starter pin") };
        *name = Some("GPIO".into());
        *electrical_type = ElectricalType::Bidirectional;
        *alternates = vec![AlternatePinFunction { name: "ADC_IN".into(), electrical_type: ElectricalType::Input }];
        let mut editor = crate::authoring::Session::new(item, false).unwrap();
        editor.execute(0, Action::Replace { object: 1, primitive: pin }).unwrap();
        editor.snapshot()
    };
    let manifest = crate::authoring::publishing::new_library("synthetic", "Synthetic", "MIT OR Apache-2.0").unwrap();
    let published = crate::authoring::publishing::prepare_copy(item, &manifest).unwrap();
    let published_item = published.item();
    let mut mcu_docs = published.documents().clone();
    mcu_docs.insert("library.json".into(), manifest);
    s.apply("project.new", &json!({})).unwrap();
    s.execute(library::sources::LOAD, &json!({"source":"mcu","documents":mcu_docs})).unwrap();
    let mcu_def = s.libraries().symbol(&published_item.library, &published_item.id, published_item.revision).unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "library": published_item.library,
            "definition": published_item.id,
            "definition_revision": published_item.revision,
            "definition_digest": library::sources::symbol_digest(&mcu_def).unwrap(),
            "x_nm": 0,
            "y_nm": 0,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 11);
    let mcu_part = s.project().unwrap().symbols()[0].component_id();
    s.apply(crate::pin_functions::SET, &json!({"target":{"part":mcu_part,"terminal":"1"},"function":"ADC_IN","expected_revision":s.revision()}))
        .unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 12);
    s.apply("edit.undo", &json!({})).unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs().full, 13);

    live.reset();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs(), Runs { full: 14, incremental: 0 });
}

/// Past the detailed-list limit, the incremental report keeps the same prefix, totals and
/// truncation flag as a full check, after an edit early in identity order.
#[test]
fn truncated_reports_match_after_an_incremental_edit() {
    let mut s = resistors(140);
    let mut live = Live::default();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    let full: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(full["total_findings"], 280);
    assert_eq!(full["truncated"], true);
    stub(&mut s, 0);
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs(), Runs { full: 1, incremental: 1 });
    let after: Value = serde_json::from_slice(&a).unwrap();
    assert_eq!(after["total_findings"], 280);
    assert_eq!(after["wire_findings"], json!([]));
}

/// Shared symbol pin contacts form a net without a wire; incremental checks must not treat them
/// as externally connected until a wire actually reaches the net.
#[test]
fn shared_symbol_contacts_match_full_check_across_incremental_edits() {
    let text = r#"(kicad_sch (version 20231120)
        (lib_symbols (symbol "L:Stack" (property "Reference" "U")
          (symbol "Stack_1_1"
            (pin passive line (at 0 0 0) (length 2.54) (number "1"))
            (pin passive line (at 0 0 0) (length 2.54) (number "2")))))
        (symbol (lib_id "L:Stack") (at 0 0 0) (unit 1) (property "Reference" "U1"))
        (symbol (lib_id "L:Stack") (at 20 0 0) (unit 1) (property "Reference" "U2")))"#;
    let mut s = Session::default();
    s.open_snapshot(crate::kicad_import::import(text, "Shared contacts").unwrap().project);
    let mut live = Live::default();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    let initial: Value = serde_json::from_slice(&a).unwrap();
    assert_eq!(initial["total_findings"], 4);

    stub(&mut s, 0);
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs(), Runs { full: 1, incremental: 1 });
    let wired: Value = serde_json::from_slice(&a).unwrap();
    // Both pins at the shared contact are now wired, plus one dangling wire end = 3 findings.
    assert_eq!(wired["total_findings"], 3);

    s.apply("edit.undo", &json!({})).unwrap();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs(), Runs { full: 1, incremental: 2 });
    let undone: Value = serde_json::from_slice(&a).unwrap();
    assert_eq!(undone["total_findings"], 4);
}

/// On a single 1,000-part sheet, wire-end marks skip connectivity and part recomputation, moves
/// update only placement locations, and wiring edits recompute only the touched part(s).
#[test]
fn single_sheet_thousand_part_edits_recompute_only_touched_parts() {
    let mut s = resistors(1_000);
    let mut live = Live::default();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs(), Runs { full: 1, incremental: 0 });

    // Drawing one stub wire touches only part 0.
    stub(&mut s, 0);
    reset_counters();
    let inc = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 1);
    assert_eq!(PART_RECOMPUTES.get(), 1);
    assert_eq!(inc, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 1 });

    // Marking and unmarking a wire end updates only wire_entries (0 connectivity builds, 0 parts).
    let junction = s.project().unwrap().wire_end_targets().next().unwrap().0;
    s.apply(SET, &json!({"target": junction, "marked": true, "expected_revision": s.revision()})).unwrap();
    reset_counters();
    let inc = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 0);
    assert_eq!(PART_RECOMPUTES.get(), 0);
    assert_eq!(inc, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 2 });

    s.apply(SET, &json!({"target": junction, "marked": false, "expected_revision": s.revision()})).unwrap();
    reset_counters();
    let inc = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 0);
    assert_eq!(PART_RECOMPUTES.get(), 0);
    assert_eq!(inc, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 3 });

    // Moving an unwired resistor (visible in the first 256 findings) updates only its location.
    let moved_sym = s.project().unwrap().symbols()[1].clone();
    s.apply(
        MOVE_SYMBOL,
        &json!({
            "symbol": moved_sym.id(),
            "x_nm": moved_sym.position.x_nm,
            "y_nm": moved_sym.position.y_nm + 5_080_000,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    reset_counters();
    let inc = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 0);
    assert_eq!(PART_RECOMPUTES.get(), 0);
    assert_eq!(inc, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 4 });

    // Connecting two unwired resistors recomputes only those two parts; deleting the wire does too.
    let p = s.snapshot().unwrap();
    let from = p.symbols()[10].terminals()[1];
    let to = p.symbols()[11].terminals()[0];
    s.apply(CONNECT_PINS, &json!({"from": from.inspect(), "to": to.inspect(), "expected_revision": s.revision()})).unwrap();
    reset_counters();
    let inc = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 1);
    assert_eq!(PART_RECOMPUTES.get(), 2);
    assert_eq!(inc, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 5 });

    let wire_id = s.project().unwrap().wires().last().unwrap().id();
    s.apply(DELETE_WIRE, &json!({"wire": wire_id, "expected_revision": s.revision()})).unwrap();
    reset_counters();
    let inc = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 1);
    assert_eq!(PART_RECOMPUTES.get(), 2);
    assert_eq!(inc, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 6 });

    // Marking one pin recomputes only that part and skips sheet connectivity.
    let target = s.project().unwrap().no_connect_target(s.project().unwrap().symbols()[2].terminals()[0]).unwrap();
    s.apply(SET, &json!({"target": target, "marked": true, "expected_revision": s.revision()})).unwrap();
    reset_counters();
    let inc = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 0);
    assert_eq!(PART_RECOMPUTES.get(), 1);
    assert_eq!(inc, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 7 });

    // Changing only `generated_legs` (unused by no-connect checks) skips connectivity and parts.
    let mut with_leg = (*s.snapshot().unwrap()).clone();
    Arc::make_mut(&mut with_leg.sheets)[0].generated_legs = Arc::new(Vec::new());
    reset_counters();
    let inc = serde_json::to_vec(&live.check(&with_leg, s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 0);
    assert_eq!(PART_RECOMPUTES.get(), 0);
    assert_eq!(inc, serde_json::to_vec(&with_leg.check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 8 });
}

/// High-pin-count symbols past `MAX_FINDINGS` resolve appearances lazily only for retained
/// detailed records and transform each touched large symbol at most once per assembly.
#[test]
fn high_pin_count_past_findings_cap_resolves_appearances_lazily_and_matches_full() {
    let mut pins = String::new();
    for i in 0..400_i32 {
        let x = f64::from((i % 20) - 10) * 2.54;
        let y = f64::from((i / 20) - 10) * 2.54;
        writeln!(pins, "(pin passive line (at {x:.2} {y:.2} 0) (length 2.54) (number \"{}\"))", i + 1).unwrap();
    }
    let text = format!(
        "(kicad_sch (version 20231120)\n\
         (lib_symbols (symbol \"L:Big\" (property \"Reference\" \"U\")\n\
           (symbol \"Big_1_1\"\n{pins})))\n\
         (symbol (lib_id \"L:Big\") (at 0 0 0) (unit 1) (property \"Reference\" \"U1\"))\n\
         (symbol (lib_id \"L:Big\") (at 100 0 0) (unit 1) (property \"Reference\" \"U2\"))\n\
         (symbol (lib_id \"L:Big\") (at 200 0 0) (unit 1) (property \"Reference\" \"U3\")))"
    );
    let mut s = Session::default();
    s.open_snapshot(crate::kicad_import::import(&text, "High pin count").unwrap().project);
    let mut live = Live::default();

    reset_counters();
    let inc_report = live.check(s.project().unwrap(), s.revision());
    assert_eq!(APPEARANCE_RESOLVES.get(), MAX_FINDINGS);
    assert_eq!(PIN_TRANSFORMS.get(), 400);
    assert_eq!(inc_report.total_findings, 1_200);
    assert_eq!(inc_report.findings.len(), MAX_FINDINGS);
    assert!(inc_report.truncated);

    reset_counters();
    let full_report = s.project().unwrap().check_no_connects(s.revision());
    assert_eq!(APPEARANCE_RESOLVES.get(), MAX_FINDINGS);
    assert_eq!(PIN_TRANSFORMS.get(), 400);
    assert_eq!(serde_json::to_vec(&inc_report).unwrap(), serde_json::to_vec(&full_report).unwrap());

    // Wire pin 1 of U1: recomputes only U1 and keeps appearance/transform work bounded.
    stub(&mut s, 0);
    reset_counters();
    let inc = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(PART_RECOMPUTES.get(), 1);
    assert_eq!(APPEARANCE_RESOLVES.get(), MAX_FINDINGS);
    assert_eq!(PIN_TRANSFORMS.get(), 400);
    assert_eq!(inc, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 1 });

    // Mark pin 2 of U1: 0 connectivity builds, 1 part recompute, +1 marker appearance resolve.
    let target = s.project().unwrap().no_connect_target(s.project().unwrap().symbols()[0].terminals()[1]).unwrap();
    s.apply(SET, &json!({"target": target, "marked": true, "expected_revision": s.revision()})).unwrap();
    reset_counters();
    let inc = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 0);
    assert_eq!(PART_RECOMPUTES.get(), 1);
    assert_eq!(APPEARANCE_RESOLVES.get(), MAX_FINDINGS + 1);
    assert_eq!(PIN_TRANSFORMS.get(), 400);
    assert_eq!(inc, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 2 });

    // Move unwired U2: 0 connectivity builds, 0 part recomputes, exact match.
    let u2 = s.project().unwrap().symbols()[1].clone();
    s.apply(
        MOVE_SYMBOL,
        &json!({"symbol": u2.id(), "x_nm": u2.position.x_nm, "y_nm": u2.position.y_nm + 5_080_000, "expected_revision": s.revision()}),
    )
    .unwrap();
    reset_counters();
    let inc = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 0);
    assert_eq!(PART_RECOMPUTES.get(), 0);
    assert_eq!(APPEARANCE_RESOLVES.get(), MAX_FINDINGS + 1);
    assert_eq!(PIN_TRANSFORMS.get(), 400);
    assert_eq!(inc, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 3 });
}

/// Wire-end markers and edits on one sheet of a 10-sheet, 1,000-part schematic stay incremental,
/// touch only the affected part/wire-end, and match a fresh full check byte for byte.
#[test]
fn wire_end_marks_and_large_multi_sheet_incremental_edits_match_full_check() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for n in 1..10 {
        s.apply(crate::sheets::CREATE_SHEET, &json!({"name": format!("Sheet {n}"), "expected_revision": s.revision()})).unwrap();
    }
    let targets = s.project().unwrap().sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    for sheet in &targets {
        for i in 0..100_i64 {
            s.apply(
                PLACE_SYMBOL,
                &json!({
                    "definition": "resistor",
                    "sheet": sheet.id(),
                    "x_nm": (i % 10) * 20_320_000,
                    "y_nm": (i / 10) * 20_320_000,
                    "expected_revision": s.revision(),
                }),
            )
            .unwrap();
        }
    }
    let mut live = Live::default();
    let (a, b) = both(&mut live, &s);
    assert_eq!(a, b);
    assert_eq!(live.runs(), Runs { full: 1, incremental: 0 });

    // Draw a stub on sheet 0 and mark its dangling wire end.
    let sheet0 = targets[0];
    let p = s.snapshot().unwrap();
    let pin = p.for_sheet(sheet0).unwrap().symbols()[0].terminals()[0];
    let at = p.for_sheet(sheet0).unwrap().terminal_position(pin).unwrap();
    s.apply(
        DRAW_WIRE,
        &json!({
            "sheet": sheet0.id(),
            "from": pin.inspect(),
            "to": {"x_nm": at.x_nm - 5_080_000, "y_nm": at.y_nm},
            "bends": [],
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    reset_counters();
    let inc_bytes = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 1);
    assert_eq!(PART_RECOMPUTES.get(), 1);
    let full_bytes = serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap();
    assert_eq!(inc_bytes, full_bytes);
    assert_eq!(live.runs(), Runs { full: 1, incremental: 1 });

    let junction = s.project().unwrap().for_sheet(sheet0).unwrap().wire_end_targets().next().unwrap().0;
    s.apply(SET, &json!({"target": junction, "marked": true, "expected_revision": s.revision()})).unwrap();
    reset_counters();
    let inc_bytes = serde_json::to_vec(&live.check(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(CONNECTIVITY_BUILDS.get(), 0);
    assert_eq!(PART_RECOMPUTES.get(), 0);
    assert_eq!(inc_bytes, serde_json::to_vec(&s.project().unwrap().check_no_connects(s.revision())).unwrap());
    assert_eq!(live.runs(), Runs { full: 1, incremental: 2 });
}
