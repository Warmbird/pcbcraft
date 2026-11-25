use super::*;
use crate::{CONNECT_PINS, DELETE_WIRE, DRAW_WIRE, PLACE_SYMBOL, no_connect::CHECK, persistence::encode_documents};

const NC_DEVICE_LIBRARY: &str = r#"{"format":"pcbcraft-library/1","id":"erc-nc","name":"ERC no-connect pin tests","license":"MIT OR Apache-2.0"}"#;
const NC_DEVICE_SYMBOL: &str = r#"{
  "format": "pcbcraft-symbol/1",
  "id": "nc-device",
  "revision": 1,
  "name": "Device with no-connect pin",
  "reference_prefix": "U",
  "default_value": "U",
  "terminals": [
    {"id": "1", "electrical_type": "passive"},
    {"id": "2", "electrical_type": "no_connect"}
  ],
  "units": [
    {
      "id": "main",
      "drawing": [
        {"type": "rect", "min_nm": [-2540000, -2540000], "max_nm": [2540000, 2540000]}
      ],
      "pins": [
        {"terminal": "1", "at_nm": [-5080000, 0]},
        {"terminal": "2", "at_nm": [5080000, 0]}
      ]
    }
  ]
}"#;

fn load_nc_device(s: &mut Session, symbol: &str) -> String {
    s.execute(
        "library.load_source",
        &json!({
            "source": "erc-nc",
            "documents": {
                "library.json": NC_DEVICE_LIBRARY,
                "symbols/nc-device.json": symbol,
            }
        }),
    )
    .unwrap();
    let definition = s.libraries().symbol("erc-nc", "nc-device", 1).unwrap();
    crate::library::sources::symbol_digest(&definition).unwrap()
}

fn place_nc_device(s: &mut Session, digest: &str, x_nm: i64, y_nm: i64) {
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "library": "erc-nc",
            "definition": "nc-device",
            "definition_revision": 1,
            "definition_digest": digest,
            "x_nm": x_nm,
            "y_nm": y_nm,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
}

/// Load the synthetic device (pin 1 passive, pin 2 no_connect) and place it beside a resistor.
fn nc_device_fixture() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let digest = load_nc_device(&mut s, NC_DEVICE_SYMBOL);
    place_nc_device(&mut s, &digest, 0, 0);
    s.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    s
}

/// A resistor with one pin wired to an open end: one unconnected pin and one dangling wire end.
fn stub() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let pin = s.project().unwrap().symbols()[0].terminals()[0];
    s.apply(DRAW_WIRE, &json!({"from":pin.inspect(),"to":{"x_nm":-25_400_000,"y_nm":0},"bends":[],"expected_revision":s.revision()})).unwrap();
    s
}

/// The registry has a fixed rule order, with stable ids and titles, and a run reports the rules
/// in registry order with exact per-rule and overall totals.
#[test]
fn registry_order_is_fixed_and_runs_follow_it() {
    let ids = rules().iter().map(|rule| rule.id).collect::<Vec<_>>();
    assert_eq!(ids, ["no_connect", "no_connect_pin_connected", "floating_wire", "floating_net_label", "floating_power_object"]);
    assert_eq!(rules()[0].title, "No-connect and unconnected pins");
    assert_eq!(rules()[1].title, "Connected no-connect pins");
    assert_eq!(rules()[2].title, "Floating wires");
    assert_eq!(rules()[3].title, "Floating net labels");
    assert_eq!(rules()[4].title, "Floating power objects");
    let s = stub();
    let report = run(s.project().unwrap(), s.revision());
    assert_eq!(report.rules.iter().map(|run| run.rule).collect::<Vec<_>>(), ids);
    assert_eq!(report.rules[0].title, rules()[0].title);
    assert_eq!(report.rules[0].total_findings, 2);
    assert!(!report.rules[0].truncated);
    for (rule_run, rule) in report.rules[1..].iter().zip(&rules()[1..]) {
        assert_eq!(rule_run.title, rule.title);
        assert_eq!(rule_run.total_findings, 0);
        assert!(!rule_run.truncated);
    }
    assert_eq!(report.total_findings, 2);
    assert_eq!(report.project, s.project().unwrap().id());
    assert_eq!(report.revision, s.revision());
}

