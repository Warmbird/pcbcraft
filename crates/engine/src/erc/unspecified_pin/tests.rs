#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::{
    CONNECT_PINS, DRAW_WIRE, PLACE_SYMBOL, PLACE_UNIT, Session, SheetTarget,
    erc::{self, RUN},
    hierarchy::{ADD_LABEL, CREATE_CHILD},
    library,
    net_labels::ADD as ADD_NET_LABEL,
    no_connect::SET as SET_NO_CONNECT,
    persistence::encode_documents,
    pin_functions::SET as SET_PIN_FUNCTION,
    schematic::{Point, Terminal, WireEndpoint},
};
use serde_json::{Value, json};
use std::sync::Arc;

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params.as_object_mut().unwrap().insert("expected_revision".into(), json!(session.revision()));
    session.apply(command, &params).unwrap();
}

fn pin_of(session: &Session, sheet: SheetTarget, symbol_idx: usize, number: &str) -> Terminal {
    session
        .project()
        .unwrap()
        .for_sheet(sheet)
        .unwrap()
        .symbols()
        .get(symbol_idx)
        .unwrap()
        .terminals()
        .into_iter()
        .find(|terminal| terminal.number() == number)
        .unwrap()
}

fn wire_endpoints(session: &mut Session, sheet: SheetTarget, from: WireEndpoint, to: WireEndpoint) {
    let projection = session.project().unwrap().for_sheet(sheet).unwrap();
    let from_pt = projection.endpoint_position(from).unwrap();
    let to_pt = projection.endpoint_position(to).unwrap();
    let bends =
        if from_pt.x_nm != to_pt.x_nm && from_pt.y_nm != to_pt.y_nm { vec![Point { x_nm: from_pt.x_nm, y_nm: to_pt.y_nm }] } else { Vec::new() };
    apply(session, DRAW_WIRE, json!({"sheet": sheet.id(), "from": from.inspect(), "to": to.inspect(), "bends": bends, "auto_heal": false}));
}

/// Load a minimal single-unit symbol with `(pin_id, electrical_type)` pins into `"erc-uns-test"`.
fn load_typed_symbol(session: &mut Session, id: &str, pins: &[(&str, &str)]) -> String {
    let terminals: Vec<Value> = pins.iter().map(|(pin_id, ty)| json!({"id": pin_id, "electrical_type": ty})).collect();
    let half = (pins.len() / 2) as i64;
    let unit_pins: Vec<Value> =
        pins.iter().enumerate().map(|(idx, (pin_id, _))| json!({"terminal": pin_id, "at_nm": [0, (idx as i64 - half) * 1_270_000]})).collect();
    let min_y = -half * 1_270_000 - 1_270_000;
    let max_y = (pins.len().saturating_sub(1) as i64 - half) * 1_270_000 + 1_270_000;
    let symbol = json!({
        "format": "pcbcraft-symbol/1",
        "id": id,
        "revision": 1,
        "name": id,
        "reference_prefix": "U",
        "default_value": id,
        "terminals": terminals,
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, min_y], "max_nm": [2_540_000, max_y]}],
            "pins": unit_pins,
        }],
    });
    session
        .execute(
            library::sources::LOAD,
            &json!({
                "source": format!("erc-uns-{id}"),
                "documents": {
                    "library.json": r#"{"format":"pcbcraft-library/1","id":"erc-uns-test","name":"ERC unspecified test","license":"MIT OR Apache-2.0"}"#,
                    format!("symbols/{id}.json"): symbol.to_string(),
                }
            }),
        )
        .unwrap();
    let definition = session.libraries().symbol("erc-uns-test", id, 1).unwrap();
    library::sources::symbol_digest(&definition).unwrap()
}

fn place_typed_symbol(session: &mut Session, sheet: SheetTarget, id: &str, digest: &str, x_nm: i64, y_nm: i64) -> usize {
    let index = session.project().unwrap().for_sheet(sheet).unwrap().symbols().len();
    apply(
        session,
        PLACE_SYMBOL,
        json!({
            "sheet": sheet.id(),
            "library": "erc-uns-test",
            "definition": id,
            "definition_revision": 1,
            "definition_digest": digest,
            "x_nm": x_nm,
            "y_nm": y_nm,
        }),
    );
    index
}