/// Two runs on one revision give byte-identical JSON, through the function and the command.
#[test]
fn runs_on_one_revision_are_byte_identical() {
    let mut s = stub();
    let first = serde_json::to_vec(&run(s.project().unwrap(), s.revision())).unwrap();
    let second = serde_json::to_vec(&run(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(first, second);
    let ran = serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap();
    let again = serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap();
    assert_eq!(ran, again);
    let reply: Value = serde_json::from_slice(&ran).unwrap();
    assert_eq!(serde_json::to_vec(&reply["erc_report"]).unwrap(), serde_json::to_vec(&serde_json::from_slice::<Value>(&first).unwrap()).unwrap());
}

/// Findings in the ERC report keep the keys the focused check has always produced:
/// `<rule>/<part>/<terminal>` for pins and `<rule>/<junction>` for wire ends.
#[test]
fn report_findings_keep_the_existing_keys() {
    let s = stub();
    let p = s.project().unwrap();
    let symbol = &p.symbols()[0];
    let unwired = symbol.terminals()[1];
    let junction = p.wire_end_targets().next().unwrap().0.junction;
    let report = run(p, s.revision());
    let check = report.no_connect().unwrap();
    let keys = check.findings.iter().map(|f| f.key.clone()).chain(check.wire_findings.iter().map(|f| f.key.clone())).collect::<Vec<_>>();
    assert_eq!(keys, [format!("unconnected_pin/{}/{}", symbol.component_id(), unwired.number()), format!("dangling_wire/{junction}")]);
    let direct = p.check_no_connects(s.revision());
    let direct_keys = direct.findings.iter().map(|f| f.key.clone()).chain(direct.wire_findings.iter().map(|f| f.key.clone())).collect::<Vec<_>>();
    assert_eq!(keys, direct_keys);
    assert_eq!(serde_json::to_value(check).unwrap(), serde_json::to_value(&direct).unwrap());
}

/// `schematic.check_no_connects` still answers with exactly the bytes it always has. The
/// expected text is written out here; only the fixture's generated identities are filled in.
#[test]
fn check_no_connects_response_is_byte_compatible() {
    let mut s = stub();
    let p = s.snapshot().unwrap();
    let symbol = &p.symbols()[0];
    let unwired = symbol.terminals()[1];
    let at = p.terminal_position(unwired).unwrap();
    let (end, end_at) = p.wire_end_targets().next().unwrap();
    let sheet = text(&p.sheets().next().unwrap().target);
    let project = text(&p.id());
    let (part, terminal, symbol_id, wire) = (symbol.component_id(), unwired.number().to_owned(), symbol.id(), p.wires()[0].id());
    let revision = s.revision();
    let expected = format!(
        concat!(
            r#"{{"no_connect_check":{{"findings":[{{"appearances":[{{"at":{{"x_nm":{x},"y_nm":{y}}},"sheet":{sheet},"symbol":"{symbol_id}"}}],"#,
            r#""key":"unconnected_pin/{part}/{terminal}","rule":"unconnected_pin","severity":"warning","target":{{"part":"{part}","terminal":"{terminal}"}}}}],"#,
            r#""markers":[],"project":{project},"revision":{revision},"total_findings":2,"total_markers":0,"truncated":false,"#,
            r#""wire_findings":[{{"appearance":{{"at":{{"x_nm":{ex},"y_nm":{ey}}},"sheet":{sheet},"wire":"{wire}"}},"#,
            r#""key":"dangling_wire/{junction}","rule":"dangling_wire","severity":"warning","target":{{"junction":"{junction}"}}}}],"#,
            r#""wire_markers":[]}},"revision":{revision}}}"#
        ),
        x = at.x_nm,
        y = at.y_nm,
        ex = end_at.x_nm,
        ey = end_at.y_nm,
        junction = end.junction,
        // concat! output cannot capture identifiers implicitly.
        sheet = sheet,
        symbol_id = symbol_id,
        part = part,
        terminal = terminal,
        project = project,
        revision = revision,
        wire = wire,
    );
    let response = s.execute(CHECK, &json!({})).unwrap();
    assert_eq!(serde_json::to_string(&response).unwrap(), expected);
    assert_eq!(s.apply(CHECK, &json!({})).unwrap(), revision);
    assert!(Arc::ptr_eq(&p, &s.snapshot().unwrap()));
}

/// Serialize a fixture identity independently of the report under test.
fn text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}

/// Running ERC changes no project data, history or revision. An edit makes the kept report
/// stale: the reply then carries no findings, only the revision it ran on and the rerun command.
/// A rerun is current again, Undo makes it stale once more, and opening a project discards it.
#[test]
fn a_run_is_read_only_and_goes_stale_after_an_edit() {
    let mut s = stub();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = s.inspect();
    let revision = s.revision();
    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(ran["status"], "current");
    assert_eq!(ran["erc_report"]["revision"], revision);
    assert_eq!(ran["erc_report"]["total_findings"], 2);
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.inspect(), inspected, "no undo step or other session-visible change");
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), ran);
    assert_eq!(s.erc_report().unwrap().1, Status::Current);

    s.apply("project.rename", &json!({"name":"Changed"})).unwrap();
    let stale = json!({"revision":s.revision(),"status":"stale","report_revision":revision,"rerun":RUN});
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), stale);
    assert_eq!(s.erc_report().unwrap().1, Status::Stale);
    assert!(s.execute(REPORT, &json!({})).unwrap().get("erc_report").is_none());

    let rerun = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(rerun["status"], "current");
    assert_eq!(rerun["erc_report"]["revision"], s.revision());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "stale", "Undo is a new revision");

    s.open_snapshot(before);
    assert!(s.erc_report().is_none());
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "not_run");

    s.execute(RUN, &json!({})).unwrap();
    s.close_project();
    assert!(s.erc.is_none(), "closing releases the kept ERC report");
}