fn place_power_symbol(session: &mut Session, sheet: SheetTarget, id: &str, value: &str, x_nm: i64, y_nm: i64) -> usize {
    let index = session.project().unwrap().for_sheet(sheet).unwrap().symbols().len();
    let definition = session.libraries().latest_symbol("power", id).unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    apply(
        session,
        PLACE_SYMBOL,
        json!({
            "sheet": sheet.id(),
            "library": "power",
            "definition": id,
            "definition_revision": definition.revision(),
            "definition_digest": digest,
            "value": value,
            "x_nm": x_nm,
            "y_nm": y_nm,
        }),
    );
    index
}

/// Two connected `unspecified` pins on one part yield two warnings (one per pin), an unconnected
/// third `unspecified` pin yields none (both bare and marked no-connect), `pin_conflict` emits
/// zero pairwise warnings, and running ERC is read-only and byte-identical.
#[test]
fn two_connected_unspecified_pins_on_one_part_yield_two_warnings_and_unconnected_yields_none() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    let digest = load_typed_symbol(&mut session, "tri-uns", &[("1", "unspecified"), ("2", "unspecified"), ("3", "unspecified")]);
    let u1 = place_typed_symbol(&mut session, sheet, "tri-uns", &digest, 0, 0);
    let r1 = session.project().unwrap().symbols().len();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 50_800_000, "y_nm": -10_160_000}));
    let r2 = session.project().unwrap().symbols().len();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 50_800_000, "y_nm": 10_160_000}));

    let u1_p1 = pin_of(&session, sheet, u1, "1");
    let u1_p2 = pin_of(&session, sheet, u1, "2");
    let r1_p1 = pin_of(&session, sheet, r1, "1");
    let r2_p1 = pin_of(&session, sheet, r2, "1");
    apply(&mut session, CONNECT_PINS, json!({"from": u1_p1.inspect(), "to": r1_p1.inspect()}));
    apply(&mut session, CONNECT_PINS, json!({"from": u1_p2.inspect(), "to": r2_p1.inspect()}));

    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let bytes_before = encode_documents(Arc::clone(&before)).unwrap();
    let inspect_before = session.inspect();

    let first = serde_json::to_vec(&session.execute(RUN, &json!({})).unwrap()).unwrap();
    let second = serde_json::to_vec(&session.execute(RUN, &json!({})).unwrap()).unwrap();
    assert_eq!(first, second, "repeated runs on one revision must serialize to identical bytes");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes_before);
    assert_eq!(session.inspect(), inspect_before);

    let (erc_report, status) = session.erc_report().unwrap();
    assert_eq!(status, erc::Status::Current);
    assert_eq!(erc_report.pin_conflict().unwrap().total_findings, 0, "no pairwise unspecified warnings");
    let report = erc_report.unspecified_pin().unwrap();
    assert_eq!(report.total_findings, 2);
    assert_eq!(report.warning_count, 2);
    assert!(!report.truncated);
    assert_eq!(report.findings.len(), 2);

    let part_id = session.project().unwrap().symbols()[u1].component_id();
    let terminals: Vec<_> = report.findings.iter().map(|f| f.target.terminal.as_str()).collect();
    assert_eq!(terminals, ["1", "2"]);
    for finding in &report.findings {
        assert_eq!(finding.rule, RULE_ID);
        assert_eq!(finding.severity, ConflictSeverity::Warning);
        assert_eq!(finding.target.part, part_id);
        assert_eq!(finding.reference, "U1");
        assert_eq!(finding.key, format!("{RULE_ID}/{part_id}/{}", finding.target.terminal));
        assert_eq!(finding.reason, REASON);
        assert_eq!(finding.appearances.len(), 1);
        assert_eq!(finding.appearances[0].sheet, sheet);
        assert!(!finding.net.is_empty());
    }

    // Marking the unconnected third `unspecified` pin as no-connect still yields zero warning for it.
    apply(&mut session, SET_NO_CONNECT, json!({"target": {"part": part_id, "terminal": "3"}, "marked": true}));
    let after_mark = session.project().unwrap().check_unspecified_pins(session.revision());
    assert_eq!(after_mark.total_findings, 2);
    assert_eq!(after_mark.findings.iter().map(|f| f.target.terminal.as_str()).collect::<Vec<_>>(), ["1", "2"]);
}

/// One connected `unspecified` pin wired to multiple peers (`output`, `input`, `passive`, and a
/// second instance of the same symbol definition) yields exactly one warning per connected
/// `unspecified` pin — never one per peer, never aggregated per part definition, and never
/// pairwise warnings in `pin_conflict`.
#[test]
fn one_connected_unspecified_pin_with_multiple_peers_yields_one_warning_per_pin() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    let digest = load_typed_symbol(&mut session, "single-uns", &[("SIG", "unspecified")]);
    let u1 = place_typed_symbol(&mut session, sheet, "single-uns", &digest, 0, 0);
    let op = session.project().unwrap().symbols().len();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "op-amp", "x_nm": 50_800_000, "y_nm": 0}));
    let r1 = session.project().unwrap().symbols().len();
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 101_600_000, "y_nm": 0}));

    let u1_sig = pin_of(&session, sheet, u1, "SIG");
    let op_out = pin_of(&session, sheet, op, "OUT");
    let op_in = pin_of(&session, sheet, op, "+");
    let r1_p1 = pin_of(&session, sheet, r1, "1");
    // Visit pins from left to right so no wire retraces a segment with auto-heal disabled.
    wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(u1_sig), WireEndpoint::Terminal(op_in));
    wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(op_in), WireEndpoint::Terminal(op_out));
    wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(op_out), WireEndpoint::Terminal(r1_p1));

    let erc_one = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(erc_one.pin_conflict().unwrap().total_findings, 0, "no pairwise unspecified warnings");
    let report_one = erc_one.unspecified_pin().unwrap();
    assert_eq!(report_one.total_findings, 1, "one connected unspecified pin with 3 peers must yield 1 warning");
    assert_eq!(report_one.warning_count, 1);
    assert_eq!(report_one.findings[0].reference, "U1");
    assert_eq!(report_one.findings[0].target.terminal, "SIG");

    // Place a second instance of the SAME symbol definition and wire its `unspecified` pin to the
    // same net: must yield 2 warnings (one per connected pin, zero per-part-definition aggregation).
    let u2 = place_typed_symbol(&mut session, sheet, "single-uns", &digest, 0, 50_800_000);
    let u2_sig = pin_of(&session, sheet, u2, "SIG");
    wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(u2_sig), WireEndpoint::Terminal(u1_sig));

    let erc_two = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(erc_two.pin_conflict().unwrap().total_findings, 0, "unspecified:unspecified must not emit pairwise warnings");
    let report_two = erc_two.unspecified_pin().unwrap();
    assert_eq!(report_two.total_findings, 2);
    assert_eq!(report_two.warning_count, 2);
    let refs: Vec<_> = report_two.findings.iter().map(|f| f.reference.as_str()).collect();
    assert_eq!(refs, ["U1", "U3"]);

    // Two independent waiver keys share one net. Changing membership invalidates both,
    // even if the net's names and the two pins' own functions did not change.
    for finding in &report_two.findings {
        apply(&mut session, erc::waivers::WAIVE, json!({"finding": {"key": finding.key}, "reason": "Accepted library pin"}));
    }
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = crate::persistence::decode_documents(&saved).unwrap();
    let waived = erc::run(&reopened, session.revision());
    assert_eq!(waived.waived.len(), 2);
    assert_eq!(waived.unspecified_pin().unwrap().total_findings, 0);
    let u3 = place_typed_symbol(&mut session, sheet, "single-uns", &digest, 0, 76_200_000);
    let u3_sig = pin_of(&session, sheet, u3, "SIG");
    wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(u2_sig), WireEndpoint::Terminal(u3_sig));
    let changed = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(changed.unspecified_pin().unwrap().total_findings, 3);
    assert_eq!(changed.stale_waivers.len(), 2);
    assert!(changed.stale_waivers.iter().all(|waiver| waiver.status == erc::waivers::Stale::Changed));
}