/// Both commands need an open project and refuse parameters, like the focused check, and a
/// refused run leaves the kept report exactly as it was.
#[test]
fn erc_commands_need_a_project_and_take_no_parameters() {
    let mut s = Session::default();
    for id in [RUN, REPORT] {
        let err = s.execute(id, &json!({})).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(ref m) if m.contains("no project is open")), "{id}: {err:?}");
    }
    let mut s = stub();
    for id in [RUN, REPORT] {
        let err = s.execute(id, &json!({"extra":true})).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(ref m) if m.contains("has no parameter `extra`")), "{id}: {err:?}");
    }
    assert!(s.erc_report().is_none(), "a refused run keeps no report");
    s.execute(RUN, &json!({})).unwrap();
    let (kept, _) = s.erc_report().unwrap();
    let err = s.execute(RUN, &json!({"extra":true})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(_)), "{err:?}");
    assert!(Arc::ptr_eq(&kept, &s.erc_report().unwrap().0), "a refused run never replaces the kept report");
}

/// A run covers every sheet of the project and still leaves the revision, the document bytes
/// and the undo history unchanged: the next Undo reverts the last real edit, not the run.
#[test]
fn a_run_over_three_sheets_changes_no_revision_bytes_or_history() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for name in ["Second", "Third"] {
        s.apply(crate::sheets::CREATE_SHEET, &json!({"name":name,"expected_revision":s.revision()})).unwrap();
    }
    let sheets = s.project().unwrap().sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    assert_eq!(sheets.len(), 3);
    for sheet in &sheets {
        s.apply(PLACE_SYMBOL, &json!({"sheet":sheet.id(),"definition":"header-4","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = s.inspect();
    let revision = s.revision();
    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.inspect(), inspected);
    let (report, _) = s.erc_report().unwrap();
    let check = report.no_connect().unwrap();
    assert_eq!(report.total_findings, 12, "four open header pins on each of three sheets");
    assert_eq!(ran["erc_report"]["total_findings"], 12);
    for sheet in &sheets {
        assert_eq!(check.findings.iter().filter(|finding| finding.appearances.iter().any(|at| at.sheet == *sheet)).count(), 4);
    }
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().check_no_connects(s.revision()).total_findings, 8, "Undo reverted the last placement, not the run");
}

/// Wire a library `no_connect`-type pin to a net: one error; unwire: none.
/// Running ERC stays read-only, repeatable, and leaves `schematic.check_no_connects` unchanged.
#[test]
fn wired_no_connect_pin_reports_one_error_and_unwiring_clears_it() {
    let mut s = nc_device_fixture();
    let (device_part, device_symbol, nc_pin, resistor_pin, nc_at, sheet) = {
        let p = s.project().unwrap();
        let device = &p.symbols()[0];
        let resistor = &p.symbols()[1];
        let nc_pin = device.terminals()[1];
        (device.component_id(), device.id(), nc_pin, resistor.terminals()[0], p.terminal_position(nc_pin).unwrap(), p.sheets().next().unwrap().target)
    };

    // Unwired no_connect-type pin produces zero findings in both rules.
    let initial = run(s.project().unwrap(), s.revision());
    let initial_nc = initial.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!(initial_nc.total_findings, 0);
    assert!(initial_nc.findings.is_empty());
    assert!(!initial_nc.truncated);
    assert!(
        !initial.no_connect().unwrap().findings.iter().any(|f| f.target.part == device_part && f.target.terminal == "2"),
        "an unwired no_connect-type pin is not an unconnected_pin warning"
    );

    // Wire the no_connect-type pin to a net: exactly one error.
    s.apply(CONNECT_PINS, &json!({"from": nc_pin.inspect(), "to": resistor_pin.inspect(), "expected_revision": s.revision()})).unwrap();
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = s.inspect();
    let revision = s.revision();
    let first = serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap();
    let second = serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap();
    assert_eq!(first, second, "two runs on one revision serialize identically");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.inspect(), inspected);

    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, Status::Current);
    let nc_rule = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!(nc_rule.total_findings, 1);
    assert!(!nc_rule.truncated);
    assert_eq!(nc_rule.findings.len(), 1);
    let finding = &nc_rule.findings[0];
    assert_eq!(finding.rule, "no_connect_pin_connected");
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.key, format!("no_connect_pin_connected/{device_part}/2"));
    assert_eq!(finding.target, no_connect::Target { part: device_part.clone(), terminal: "2".into() });
    assert_eq!(finding.appearances.len(), 1);
    assert_eq!(finding.appearances[0].sheet, sheet);
    assert_eq!(finding.appearances[0].symbol, device_symbol);
    assert_eq!(finding.appearances[0].at, nc_at);

    // Focused no_connect check stays unchanged and does not emit no_connect_pin_connected.
    let focused = s.execute(CHECK, &json!({})).unwrap();
    assert!(!focused["no_connect_check"]["findings"].as_array().unwrap().iter().any(|f| f["rule"] == "no_connect_pin_connected"));

    // Unwire the no_connect-type pin: zero errors.
    let wire = s.project().unwrap().wires()[0].id();
    s.apply(DELETE_WIRE, &json!({"wire": wire, "expected_revision": s.revision()})).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (cleared, _) = s.erc_report().unwrap();
    let cleared_nc = cleared.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!(cleared_nc.total_findings, 0);
    assert!(cleared_nc.findings.is_empty());
}