/// Wiring an `unspecified` pin to a `no_connect` pin keeps the default `unspecified:no_connect`
/// error in `pin_conflict` AND reports one warning for the connected `unspecified` pin.
#[test]
fn wired_no_connect_and_unspecified_emits_both_conflict_error_and_unspecified_warning() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    let uns_digest = load_typed_symbol(&mut session, "uns-a", &[("1", "unspecified")]);
    let nc_digest = load_typed_symbol(&mut session, "nc-b", &[("1", "no_connect")]);
    let u_uns = place_typed_symbol(&mut session, sheet, "uns-a", &uns_digest, 0, 0);
    let u_nc = place_typed_symbol(&mut session, sheet, "nc-b", &nc_digest, 50_800_000, 0);

    let p_uns = pin_of(&session, sheet, u_uns, "1");
    let p_nc = pin_of(&session, sheet, u_nc, "1");
    apply(&mut session, CONNECT_PINS, json!({"from": p_uns.inspect(), "to": p_nc.inspect()}));

    let report = erc::run(session.project().unwrap(), session.revision());
    let conflicts = report.pin_conflict().unwrap();
    assert_eq!(conflicts.total_findings, 1);
    assert_eq!(conflicts.error_count, 1);
    assert_eq!(conflicts.warning_count, 0);
    assert_eq!(conflicts.findings[0].cell, "unspecified:no_connect");

    let unspecified = report.unspecified_pin().unwrap();
    assert_eq!(unspecified.total_findings, 1);
    assert_eq!(unspecified.warning_count, 1);
    assert_eq!(unspecified.findings[0].reference, "U1");

    // An authored marker on the wired pin must not suppress either independent rule.
    let target = &unspecified.findings[0].target;
    apply(&mut session, SET_NO_CONNECT, json!({"target": target, "marked": true}));
    let marked = erc::run(session.project().unwrap(), session.revision());
    assert!(marked.no_connect().unwrap().findings.iter().any(|item| item.rule == "no_connect_connected"));
    assert_eq!(marked.pin_conflict().unwrap().error_count, 1);
    assert_eq!(marked.unspecified_pin().unwrap().warning_count, 1);
}

/// Named contacts, dangling wire stubs, hierarchical child-sheet wires and power-rail wiring
/// all count as connected; bare pins, bus labels, and power-behavior symbols themselves do not.
#[test]
fn connection_modes_and_power_symbol_exclusion() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target();

    let uns_digest = load_typed_symbol(&mut session, "uns-pin", &[("1", "unspecified")]);

    // 1) Named contact (local net label placed directly on the pin tip, no wire) -> connected.
    let u_label = place_typed_symbol(&mut session, parent, "uns-pin", &uns_digest, 0, 0);
    let label_pt = session.project().unwrap().for_sheet(parent).unwrap().symbols()[u_label].pins()[0];
    apply(
        &mut session,
        ADD_NET_LABEL,
        json!({"sheet": parent.id(), "name": "SIG_DIRECT", "style": "local", "x_nm": label_pt.x_nm, "y_nm": label_pt.y_nm}),
    );

    // 2) Dangling wire stub attached to an `unspecified` pin -> connected.
    let u_stub = place_typed_symbol(&mut session, parent, "uns-pin", &uns_digest, 0, 25_400_000);
    let stub_pin = pin_of(&session, parent, u_stub, "1");
    apply(
        &mut session,
        DRAW_WIRE,
        json!({"sheet": parent.id(), "from": stub_pin.inspect(), "to": {"x_nm": 12_700_000, "y_nm": 25_400_000}, "bends": []}),
    );

    // 3) Component `unspecified` pin wired to bundled `GND` power symbol -> connected (1 warning for component, 0 for GND).
    let u_gnd = place_typed_symbol(&mut session, parent, "uns-pin", &uns_digest, 0, 50_800_000);
    let gnd = place_power_symbol(&mut session, parent, "gnd", "GND", 25_400_000, 50_800_000);
    let u_gnd_pin = pin_of(&session, parent, u_gnd, "1");
    let gnd_pin = pin_of(&session, parent, gnd, "1");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(u_gnd_pin), WireEndpoint::Terminal(gnd_pin));

    // 4) Bare `unspecified` pin with a non-contact bus label -> NOT connected.
    let u_bus = place_typed_symbol(&mut session, parent, "uns-pin", &uns_digest, 0, 76_200_000);
    let bus_pt = session.project().unwrap().for_sheet(parent).unwrap().symbols()[u_bus].pins()[0];
    apply(&mut session, ADD_NET_LABEL, json!({"sheet": parent.id(), "name": "D[0..3]", "style": "bus", "x_nm": bus_pt.x_nm, "y_nm": bus_pt.y_nm}));

    // 5) Custom power-behavior symbol whose power terminal has electrical_type `unspecified`, wired
    //    to a resistor -> skipped (power symbols act as net labels, not component pins).
    let pwr_symbol = json!({
        "format": "pcbcraft-symbol/2",
        "id": "pwr-uns",
        "revision": 1,
        "name": "Power Unspecified",
        "reference_prefix": "PWR",
        "default_value": "VAUX",
        "behavior": {"type": "power", "terminal": "1"},
        "terminals": [{"id": "1", "electrical_type": "unspecified"}],
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-1_270_000, -1_270_000], "max_nm": [1_270_000, 1_270_000]}],
            "pins": [{"terminal": "1", "at_nm": [0, 0]}],
        }],
    });
    session
        .execute(
            library::sources::LOAD,
            &json!({
                "source": "erc-uns-pwr",
                "documents": {
                    "library.json": r#"{"format":"pcbcraft-library/1","id":"erc-uns-pwr","name":"ERC power test","license":"MIT OR Apache-2.0"}"#,
                    "symbols/pwr-uns.json": pwr_symbol.to_string(),
                }
            }),
        )
        .unwrap();
    let pwr_def = session.libraries().symbol("erc-uns-pwr", "pwr-uns", 1).unwrap();
    let pwr_digest = library::sources::symbol_digest(&pwr_def).unwrap();
    let pwr_idx = session.project().unwrap().for_sheet(parent).unwrap().symbols().len();
    apply(
        &mut session,
        PLACE_SYMBOL,
        json!({
            "sheet": parent.id(),
            "library": "erc-uns-pwr",
            "definition": "pwr-uns",
            "definition_revision": 1,
            "definition_digest": pwr_digest,
            "value": "VAUX",
            "x_nm": 50_800_000,
            "y_nm": 76_200_000,
        }),
    );
    let r_idx = session.project().unwrap().for_sheet(parent).unwrap().symbols().len();
    apply(&mut session, PLACE_SYMBOL, json!({"sheet": parent.id(), "definition": "resistor", "x_nm": 76_200_000, "y_nm": 76_200_000}));
    let pwr_pin = pin_of(&session, parent, pwr_idx, "1");
    let r_pin = pin_of(&session, parent, r_idx, "1");
    wire_endpoints(&mut session, parent, WireEndpoint::Terminal(pwr_pin), WireEndpoint::Terminal(r_pin));

    // 6) Hierarchical child sheet: `unspecified` pin wired to a hierarchical label -> connected.
    apply(&mut session, CREATE_CHILD, json!({"sheet": parent.id(), "name": "Sub", "x_nm": 101_600_000, "y_nm": 0}));
    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    let u_child = place_typed_symbol(&mut session, child, "uns-pin", &uns_digest, 0, 0);
    apply(&mut session, ADD_LABEL, json!({"sheet": child.id(), "name": "SUB_SIG", "direction": "input", "x_nm": 25_400_000, "y_nm": 0}));
    let child_label = session.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let child_pin = pin_of(&session, child, u_child, "1");
    wire_endpoints(&mut session, child, WireEndpoint::Terminal(child_pin), WireEndpoint::Label(child_label));

    let report = session.project().unwrap().check_unspecified_pins(session.revision());
    assert_eq!(report.total_findings, 4, "expected direct label, wire stub, GND wire, and child hierarchy pin: {:?}", report.findings);
    let parts: Vec<_> = report.findings.iter().map(|f| f.reference.as_str()).collect();
    assert_eq!(parts, ["U1", "U2", "U3", "U5"]);
    assert_eq!(report.findings[0].net, "SIG_DIRECT");
    assert_eq!(report.findings[2].net, "GND");
    assert_eq!(report.findings[3].appearances[0].sheet, child);
}