#[test]
fn no_connect_pin_connected_uses_selected_alternate_type() {
    // Version 5 supports alternate functions and requires an integrated lead for each appearance.
    let mut symbol: Value = serde_json::from_str(NC_DEVICE_SYMBOL).unwrap();
    symbol["format"] = json!("pcbcraft-symbol/5");
    symbol["terminals"][0]["alternates"] = json!([{"name":"NC","electrical_type":"no_connect"}]);
    symbol["terminals"][1]["alternates"] = json!([{"name":"INPUT","electrical_type":"input"}]);
    for (pin, orientation) in [(0usize, "right"), (1, "left")] {
        symbol["units"][0]["pins"][pin]["appearance"] = json!({
            "orientation": orientation, "length_nm": 2_540_000, "style": "line",
            "show_name": true, "show_number": true, "name_height_nm": 1_000_000, "number_height_nm": 800_000
        });
    }
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let digest = load_nc_device(&mut s, &symbol.to_string());
    place_nc_device(&mut s, &digest, 0, 0);
    let part = s.project().unwrap().symbols()[0].component_id();
    for (name, x_nm) in [("LEFT", -5_080_000), ("RIGHT", 5_080_000)] {
        s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let assert_connected_nc_pin = |s: &Session, terminal: &str| {
        let report = run(s.project().unwrap(), s.revision());
        let nc = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
        assert_eq!(nc.total_findings, 1);
        assert_eq!(nc.findings.iter().map(|f| f.target.terminal.as_str()).collect::<Vec<_>>(), [terminal]);
    };
    assert_connected_nc_pin(&s, "2");

    for (terminal, function) in [("1", "NC"), ("2", "INPUT")] {
        s.apply(crate::pin_functions::SET, &json!({"target":{"part":part,"terminal":terminal},"function":function,"expected_revision":s.revision()}))
            .unwrap();
    }
    assert_connected_nc_pin(&s, "1");
}

#[test]
fn no_connect_pin_connected_caps_details_but_counts_every_finding() {
    use no_connect::MAX_FINDINGS;

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let digest = load_nc_device(&mut s, NC_DEVICE_SYMBOL);
    let mut expected_keys = Vec::new();
    for i in 0..=MAX_FINDINGS as i64 {
        // Keep independent stubs clear of all other symbols and wires.
        let (x_nm, y_nm) = ((i % 16) * 25_400_000, (i / 16) * 25_400_000);
        place_nc_device(&mut s, &digest, x_nm, y_nm);
        let (part, pin) = {
            let last = s.project().unwrap().symbols().last().unwrap();
            (last.component_id(), last.terminals()[1])
        };
        s.apply(DRAW_WIRE, &json!({"from":pin.inspect(),"to":{"x_nm":x_nm+17_780_000,"y_nm":y_nm},"bends":[],"expected_revision":s.revision()}))
            .unwrap();
        expected_keys.push(format!("no_connect_pin_connected/{part}/2"));
        if expected_keys.len() == MAX_FINDINGS {
            let report = run(s.project().unwrap(), s.revision());
            let nc = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
            assert_eq!((nc.total_findings, nc.findings.len(), nc.truncated), (MAX_FINDINGS, MAX_FINDINGS, false));
        }
    }
    let report = run(s.project().unwrap(), s.revision());
    let nc = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!((nc.total_findings, nc.findings.len(), nc.truncated), (MAX_FINDINGS + 1, MAX_FINDINGS, true));
    assert!(report.rules.iter().find(|rule| rule.rule == NO_CONNECT_PIN_CONNECTED.id).unwrap().truncated);
    assert!(nc.findings.iter().map(|f| &f.key).eq(&expected_keys[..MAX_FINDINGS]));
}

/// Net labels and wire stubs also connect a `no_connect`-type pin, and an intentional no-connect
/// marker never suppresses `no_connect_pin_connected`.
#[test]
fn no_connect_pin_connected_covers_labels_stubs_and_never_suppressed_by_marker() {
    let mut s = nc_device_fixture();
    let (part, nc_pin, nc_at) = {
        let p = s.project().unwrap();
        let device = &p.symbols()[0];
        let nc_pin = device.terminals()[1];
        (device.component_id(), nc_pin, p.terminal_position(nc_pin).unwrap())
    };

    // Named contact directly on the no_connect-type pin triggers the error; deleting it clears it.
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "TEST_SIG", "style": "local", "x_nm": nc_at.x_nm, "y_nm": nc_at.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    let labeled = run(s.project().unwrap(), s.revision());
    assert_eq!(labeled.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap().total_findings, 1);
    let label_id = s.project().unwrap().net_labels()[0].object_id();
    s.apply(crate::net_labels::DELETE, &json!({"id": label_id, "expected_revision": s.revision()})).unwrap();
    assert_eq!(run(s.project().unwrap(), s.revision()).rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap().total_findings, 0);

    // Wire stub on the no_connect-type pin triggers the error, even if a no-connect marker is also set.
    s.apply(
        DRAW_WIRE,
        &json!({
            "from": nc_pin.inspect(),
            "to": {"x_nm": nc_at.x_nm + 12_700_000, "y_nm": nc_at.y_nm},
            "bends": [],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let target = no_connect::Target { part: part.clone(), terminal: "2".into() };
    s.apply(no_connect::SET, &json!({"target": target, "marked": true, "expected_revision": s.revision()})).unwrap();
    let report = run(s.project().unwrap(), s.revision());
    assert!(
        report.no_connect().unwrap().findings.iter().any(|f| f.rule == "no_connect_connected" && f.target.part == part && f.target.terminal == "2"),
        "marker conflict is still reported by the no_connect rule"
    );
    let nc_rule = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!(nc_rule.total_findings, 1, "a no-connect marker never suppresses no_connect_pin_connected");
    assert_eq!(nc_rule.findings[0].severity, "error");
}

/// A wired `no_connect`-type pin on a non-root sheet is reported with that sheet's target and coordinates.
#[test]
fn no_connect_pin_connected_checks_all_sheets() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({
            "source": "erc-nc",
            "documents": {
                "library.json": NC_DEVICE_LIBRARY,
                "symbols/nc-device.json": NC_DEVICE_SYMBOL,
            }
        }),
    )
    .unwrap();
    let definition = s.libraries().symbol("erc-nc", "nc-device", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name": "Aux", "expected_revision": s.revision()})).unwrap();
    let aux = s.project().unwrap().sheets().nth(1).unwrap().target;
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "sheet": aux.id(),
            "library": "erc-nc",
            "definition": "nc-device",
            "definition_revision": 1,
            "definition_digest": digest,
            "x_nm": 0,
            "y_nm": 0,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let (nc_pin, nc_at) = {
        let view = s.project().unwrap().for_sheet(aux).unwrap();
        let nc_pin = view.symbols()[0].terminals()[1];
        (nc_pin, view.terminal_position(nc_pin).unwrap())
    };
    s.apply(
        DRAW_WIRE,
        &json!({
            "sheet": aux.id(),
            "from": nc_pin.inspect(),
            "to": {"x_nm": nc_at.x_nm + 12_700_000, "y_nm": nc_at.y_nm},
            "bends": [],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let report = run(s.project().unwrap(), s.revision());
    let nc_rule = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!(nc_rule.total_findings, 1);
    assert_eq!(nc_rule.findings[0].appearances[0].sheet, aux);
    assert_eq!(nc_rule.findings[0].appearances[0].at, nc_at);
}

/// Place the bundled `power/gnd` symbol on `sheet` (or the active sheet when `None`).
fn place_gnd(s: &mut Session, sheet: Option<SheetTarget>, x_nm: i64, y_nm: i64, value: &str) {
    let definition = s.libraries().symbol("power", "gnd", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    let mut params = json!({
        "library": "power",
        "definition": "gnd",
        "definition_revision": 1,
        "definition_digest": digest,
        "value": value,
        "x_nm": x_nm,
        "y_nm": y_nm,
        "expected_revision": s.revision()
    });
    if let Some(sheet) = sheet {
        params["sheet"] = json!(sheet.id());
    }
    s.apply(PLACE_SYMBOL, &params).unwrap();
}

/// A wire touching nothing, a label off any wire and a power symbol not connected each give
/// exactly one finding with the object id. Running ERC is read-only and byte-identical across
/// repeated runs, and connecting each object clears its finding.
#[test]
fn floating_wire_label_and_power_object_each_report_one_finding_with_object_id() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    // Floating wire from (0, 0) to (25.4 mm, 0) touching nothing.
    s.apply(
        DRAW_WIRE,
        &json!({
            "from": {"x_nm": 0, "y_nm": 0},
            "to": {"x_nm": 25_400_000, "y_nm": 0},
            "bends": [],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    // Floating net label off any wire or pin.
    s.apply(
        crate::net_labels::ADD,
        &json!({
            "name": "FLOAT_SIG",
            "style": "local",
            "x_nm": 0,
            "y_nm": 25_400_000,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    // Floating power symbol not connected to any wire, pin or label.
    place_gnd(&mut s, None, 0, 50_800_000, "GND");

    let (sheet, wire_id, label_id, label_at, power_id, power_at) = {
        let p = s.project().unwrap();
        let power = &p.symbols()[0];
        let label = &p.net_labels()[0];
        (p.sheets().next().unwrap().target, p.wires()[0].id(), label.object_id(), label.at, power.id(), power.pins()[0])
    };

    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = s.inspect();
    let revision = s.revision();
    let first = serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap();
    let second = serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap();
    assert_eq!(first, second, "two runs on one revision serialize identically");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.inspect(), inspected);

    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, Status::Current);

    let wire_report = report.rule_object_findings(FLOATING_WIRE.id).unwrap();
    assert_eq!(wire_report.total_findings, 1);
    assert!(!wire_report.truncated);
    assert_eq!(wire_report.findings.len(), 1);
    assert_eq!(wire_report.findings[0].rule, "floating_wire");
    assert_eq!(wire_report.findings[0].severity, "warning");
    assert_eq!(wire_report.findings[0].object, wire_id);
    assert_eq!(wire_report.findings[0].key, format!("floating_wire/{wire_id}"));
    assert_eq!(wire_report.findings[0].kind, ObjectKind::Wire);
    assert_eq!(wire_report.findings[0].sheet, sheet);
    assert_eq!(wire_report.findings[0].at, Point { x_nm: 0, y_nm: 0 });

    let label_report = report.rule_object_findings(FLOATING_NET_LABEL.id).unwrap();
    assert_eq!(label_report.total_findings, 1);
    assert!(!label_report.truncated);
    assert_eq!(label_report.findings.len(), 1);
    assert_eq!(label_report.findings[0].rule, "floating_net_label");
    assert_eq!(label_report.findings[0].severity, "warning");
    assert_eq!(label_report.findings[0].object, label_id);
    assert_eq!(label_report.findings[0].key, format!("floating_net_label/{label_id}"));
    assert_eq!(label_report.findings[0].kind, ObjectKind::NetLabel);
    assert_eq!(label_report.findings[0].sheet, sheet);
    assert_eq!(label_report.findings[0].at, label_at);

    let power_report = report.rule_object_findings(FLOATING_POWER_OBJECT.id).unwrap();
    assert_eq!(power_report.total_findings, 1);
    assert!(!power_report.truncated);
    assert_eq!(power_report.findings.len(), 1);
    assert_eq!(power_report.findings[0].rule, "floating_power_object");
    assert_eq!(power_report.findings[0].severity, "warning");
    assert_eq!(power_report.findings[0].object, power_id);
    assert_eq!(power_report.findings[0].key, format!("floating_power_object/{power_id}"));
    assert_eq!(power_report.findings[0].kind, ObjectKind::PowerObject);
    assert_eq!(power_report.findings[0].sheet, sheet);
    assert_eq!(power_report.findings[0].at, power_at);

    // Focused no_connect check keeps its existing output without these new rules.
    let focused = s.execute(CHECK, &json!({})).unwrap();
    assert!(
        !focused["no_connect_check"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| matches!(f["rule"].as_str(), Some("floating_wire" | "floating_net_label" | "floating_power_object")))
    );

    // Move the net label onto the wire: clears both floating_net_label and floating_wire.
    s.apply(
        crate::net_labels::SET,
        &json!({"id": label_id, "name": "FLOAT_SIG", "style": "local", "x_nm": 12_700_000, "y_nm": 0, "expected_revision": s.revision()}),
    )
    .unwrap();
    // Draw a wire from the power symbol's terminal: clears floating_power_object.
    let power_pin = s.project().unwrap().symbols()[0].terminals()[0];
    s.apply(
        DRAW_WIRE,
        &json!({
            "from": power_pin.inspect(),
            "to": {"x_nm": power_at.x_nm + 12_700_000, "y_nm": power_at.y_nm},
            "bends": [],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let cleared = run(s.project().unwrap(), s.revision());
    assert_eq!(cleared.rule_object_findings(FLOATING_WIRE.id).unwrap().total_findings, 0);
    assert_eq!(cleared.rule_object_findings(FLOATING_NET_LABEL.id).unwrap().total_findings, 0);
    assert_eq!(cleared.rule_object_findings(FLOATING_POWER_OBJECT.id).unwrap().total_findings, 0);
}

/// Matching another floating label or power symbol by name never clears the floating warning,
/// and placing a no-connect marker on a wire end or power pin never suppresses floating rules.
#[test]
fn floating_objects_ignore_same_name_peers_and_no_connect_markers() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    // Two floating net labels with the same name.
    for x_nm in [0, 25_400_000] {
        s.apply(crate::net_labels::ADD, &json!({"name": "SAME_NET", "style": "global", "x_nm": x_nm, "y_nm": 0, "expected_revision": s.revision()}))
            .unwrap();
    }
    // Two floating power symbols with the same global net name.
    place_gnd(&mut s, None, 0, 25_400_000, "GND");
    place_gnd(&mut s, None, 25_400_000, 25_400_000, "GND");
    // One floating wire with both free ends marked no-connect.
    s.apply(
        DRAW_WIRE,
        &json!({
            "from": {"x_nm": 0, "y_nm": 50_800_000},
            "to": {"x_nm": 25_400_000, "y_nm": 50_800_000},
            "bends": [],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let wire_ends: Vec<_> = s.project().unwrap().wire_end_targets().map(|(target, _)| target).collect();
    for target in wire_ends {
        s.apply(no_connect::SET, &json!({"target": target, "marked": true, "expected_revision": s.revision()})).unwrap();
    }
    // Mark the first power symbol's terminal no-connect as well.
    let power_target = {
        let p = s.project().unwrap();
        p.no_connect_target(p.symbols()[0].terminals()[0]).unwrap()
    };
    s.apply(no_connect::SET, &json!({"target": power_target, "marked": true, "expected_revision": s.revision()})).unwrap();

    let report = run(s.project().unwrap(), s.revision());
    assert_eq!(report.rule_object_findings(FLOATING_NET_LABEL.id).unwrap().total_findings, 2);
    assert_eq!(report.rule_object_findings(FLOATING_POWER_OBJECT.id).unwrap().total_findings, 2);
    assert_eq!(report.rule_object_findings(FLOATING_WIRE.id).unwrap().total_findings, 1);
}

/// Floating wire, label and power-object rules scan every sheet and clear when attached directly
/// to a component pin or wire on that sheet.
#[test]
fn floating_objects_are_checked_across_all_sheets_and_cleared_when_attached() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name": "Aux", "expected_revision": s.revision()})).unwrap();
    let aux = s.project().unwrap().sheets().nth(1).unwrap().target;
    s.apply(PLACE_SYMBOL, &json!({"sheet": aux.id(), "definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let (pin1_at, pin2_at) = {
        let view = s.project().unwrap().for_sheet(aux).unwrap();
        let sym = &view.symbols()[0];
        (sym.pins()[0], sym.pins()[1])
    };
    // Floating wire, floating label, floating power symbol on Aux sheet.
    s.apply(
        DRAW_WIRE,
        &json!({
            "sheet": aux.id(),
            "from": {"x_nm": 0, "y_nm": 25_400_000},
            "to": {"x_nm": 25_400_000, "y_nm": 25_400_000},
            "bends": [],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    s.apply(
        crate::net_labels::ADD,
        &json!({"sheet": aux.id(), "name": "AUX_SIG", "style": "local", "x_nm": 0, "y_nm": 50_800_000, "expected_revision": s.revision()}),
    )
    .unwrap();
    place_gnd(&mut s, Some(aux), 25_400_000, 50_800_000, "GND");
    // A label placed directly on resistor pin 1 is connected (not floating).
    s.apply(
        crate::net_labels::ADD,
        &json!({"sheet": aux.id(), "name": "ON_PIN", "style": "local", "x_nm": pin1_at.x_nm, "y_nm": pin1_at.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    // A power symbol whose terminal coincides directly with resistor pin 2 is connected (not floating).
    let gnd_def = s.libraries().symbol("power", "gnd", 1).unwrap();
    let gnd_pin_offset = gnd_def.default_unit().pins()[0].offset;
    place_gnd(&mut s, Some(aux), pin2_at.x_nm - gnd_pin_offset.x_nm, pin2_at.y_nm - gnd_pin_offset.y_nm, "GND");

    let report = run(s.project().unwrap(), s.revision());
    let wire_report = report.rule_object_findings(FLOATING_WIRE.id).unwrap();
    let label_report = report.rule_object_findings(FLOATING_NET_LABEL.id).unwrap();
    let power_report = report.rule_object_findings(FLOATING_POWER_OBJECT.id).unwrap();
    assert_eq!(wire_report.total_findings, 1);
    assert_eq!(wire_report.findings[0].sheet, aux);
    assert_eq!(label_report.total_findings, 1);
    assert_eq!(label_report.findings[0].sheet, aux);
    assert_eq!(power_report.total_findings, 1);
    assert_eq!(power_report.findings[0].sheet, aux);
}