/// Alternate pin functions govern whether a connected pin is effectively `unspecified`:
/// selecting a typed alternate clears the warning; selecting an `unspecified` alternate raises it.
#[test]
fn effective_pin_alternate_function_controls_warning() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    let symbol = json!({
        "format": "pcbcraft-symbol/5",
        "id": "alt-uns",
        "revision": 1,
        "name": "Alternate Unspecified",
        "reference_prefix": "U",
        "default_value": "ALT",
        "terminals": [
            {
                "id": "1",
                "name": "P1",
                "electrical_type": "unspecified",
                "alternates": [{"name": "RX", "electrical_type": "input"}]
            },
            {
                "id": "2",
                "name": "P2",
                "electrical_type": "input",
                "alternates": [{"name": "RAW", "electrical_type": "unspecified"}]
            }
        ],
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, -2_540_000], "max_nm": [2_540_000, 2_540_000]}],
            "pins": [
                {
                    "terminal": "1",
                    "at_nm": [5_080_000, -1_270_000],
                    "appearance": {"orientation": "left", "length_nm": 2_540_000, "style": "line", "show_name": true, "show_number": true, "name_height_nm": 800_000, "number_height_nm": 650_000}
                },
                {
                    "terminal": "2",
                    "at_nm": [5_080_000, 1_270_000],
                    "appearance": {"orientation": "left", "length_nm": 2_540_000, "style": "line", "show_name": true, "show_number": true, "name_height_nm": 800_000, "number_height_nm": 650_000}
                }
            ],
        }],
    });
    session
        .execute(
            library::sources::LOAD,
            &json!({
                "source": "erc-uns-alt",
                "documents": {
                    "library.json": r#"{"format":"pcbcraft-library/1","id":"erc-uns-alt","name":"ERC alternate test","license":"MIT OR Apache-2.0"}"#,
                    "symbols/alt-uns.json": symbol.to_string(),
                }
            }),
        )
        .unwrap();
    let definition = session.libraries().symbol("erc-uns-alt", "alt-uns", 1).unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();

    apply(
        &mut session,
        PLACE_SYMBOL,
        json!({"library": "erc-uns-alt", "definition": "alt-uns", "definition_revision": 1, "definition_digest": digest, "x_nm": 0, "y_nm": 0}),
    );
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 50_800_000, "y_nm": -10_160_000}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 50_800_000, "y_nm": 10_160_000}));
    let u_p1 = pin_of(&session, sheet, 0, "1");
    let u_p2 = pin_of(&session, sheet, 0, "2");
    let r1_p1 = pin_of(&session, sheet, 1, "1");
    let r2_p1 = pin_of(&session, sheet, 2, "1");
    apply(&mut session, CONNECT_PINS, json!({"from": u_p1.inspect(), "to": r1_p1.inspect()}));
    apply(&mut session, CONNECT_PINS, json!({"from": u_p2.inspect(), "to": r2_p1.inspect()}));

    let part_id = session.project().unwrap().symbols()[0].component_id();

    let primary = session.project().unwrap().check_unspecified_pins(session.revision());
    assert_eq!(primary.total_findings, 1);
    assert_eq!(primary.findings[0].target.terminal, "1");
    assert_eq!(primary.findings[0].name.as_deref(), Some("P1"));

    apply(&mut session, SET_PIN_FUNCTION, json!({"target": {"part": part_id, "terminal": "1"}, "function": "RX"}));
    apply(&mut session, SET_PIN_FUNCTION, json!({"target": {"part": part_id, "terminal": "2"}, "function": "RAW"}));

    let switched = session.project().unwrap().check_unspecified_pins(session.revision());
    assert_eq!(switched.total_findings, 1);
    assert_eq!(switched.findings[0].target.terminal, "2");
    assert_eq!(switched.findings[0].name.as_deref(), Some("RAW"));

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = crate::persistence::decode_documents(&saved).unwrap();
    let restored = reopened.check_unspecified_pins(session.revision());
    assert_eq!(restored.total_findings, 1);
    assert_eq!(restored.findings[0].key, switched.findings[0].key);
    session.execute(RUN, &json!({})).unwrap();
    session.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(session.erc_report().unwrap().1, erc::Status::Stale);
    assert_eq!(session.project().unwrap().check_unspecified_pins(session.revision()).total_findings, 0);
    session.execute("edit.redo", &json!({})).unwrap();
    let redone = session.project().unwrap().check_unspecified_pins(session.revision());
    assert_eq!(redone.findings[0].key, switched.findings[0].key);
}

/// A shared logical `unspecified` pin drawn across multiple units of one part yields zero
/// warnings when bare and exactly one warning (with all unit appearances) when connected.
#[test]
fn multi_unit_shared_unspecified_pin_counts_once_and_preserves_appearances() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    let mut symbol: Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json")).unwrap();
    symbol["terminals"][2]["electrical_type"] = json!("unspecified");
    session
        .execute(
            library::sources::LOAD,
            &json!({
                "source": "erc-uns-multiunit",
                "documents": {
                    "library.json": r#"{"format":"pcbcraft-library/1","id":"uns-units","name":"ERC multi-unit unspecified","license":"MIT OR Apache-2.0"}"#,
                    "symbols/dual.json": symbol.to_string(),
                }
            }),
        )
        .unwrap();
    let definition = session.libraries().symbol("uns-units", "dual-amplifier", 1).unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();

    apply(
        &mut session,
        PLACE_SYMBOL,
        json!({"library": "uns-units", "definition": "dual-amplifier", "definition_revision": 1, "definition_digest": digest, "x_nm": 0, "y_nm": 0}),
    );
    let component_id = session.project().unwrap().symbols()[0].component_id();
    let unit_a_symbol = session.project().unwrap().symbols()[0].id();
    apply(&mut session, PLACE_UNIT, json!({"component": component_id, "unit": "b", "x_nm": 50_800_000, "y_nm": 0}));
    let unit_b_symbol = session.project().unwrap().symbols()[1].id();

    // Repeated bare appearances across units do not make the pin connected.
    assert_eq!(session.project().unwrap().check_unspecified_pins(session.revision()).total_findings, 0);

    // Wire Unit A's appearance to a resistor -> exactly 1 warning, carrying both unit appearances.
    apply(&mut session, PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": 25_400_000, "y_nm": -25_400_000}));
    let unit_a_pin = pin_of(&session, sheet, 0, "3");
    let r_pin = pin_of(&session, sheet, 2, "1");
    wire_endpoints(&mut session, sheet, WireEndpoint::Terminal(unit_a_pin), WireEndpoint::Terminal(r_pin));

    let report = session.project().unwrap().check_unspecified_pins(session.revision());
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.warning_count, 1);
    assert_eq!(report.findings[0].target.terminal, "3");
    let symbols: Vec<_> = report.findings[0].appearances.iter().map(|app| app.symbol.as_str()).collect();
    assert_eq!(symbols, [unit_a_symbol.as_str(), unit_b_symbol.as_str()]);
}

/// Reports cap detailed findings at `MAX_FINDINGS` while reporting exact totals and setting
/// `truncated = true` on both the rule report and the outer `erc::Report`.
#[test]
fn report_truncates_at_max_findings_with_exact_totals() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();

    let count = MAX_FINDINGS + 10;
    let digest = load_typed_symbol(&mut session, "one-uns", &[("1", "unspecified")]);

    for index in 0..count {
        let col = (index % 20) as i64;
        let row = (index / 20) as i64;
        let x_nm = col * 10_160_000;
        let y_nm = row * 10_160_000;
        let sym = place_typed_symbol(&mut session, sheet, "one-uns", &digest, x_nm, y_nm);
        let pin = pin_of(&session, sheet, sym, "1");
        apply(
            &mut session,
            DRAW_WIRE,
            json!({"sheet": sheet.id(), "from": pin.inspect(), "to": {"x_nm": x_nm + 2_540_000, "y_nm": y_nm}, "bends": []}),
        );
    }

    let erc_report = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(erc_report.pin_conflict().unwrap().total_findings, 0);
    let report = erc_report.unspecified_pin().unwrap();
    assert_eq!(report.total_findings, count);
    assert_eq!(report.warning_count, count);
    assert_eq!(report.findings.len(), MAX_FINDINGS);
    assert!(report.truncated);
    let rule = erc_report.rules.iter().find(|run| run.rule == RULE_ID).unwrap();
    assert_eq!(rule.total_findings, count);
    assert!(rule.truncated);
    assert_eq!(erc_report.total_errors(), 0);

    // A tighter transport budget drops trailing detail, not the warning count.
    let mut fitted = erc_report;
    let limit = serde_json::to_vec(&json!({"result": erc::budget::current(&fitted)})).unwrap().len() - 1;
    erc::budget::fit(&mut fitted, limit);
    let reduced = fitted.unspecified_pin().unwrap();
    assert_eq!(reduced.findings.len(), MAX_FINDINGS - 1);
    assert_eq!(reduced.warning_count, count);
}

/// An unspecified-pin warning can be waived and becomes stale if its net changes.
#[test]
fn unspecified_pin_warning_can_be_waived_until_its_net_changes() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();
    let digest = load_typed_symbol(&mut session, "waive-uns", &[("1", "unspecified")]);
    let sym = place_typed_symbol(&mut session, sheet, "waive-uns", &digest, 0, 0);
    let pin = pin_of(&session, sheet, sym, "1");
    let at = session.project().unwrap().for_sheet(sheet).unwrap().symbols()[sym].pins()[0];
    apply(
        &mut session,
        DRAW_WIRE,
        json!({"sheet": sheet.id(), "from": pin.inspect(), "to": {"x_nm": at.x_nm + 5_080_000, "y_nm": at.y_nm}, "bends": []}),
    );

    let before = erc::run(session.project().unwrap(), session.revision());
    let key = before.unspecified_pin().unwrap().findings[0].key.clone();
    apply(&mut session, erc::waivers::WAIVE, json!({"finding": {"key": key}, "reason": "Legacy library part"}));

    let waived = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(waived.unspecified_pin().unwrap().total_findings, 0);
    assert_eq!(waived.waived.len(), 1);
    assert!(matches!(&waived.waived[0].finding, erc::waivers::Finding::UnspecifiedPin(f) if f.key == key));
    assert_eq!(session.project().unwrap().check_unspecified_pins(session.revision()).total_findings, 1, "focused check ignores waivers");

    // Naming the net changes the circuit fingerprint, so the waiver becomes stale and the warning returns.
    apply(&mut session, ADD_NET_LABEL, json!({"sheet": sheet.id(), "name": "SIG_A", "style": "local", "x_nm": at.x_nm + 5_080_000, "y_nm": at.y_nm}));
    let changed = erc::run(session.project().unwrap(), session.revision());
    assert_eq!(changed.unspecified_pin().unwrap().total_findings, 1);
    assert!(changed.waived.is_empty());
    assert_eq!(changed.stale_waivers.len(), 1);
    assert_eq!(changed.stale_waivers[0].status, erc::waivers::Stale::Changed);
}
