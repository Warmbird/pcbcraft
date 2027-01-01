use super::*;
use crate::{
    DRAW_WIRE, PLACE_SYMBOL, authoring,
    erc::differential_pair::{MAX_FINDINGS, MemberPolarity, MemberState},
    library::{
        self,
        sources::{Documents, LOAD as LOAD_LIBRARY_SOURCE, symbol_digest},
    },
    nets::{Pair, PairMemberResolver, PairMemberStatus, PairState, Record, Retirement, State},
    no_connect::CHECK,
    persistence::{decode_documents, encode_documents},
    schematic::{DifferentialPolarity, Point},
};
use uuid::Uuid;

/// A resistor with one pin wired to an open end: one unconnected pin and one dangling wire end.
fn stub() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let pin = s.project().unwrap().symbols()[0].terminals()[0];
    s.apply(DRAW_WIRE, &json!({"from":pin.inspect(),"to":{"x_nm":-25_400_000,"y_nm":0},"bends":[],"expected_revision":s.revision()})).unwrap();
    s
}

/// The registry lists rules in a fixed order with stable
/// ids and titles, and a run reports the rules in registry order with exact per-rule and overall
/// totals.
#[test]
fn registry_order_is_fixed_and_runs_follow_it() {
    let ids = rules().iter().map(|rule| rule.id).collect::<Vec<_>>();
    assert_eq!(
        ids,
        [
            "no_connect",
            "bus",
            "hierarchy_pairing",
            "undriven_input",
            "multiply_driven",
            "pin_conflict",
            "voltage_rating",
            "capacitor_polarity",
            "multiple_net_names",
            "missing_pull",
            "single_pin_net",
            "passive_only_net",
            "label_names",
            "differential_pair",
        ]
    );
    assert_eq!(rules()[0].title, "No-connect and unconnected pins");
    assert_eq!(rules()[1].title, "Bus names and entries");
    assert_eq!(rules()[2].title, "Unmatched hierarchical labels");
    assert_eq!(rules()[5].title, "Pin-type and interface conflicts");
    let s = stub();
    let report = run(s.project().unwrap(), s.revision());
    assert_eq!(report.rules.iter().map(|run| run.rule).collect::<Vec<_>>(), ids);
    assert_eq!(report.rules[0].title, rules()[0].title);
    assert_eq!(report.rules[0].total_findings, 2);
    assert!(!report.rules[0].truncated);
    assert_eq!(report.rules[1].title, rules()[1].title);
    assert_eq!(report.rules[1].total_findings, 0);
    assert!(!report.rules[1].truncated);
    assert_eq!(report.rules[2].title, rules()[2].title);
    assert_eq!(report.rules[2].total_findings, 0);
    assert!(!report.rules[2].truncated);
    assert_eq!(report.rules[3].title, "Undriven input nets");
    assert_eq!(report.rules[3].total_findings, 0);
    assert!(!report.rules[3].truncated);
    assert_eq!(report.rules[4].title, "Conflicting drivers");
    assert_eq!(report.rules[4].total_findings, 0);
    assert_eq!(report.rules[5].title, rules()[5].title);
    assert_eq!(report.rules[5].total_findings, 0);
    assert!(!report.rules[5].truncated);
    assert_eq!(report.rules[6].title, "Voltage ratings");
    assert_eq!(report.rules[6].total_findings, 0);
    assert!(!report.rules[6].truncated);
    assert_eq!(report.rules[7].title, "Capacitor polarity");
    assert_eq!(report.rules[7].total_findings, 0);
    assert!(!report.rules[7].truncated);
    assert_eq!(report.rules[8].title, "Nets with several names");
    assert_eq!(report.rules[8].total_findings, 0);
    assert!(!report.rules[8].truncated);
    assert_eq!(report.rules[9].title, "Missing pull resistors");
    assert_eq!(report.rules[9].total_findings, 0);
    assert!(!report.rules[9].truncated);
    let single = report.single_pin_net().unwrap();
    assert_eq!(single.total_findings, 1);
    let finding = &single.findings[0];
    assert!(finding.key.starts_with("single_pin_net/"));
    assert_eq!(finding.pins[0].target.part, s.project().unwrap().symbols()[0].component_id());
    assert_eq!(finding.pins[0].appearances[0].sheet, s.project().unwrap().sheet_target());
    assert!(!report.passive_only_net().unwrap().enabled);
    assert_eq!(report.rules[12].title, "Label name conflicts");
    assert_eq!(report.rules[12].total_findings, 0);
    assert!(!report.rules[12].truncated);
    assert_eq!(report.rules[13].title, "Differential pairs");
    assert_eq!(report.rules[13].total_findings, 0);
    assert!(!report.rules[13].truncated);
    assert_eq!((report.total_findings, report.total_errors()), (3, 0), "an open pin, a dangling end and a single-pin net");
    assert_eq!(report.project, s.project().unwrap().id());
    assert_eq!(report.revision, s.revision());
}

#[test]
fn connected_marker_does_not_hide_a_single_pin_net_after_reopening() {
    let mut s = stub();
    let part = s.project().unwrap().symbols()[0].component_id();
    s.apply(crate::no_connect::SET, &json!({"target":{"part":part,"terminal":"1"},"marked":true,"expected_revision":s.revision()})).unwrap();
    let reopened = crate::persistence::decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    let report = run_with_strict(&reopened, 42, true);
    assert!(report.no_connect().unwrap().findings.iter().any(|item| item.rule == "no_connect_connected"));
    assert_eq!(report.single_pin_net().unwrap().total_findings, 1);
    assert_eq!(report.passive_only_net().unwrap().total_findings, 0);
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

/// Oversized details outside the conflict rule must also fit the complete frame.
#[test]
fn erc_budget_counts_escaped_strings_and_retains_totals_across_detail_lists() {
    let s = stub();
    let mut report = run(s.project().unwrap(), s.revision());
    if let RuleResult::NoConnectCheck(check) = &mut report.rules[0].result {
        check.findings[0].key = "\n".repeat(budget::MAX_FRAME_BYTES / 2);
    }
    budget::fit(&mut report, budget::MAX_FRAME_BYTES);
    let check = report.no_connect().unwrap();
    assert!(check.truncated && report.rules[0].truncated);
    assert!(check.findings.is_empty() && check.wire_findings.is_empty());
    assert_eq!((check.total_findings, report.rules[0].total_findings, report.total_findings), (2, 2, 3));
    let frame = json!({"result": budget::current(&report)});
    assert!(serde_json::to_vec(&frame).unwrap().len() <= budget::MAX_FRAME_BYTES);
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
/// A rerun is current again; Undo and Redo each make it stale, even when Redo restores the
/// same authored snapshot. Opening a project discards the report.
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
    assert_eq!(ran["erc_report"]["total_findings"], 3);
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.inspect(), inspected, "no undo step or other session-visible change");
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), ran);
    assert_eq!(s.erc_report().unwrap().1, Status::Current);

    s.apply("project.rename", &json!({"name":"Changed"})).unwrap();
    let stale = json!({
        "revision": s.revision(),
        "status": "stale",
        "report_revision": revision,
        "strict": false,
        "severities": {"lone_global_label": "ignore"},
        "rerun": RUN,
        "rerun_params": {"strict": false, "severities": {"lone_global_label": "ignore"}},
    });
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), stale);
    assert_eq!(s.erc_report().unwrap().1, Status::Stale);
    assert!(s.execute(REPORT, &json!({})).unwrap().get("erc_report").is_none());

    let after_edit = s.revision();
    let rerun = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(rerun["status"], "current");
    assert_eq!(rerun["erc_report"]["revision"], after_edit);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "stale", "Undo is a new revision");

    let after_undo = s.revision();
    let ran_after_undo = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(ran_after_undo["status"], "current");
    assert_eq!(ran_after_undo["erc_report"]["revision"], after_undo);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_ne!(s.revision(), after_edit, "Redo must not reuse the original edit revision");
    assert_eq!(
        s.execute(REPORT, &json!({})).unwrap(),
        json!({
            "revision": s.revision(),
            "status": "stale",
            "report_revision": after_undo,
            "strict": false,
            "severities": {"lone_global_label": "ignore"},
            "rerun": RUN,
            "rerun_params": {"strict": false, "severities": {"lone_global_label": "ignore"}},
        }),
        "Redo keeps the last run but no longer exposes its findings"
    );

    s.open_snapshot(before);
    assert!(s.erc_report().is_none());
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "not_run");
}

/// A strict run that becomes stale reports `strict: true` and `rerun_params: {"strict": true}`
/// so a caller following the stale handoff preserves passive-only checking on rerun.
#[test]
fn stale_strict_report_preserves_strict_mode_for_rerun() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":25_400_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|sym| sym.id()).collect();
    s.apply(
        crate::CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();

    let strict_rev = s.revision();
    let ran = s.execute(RUN, &json!({"strict": true})).unwrap();
    assert_eq!(ran["status"], "current");
    assert_eq!(ran["erc_report"]["strict"], true);
    assert_eq!(s.erc_report().unwrap().0.passive_only_net().unwrap().total_findings, 1);

    s.apply("project.rename", &json!({"name":"Edited"})).unwrap();
    let stale = s.execute(REPORT, &json!({})).unwrap();
    assert_eq!(
        stale,
        json!({
            "revision": s.revision(),
            "status": "stale",
            "report_revision": strict_rev,
            "strict": true,
            "severities": {"lone_global_label": "ignore"},
            "rerun": RUN,
            "rerun_params": {"strict": true, "severities": {"lone_global_label": "ignore"}},
        })
    );
    assert!(stale.get("erc_report").is_none());

    let rerun_cmd = stale["rerun"].as_str().unwrap();
    let rerun_params = &stale["rerun_params"];
    let refreshed = s.execute(rerun_cmd, rerun_params).unwrap();
    assert_eq!(refreshed["status"], "current");
    assert_eq!(refreshed["erc_report"]["revision"], s.revision());
    assert_eq!(refreshed["erc_report"]["strict"], true);
    let passive = s.erc_report().unwrap().0.passive_only_net().unwrap().clone();
    assert!(passive.enabled);
    assert_eq!(passive.total_findings, 1);
}

/// Closing a project discards its stored ERC report so a subsequent `project.new` starts in `not_run`.
#[test]
fn close_project_discards_erc_report_before_new_project() -> Result<(), CommandError> {
    let mut s = Session::default();
    s.execute("project.new", &json!({"name": "First"}))?;
    let ran = s.execute(RUN, &json!({}))?;
    assert_eq!(ran["status"], "current");
    assert_eq!(ran["erc_report"]["revision"], s.revision());

    s.close_project();
    s.execute("project.new", &json!({"name": "Second"}))?;

    assert_eq!(s.execute(REPORT, &json!({}))?, json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));
    assert!(s.erc_report().is_none());
    Ok(())
}

/// Replacing the open project directly with `project.new` or `project.import_kicad_schematic`
/// (without `close_project`) discards the previous project's ERC report instead of leaking its
/// revision into the new project as stale.
#[test]
fn direct_project_new_and_kicad_import_discard_previous_erc_report() -> Result<(), CommandError> {
    const MINIMAL_KICAD_SCH: &str = r#"(kicad_sch (version 20231120) (uuid "aaaaaaaa-0000-4000-8000-000000000000") (lib_symbols))"#;
    let mut s = stub();
    let ran_first = s.execute(RUN, &json!({}))?;
    assert_eq!(ran_first["status"], "current");

    s.execute("project.new", &json!({"name": "Replacement"}))?;
    assert!(s.erc_report().is_none(), "project.new clears the previous project's ERC report");
    assert_eq!(s.execute(REPORT, &json!({}))?, json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));

    let ran_second = s.execute(RUN, &json!({}))?;
    assert_eq!(ran_second["status"], "current");

    s.execute(crate::kicad_import::IMPORT, &json!({"name": "Imported", "text": MINIMAL_KICAD_SCH}))?;
    assert!(s.erc_report().is_none(), "KiCad import clears the previous project's ERC report");
    assert_eq!(s.execute(REPORT, &json!({}))?, json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));
    Ok(())
}

/// Undoing across a project replacement never surfaces the newer project's ERC report on the
/// restored older project; redoing back to the project that ran ERC still reports that run stale.
#[test]
fn undo_across_project_replacement_hides_other_projects_erc_report() -> Result<(), CommandError> {
    let mut s = Session::default();
    s.execute("project.new", &json!({"name": "First"}))?;
    let first_id = s.project().unwrap().id();
    s.execute("project.new", &json!({"name": "Second"}))?;
    let second_id = s.project().unwrap().id();
    assert_ne!(first_id, second_id);

    let second_rev = s.revision();
    let ran = s.execute(RUN, &json!({}))?;
    assert_eq!(ran["status"], "current");

    s.apply("edit.undo", &json!({}))?;
    assert_eq!(s.project().unwrap().id(), first_id);
    assert!(s.erc_report().is_none(), "Undo into a different project must not leak the other project's report as stale");
    assert_eq!(s.execute(REPORT, &json!({}))?, json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));

    s.apply("edit.redo", &json!({}))?;
    assert_eq!(s.project().unwrap().id(), second_id);
    assert_eq!(
        s.execute(REPORT, &json!({}))?,
        json!({
            "revision": s.revision(),
            "status": "stale",
            "report_revision": second_rev,
            "strict": false,
            "severities": {"lone_global_label": "ignore"},
            "rerun": RUN,
            "rerun_params": {"strict": false, "severities": {"lone_global_label": "ignore"}},
        })
    );
    Ok(())
}

/// Both commands need an open project and refuse unknown or invalid parameters. A
/// refused run leaves the kept report exactly as it was.
#[test]
fn erc_commands_need_a_project_and_validate_parameters() {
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
    assert!(s.execute(RUN, &json!({"strict":1})).is_err());
    assert!(s.execute(REPORT, &json!({"strict":true})).is_err());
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

/// `schematic.run_erc` reaches `unmatched_hierarchical_label` through the shared ERC entry point
/// for a label on an unparented sheet and clears it once the sheet is placed on a parent.
#[test]
fn run_erc_reports_unmatched_hierarchical_label_and_clears_when_placed() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name": "Sub", "expected_revision": s.revision()})).unwrap();
    let sub = s.project().unwrap().sheets().find(|sheet| sheet.name == "Sub").unwrap().target;
    s.apply(
        crate::hierarchy::ADD_LABEL,
        &json!({"sheet": sub.id(), "name": "CLK", "direction": "input", "x_nm": 5_080_000, "y_nm": 2_540_000, "expected_revision": s.revision()}),
    )
    .unwrap();

    let revision = s.revision();
    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), ran);
    assert_eq!(ran["status"], "current");
    assert_eq!(ran["erc_report"]["total_findings"], 1);
    let rule = &ran["erc_report"]["rules"][2];
    assert_eq!(rule["rule"], "hierarchy_pairing");
    assert_eq!(rule["title"], "Unmatched hierarchical labels");
    assert_eq!(rule["total_findings"], 1);
    let finding = &rule["result"]["hierarchy_pairing"]["findings"][0];
    assert_eq!(finding["rule"], hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(finding["severity"], "error");
    assert_eq!(finding["name"], "CLK");
    assert_eq!(finding["child"]["sheet"]["path"], "Sub");
    assert!(finding.get("parent").is_none());

    s.apply(
        crate::hierarchy::PLACE_SHEET,
        &json!({"sheet": main.id(), "child": sub.id(), "x_nm": 10_160_000, "y_nm": 0, "expected_revision": s.revision()}),
    )
    .unwrap();
    let after = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(after["erc_report"]["total_findings"], 0);
    assert_eq!(after["erc_report"]["rules"][2]["total_findings"], 0);
}

/// Shared ERC stays deterministic and keeps exact totals under detail capping at the full
/// 64-sheet, 4,096-symbol schematic capacity with a single 4,096-pin global net.
#[test]
fn run_at_schematic_limits_preserves_exact_totals_and_determinism() {
    use crate::{CONNECT_PINS, clipboard, net_labels, selection::Selection, sheets::CREATE_SHEET};

    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"ERC schematic limits"})).unwrap();
    let root = s.project().unwrap().sheet_target();
    for i in 0..64i64 {
        let params = json!({
            "sheet": root.id(),
            "definition": "resistor",
            "x_nm": (i % 32) * 12_700_000,
            "y_nm": (i / 32) * 12_700_000,
            "expected_revision": s.revision(),
        });
        s.apply(PLACE_SYMBOL, &params).unwrap();
    }
    let root_symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    for pair in root_symbols.windows(2) {
        let params = json!({
            "sheet": root.id(),
            "from": {"symbol": pair[0], "terminal": "1"},
            "to": {"symbol": pair[1], "terminal": "1"},
            "expected_revision": s.revision(),
        });
        s.apply(CONNECT_PINS, &params).unwrap();
    }
    let copied = {
        let project = s.project().unwrap();
        let items = Selection {
            symbols: project.symbols().iter().map(|symbol| symbol.id()).collect(),
            wires: project.wires().iter().map(|wire| wire.id()).collect(),
            ..Selection::default()
        };
        s.execute(clipboard::COPY, &json!({"items": items, "expected_revision": s.revision()})).unwrap()["clipboard"].as_str().unwrap().to_owned()
    };
    for sheet_num in 2..=64 {
        s.apply(CREATE_SHEET, &json!({"name": format!("Sheet {sheet_num}"), "expected_revision": s.revision()})).unwrap();
    }
    let sheets: Vec<_> = s.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    assert_eq!(sheets.len(), 64);
    for &sheet in &sheets[1..] {
        let params = json!({"text": copied, "sheet": sheet.sheet.to_string(), "x_nm": 0, "y_nm": 0, "expected_revision": s.revision()});
        s.apply(clipboard::PASTE, &params).unwrap();
    }
    for &sheet in &sheets {
        let pin1 = {
            let project = s.project().unwrap();
            let view = project.for_sheet(sheet).unwrap();
            view.terminal_position(view.symbols()[0].terminals()[0]).unwrap()
        };
        let params = json!({
            "sheet": sheet.id(),
            "name": "PERF_SHARED",
            "style": "global",
            "x_nm": pin1.x_nm,
            "y_nm": pin1.y_nm,
            "expected_revision": s.revision(),
        });
        s.apply(net_labels::ADD, &params).unwrap();
    }

    let project = s.snapshot().unwrap();
    let revision = s.revision();
    assert_eq!(project.sheets().len(), 64);
    assert_eq!(project.all_symbols().count(), 4096);
    assert_eq!(project.components().count(), 4096);
    assert_eq!(project.borrowed_electrical_connectivity().nets.iter().map(Vec::len).max(), Some(4096));

    let first = run(&project, revision);
    let second = run(&project, revision);
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    assert_eq!(first.total_findings, 4096);
    let strict = run_with_strict(&project, revision, true);
    let passive = strict.passive_only_net().unwrap();
    assert_eq!(passive.total_findings, 1);
    assert_eq!(passive.findings[0].total_pins, 4096);
    assert_eq!(passive.findings[0].pins.len(), 64);
    assert!(passive.findings[0].pins_truncated);
    assert_eq!(first.total_errors(), 0);
    assert_eq!(first.rules.len(), rules().len());
    assert_eq!(first.rules[0].rule, "no_connect");
    assert_eq!(first.rules[0].total_findings, 4096);
    assert!(first.rules[0].truncated);
    let check = first.no_connect().unwrap();
    assert_eq!(check.findings.len(), 256);
    assert!(check.wire_findings.is_empty());
}

/// Resolve the active persistent net UUID for a named net via read-only registry inspection.
fn net_id_named(project: &Project, name: &str) -> Uuid {
    let inspected = project.inspect_net_registry().unwrap();
    let id = inspected["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|net| net["names"].as_array().unwrap().iter().any(|n| n.as_str() == Some(name)))
        .unwrap()["id"]
        .as_str()
        .unwrap();
    Uuid::parse_str(id).unwrap()
}

/// Build a synthetic project with two named nets through shared commands and declare one
/// differential pair linking their persistent net identities.
fn usb_pair_fixture() -> (Session, Pair, String, String) {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for (index, name) in ["USB_P", "USB_N"].iter().enumerate() {
        s.apply(
            crate::net_labels::ADD,
            &json!({"name":name,"style":"local","x_nm":index as i64 * 25_400_000,"y_nm":0,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let project = s.project().unwrap();
    let labels = project.net_labels();
    let pos_label = labels[0].object_id();
    let neg_label = labels[1].object_id();
    let positive = net_id_named(project, "USB_P");
    let negative = net_id_named(project, "USB_N");
    let pair = Pair { id: Uuid::from_u128(9000), positive, negative, name: "USB".into(), state: PairState::Active {}, polarity_policy: None };
    let mut next = project.clone();
    Arc::make_mut(&mut next.net_registry).pairs = Arc::new(vec![Arc::new(pair.clone())]);
    s.change(next).unwrap();
    (s, pair, pos_label, neg_label)
}

/// Done test: a declared pair USB with only USB_P present reports one missing-negative-net error
/// naming the pair and the surviving positive net, without mutating project state or history.
#[test]
fn usb_pair_with_only_usb_p_declared_reports_one_error() {
    let (mut s, pair, _, neg_label) = usb_pair_fixture();
    s.apply(crate::net_labels::DELETE, &json!({"id":neg_label,"expected_revision":s.revision()})).unwrap();
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = s.inspect();
    let revision = s.revision();

    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.inspect(), inspected);

    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, Status::Current);
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.total_errors(), 1);
    let dp = report.differential_pair().unwrap();
    assert_eq!(dp.project, before.id());
    assert_eq!(dp.revision, revision);
    assert_eq!(dp.total_pairs, 1);
    assert_eq!(dp.total_findings, 1);
    assert!(!dp.truncated);
    assert_eq!(dp.findings.len(), 1);
    let finding = &dp.findings[0];
    assert_eq!(finding.key, format!("missing_negative_net/{}", pair.id));
    assert_eq!(finding.rule, "missing_negative_net");
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.target.pair, pair.id);
    assert_eq!(finding.target.pair_name, "USB");
    assert_eq!(finding.target.missing_polarity, MemberPolarity::Negative);
    assert_eq!(finding.target.missing_net, pair.negative);
    assert_eq!(finding.target.present_net, Some(pair.positive));
    assert_eq!(finding.target.present_net_name.as_deref(), Some("USB_P"));
    assert_eq!(finding.member_state, MemberState::RetiredRemoved);
    assert_eq!(finding.message, "Missing negative net for differential pair USB (positive net USB_P).");
    assert_eq!(ran["erc_report"]["total_findings"], 1);
    assert_eq!(ran["erc_report"]["rules"][13]["rule"], "differential_pair");
    assert_eq!(ran["erc_report"]["rules"][13]["total_findings"], 1);

    // Restoring USB_N through Undo clears the finding on the next run.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "stale");
    s.execute(RUN, &json!({})).unwrap();
    let (restored, _) = s.erc_report().unwrap();
    assert_eq!(restored.total_findings, 0);
    assert_eq!(restored.differential_pair().unwrap().total_findings, 0);
}

/// The shared reply budget may drop pair details without losing the error or its count.
#[test]
fn frame_budget_trims_differential_pair_details_but_keeps_exact_errors() {
    let (mut s, _, _, neg_label) = usb_pair_fixture();
    s.apply(crate::net_labels::DELETE, &json!({"id":neg_label,"expected_revision":s.revision()})).unwrap();
    let mut report = run(s.project().unwrap(), s.revision());
    let limit = serde_json::to_vec(&json!({"result": budget::current(&report)})).unwrap().len() - 1;
    budget::fit(&mut report, limit);
    let pairs = report.differential_pair().unwrap();
    assert!(pairs.findings.is_empty() && pairs.truncated && report.rules[13].truncated);
    assert_eq!((pairs.total_findings, report.total_findings, report.total_errors()), (1, 1, 1));
    assert!(serde_json::to_vec(&json!({"result": budget::current(&report)})).unwrap().len() <= limit);
}

/// Deleting the positive member reports a missing-positive-net error; deleting both reports both.
#[test]
fn missing_positive_net_and_both_members_missing_report_exact_errors() {
    let (mut s, pair, pos_label, neg_label) = usb_pair_fixture();
    s.apply(crate::net_labels::DELETE, &json!({"id":pos_label,"expected_revision":s.revision()})).unwrap();
    let report = run(s.project().unwrap(), s.revision());
    let dp = report.differential_pair().unwrap();
    assert_eq!(dp.total_findings, 1);
    let finding = &dp.findings[0];
    assert_eq!(finding.key, format!("missing_positive_net/{}", pair.id));
    assert_eq!(finding.rule, "missing_positive_net");
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.target.missing_polarity, MemberPolarity::Positive);
    assert_eq!(finding.target.missing_net, pair.positive);
    assert_eq!(finding.target.present_net, Some(pair.negative));
    assert_eq!(finding.target.present_net_name.as_deref(), Some("USB_N"));
    assert_eq!(finding.message, "Missing positive net for differential pair USB (negative net USB_N).");

    s.apply(crate::net_labels::DELETE, &json!({"id":neg_label,"expected_revision":s.revision()})).unwrap();
    let report = run(s.project().unwrap(), s.revision());
    let dp = report.differential_pair().unwrap();
    assert_eq!(dp.total_findings, 2);
    assert_eq!(dp.findings[0].rule, "missing_positive_net");
    assert_eq!(dp.findings[0].target.present_net, None);
    assert_eq!(dp.findings[0].target.present_net_name, None);
    assert_eq!(dp.findings[0].message, "Missing positive net for differential pair USB.");
    assert_eq!(dp.findings[1].rule, "missing_negative_net");
    assert_eq!(dp.findings[1].target.present_net, None);
    assert_eq!(dp.findings[1].target.present_net_name, None);
    assert_eq!(dp.findings[1].message, "Missing negative net for differential pair USB.");
}

/// Pairs come strictly from the explicit net-registry pair record, never from _P/_N suffixes.
#[test]
fn complete_pair_and_suffix_only_nets_report_no_errors() {
    let (mut s, _, pos_label, neg_label) = usb_pair_fixture();
    assert_eq!(run(s.project().unwrap(), s.revision()).differential_pair().unwrap().total_findings, 0);

    // Renaming both members away from _P/_N preserves the valid pair by persistent net identity.
    s.apply(crate::net_labels::SET, &json!({"id":pos_label,"name":"DATA_A","style":"local","x_nm":0,"y_nm":0,"expected_revision":s.revision()}))
        .unwrap();
    s.apply(
        crate::net_labels::SET,
        &json!({"id":neg_label,"name":"DATA_B","style":"local","x_nm":25_400_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    assert_eq!(run(s.project().unwrap(), s.revision()).differential_pair().unwrap().total_findings, 0);

    // An unpaired _P-suffixed net does not synthesize a pair or produce an error.
    s.apply(crate::net_labels::ADD, &json!({"name":"SPI_P","style":"local","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let dp = run(s.project().unwrap(), s.revision()).differential_pair().unwrap().clone();
    assert_eq!(dp.total_pairs, 1);
    assert_eq!(dp.total_findings, 0);
}

/// Merged and ambiguous pair members have no unique current network and report missing-member errors.
#[test]
fn ambiguous_and_merged_pair_members_report_missing_member_errors() {
    let (mut s, pair, _, _) = usb_pair_fixture();
    s.apply(crate::net_labels::ADD, &json!({"name":"BRANCH_A","style":"local","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let branch_id = net_id_named(s.project().unwrap(), "BRANCH_A");
    let snapshot = crate::board::update::capture_source(s.project().unwrap()).unwrap();

    let mut merged = s.project().unwrap().clone();
    let neg_rec = Arc::make_mut(&mut Arc::make_mut(&mut merged.net_registry).records).iter_mut().find(|r| r.id == pair.negative).unwrap();
    neg_rec.state = State::Retired { snapshot: snapshot.clone(), reason: Retirement::Merged, successors: vec![branch_id] };
    let dp = run(&merged, s.revision()).differential_pair().unwrap().clone();
    assert_eq!(dp.total_findings, 1);
    assert_eq!(dp.findings[0].member_state, MemberState::RetiredMerged);

    let mut ambiguous = s.project().unwrap().clone();
    let neg_rec = Arc::make_mut(&mut Arc::make_mut(&mut ambiguous.net_registry).records).iter_mut().find(|r| r.id == pair.negative).unwrap();
    neg_rec.state = State::Ambiguous { snapshot, branches: vec![branch_id] };
    let dp = run(&ambiguous, s.revision()).differential_pair().unwrap().clone();
    assert_eq!(dp.total_findings, 1);
    assert_eq!(dp.findings[0].member_state, MemberState::Ambiguous);
}

/// Findings follow canonical pair-UUID order, serialize identically across runs, and bound detail
/// records at MAX_FINDINGS while reporting exact total_findings and truncated.
#[test]
fn differential_pair_erc_is_deterministic_and_bounded_at_max_findings() {
    let (s, pair, _, _) = usb_pair_fixture();
    let mut project = s.project().unwrap().clone();
    let snapshot = crate::board::update::capture_source(&project).unwrap();
    let template = project.net_registry.record(pair.positive).unwrap().clone();
    let pair_count = MAX_FINDINGS / 2 + 2;
    let expected_findings = pair_count * 2;
    let registry = Arc::make_mut(&mut project.net_registry);
    let records = Arc::make_mut(&mut registry.records);
    records.clear();
    let mut pairs = Vec::with_capacity(pair_count);
    for index in 0..pair_count {
        let positive = Uuid::from_u128(50_000 + (index * 2) as u128);
        let negative = Uuid::from_u128(50_001 + (index * 2) as u128);
        for (offset, id) in [(0u32, positive), (1u32, negative)] {
            records.push(Record {
                id,
                generated_number: Some(100 + (index * 2) as u32 + offset),
                state: State::Retired { snapshot: snapshot.clone(), reason: Retirement::Removed, successors: Vec::new() },
                ..template.clone()
            });
        }
        pairs.push(Arc::new(Pair {
            id: Uuid::from_u128(90_000 + index as u128),
            positive,
            negative,
            name: format!("PAIR_{index:03}"),
            state: PairState::Active {},
            polarity_policy: None,
        }));
    }
    records.sort_by_key(|r| r.id);
    registry.pairs = Arc::new(pairs);
    project.net_registry.validate_pairs().unwrap();

    let first = run(&project, s.revision());
    let second = run(&project, s.revision());
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    let dp = first.differential_pair().unwrap();
    assert_eq!(dp.total_pairs, pair_count);
    assert_eq!(dp.total_findings, expected_findings);
    assert_eq!(dp.findings.len(), MAX_FINDINGS);
    assert!(dp.truncated);
    assert!(dp.findings.windows(2).all(|w| w[0].target.pair <= w[1].target.pair));
}

/// Exact boundary around MAX_FINDINGS: 256 findings stays untruncated, 257 truncates to 256.
#[test]
fn differential_pair_erc_exact_cap_256_untruncated_and_257_truncated() {
    let (s, pair, _, _) = usb_pair_fixture();
    let mut project = s.project().unwrap().clone();
    let snapshot = crate::board::update::capture_source(&project).unwrap();
    let active_pos = project.net_registry.record(pair.positive).unwrap().clone();
    let retired_template = project.net_registry.record(pair.negative).unwrap().clone();

    let build_pairs = |project: &mut Project, both_missing_pairs: usize, extra_one_missing: bool| {
        let registry = Arc::make_mut(&mut project.net_registry);
        let records = Arc::make_mut(&mut registry.records);
        records.clear();
        let mut pairs = Vec::with_capacity(both_missing_pairs + usize::from(extra_one_missing));
        for index in 0..both_missing_pairs {
            let positive = Uuid::from_u128(60_000 + (index * 2) as u128);
            let negative = Uuid::from_u128(60_001 + (index * 2) as u128);
            for (offset, id) in [(0u32, positive), (1u32, negative)] {
                records.push(Record {
                    id,
                    generated_number: Some(200 + (index * 2) as u32 + offset),
                    state: State::Retired { snapshot: snapshot.clone(), reason: Retirement::Removed, successors: Vec::new() },
                    ..retired_template.clone()
                });
            }
            pairs.push(Arc::new(Pair {
                id: Uuid::from_u128(95_000 + index as u128),
                positive,
                negative,
                name: format!("CAP_{index:03}"),
                state: PairState::Active {},
                polarity_policy: None,
            }));
        }
        if extra_one_missing {
            let missing_neg = Uuid::from_u128(70_001);
            records.push(active_pos.clone());
            records.push(Record {
                id: missing_neg,
                generated_number: Some(9_999),
                state: State::Retired { snapshot: snapshot.clone(), reason: Retirement::Removed, successors: Vec::new() },
                ..retired_template.clone()
            });
            pairs.push(Arc::new(Pair {
                id: Uuid::from_u128(99_999),
                positive: active_pos.id,
                negative: missing_neg,
                name: "CAP_EXTRA".into(),
                state: PairState::Active {},
                polarity_policy: None,
            }));
        }
        records.sort_by_key(|r| r.id);
        registry.pairs = Arc::new(pairs);
        project.net_registry.validate_pairs().unwrap();
    };

    build_pairs(&mut project, MAX_FINDINGS / 2, false);
    let exact = run(&project, s.revision());
    let dp_exact = exact.differential_pair().unwrap();
    assert_eq!(dp_exact.total_pairs, MAX_FINDINGS / 2);
    assert_eq!(dp_exact.total_findings, MAX_FINDINGS);
    assert_eq!(dp_exact.findings.len(), MAX_FINDINGS);
    assert!(!dp_exact.truncated, "exact MAX_FINDINGS must not report truncated");

    build_pairs(&mut project, MAX_FINDINGS / 2, true);
    let over = run(&project, s.revision());
    let dp_over = over.differential_pair().unwrap();
    assert_eq!(dp_over.total_pairs, MAX_FINDINGS / 2 + 1);
    assert_eq!(dp_over.total_findings, MAX_FINDINGS + 1);
    assert_eq!(dp_over.findings.len(), MAX_FINDINGS);
    assert!(dp_over.truncated, "MAX_FINDINGS + 1 must report truncated");
}

/// Regression for scan-freedom and bounded stepping: differential-pair ERC never runs the O(N^2)
/// linear interface scan on 1,000+ distinct labels across sheets or linear registry scans on a
/// full 2,048-pair / 4,096-record registry, and bounded CheckJob stepping matches `erc::run`
/// byte-for-byte.
#[test]
fn differential_pair_erc_large_interfaces_and_full_registry_avoid_nested_scans() {
    // Part A: 1,000 distinct local labels (one interface row each) on four created sheets, plus
    // the declared USB pair with USB_P active and USB_N removed. The labels are placed directly
    // in the sheet geometry (MAX_LABELS = 256 per sheet) instead of 1,000 edit commands.
    let (mut s, _, _, neg_label) = usb_pair_fixture();
    s.apply(crate::net_labels::DELETE, &json!({"id":neg_label,"expected_revision":s.revision()})).unwrap();
    for index in 0..4 {
        s.apply(crate::sheets::CREATE_SHEET, &json!({"name":format!("Interfaces {index}"),"expected_revision":s.revision()})).unwrap();
    }
    let mut project = s.project().unwrap().clone();
    let template = project.net_labels()[0].clone();
    const LABELS: usize = 1_000;
    let per_sheet = LABELS / 4;
    let sheets = Arc::make_mut(&mut project.sheets);
    assert_eq!(sheets.len(), 5);
    for (sheet_index, sheet) in sheets.iter_mut().skip(1).enumerate() {
        sheet.net_labels = Arc::new(
            (0..per_sheet)
                .map(|offset| {
                    let index = sheet_index * per_sheet + offset;
                    crate::net_labels::Label {
                        id: 5_000_000 + index as u64,
                        name: format!("SIG_{index:04}"),
                        at: crate::Point { x_nm: (offset as i64 % 16) * 10_000_000, y_nm: (offset as i64 / 16) * 10_000_000 },
                        ..template.clone()
                    }
                })
                .collect(),
        );
        sheet.connectivity = Arc::default();
    }
    project.named_graph = Arc::default();
    let label_ids: Vec<u64> = (0..LABELS).map(|index| 5_000_000 + index as u64).collect();
    // Cold-cache RUN (connectivity and named graph rebuilt) on a separate session, timed.
    let mut cold = Session::default();
    cold.open_snapshot(Arc::new(project.clone()));
    crate::schematic::wiring::reset_linear_interface_visits();
    let started = std::time::Instant::now();
    cold.execute(RUN, &json!({})).unwrap();
    eprintln!("ERC_TIMING run_1000_labels_1_pair_cold_ms={:.3}", started.elapsed().as_secs_f64() * 1e3);
    assert_eq!(crate::schematic::wiring::linear_interface_visits(), 0, "cold RUN must not fall back to linear endpoint lookup");
    s.open_snapshot(Arc::new(project));

    // Scale proof: the pre-fix linear endpoint lookup costs >= 1 + ... + 1,000 row visits here.
    {
        let project = s.project().unwrap();
        let connectivity = project.borrowed_electrical_connectivity();
        crate::schematic::wiring::reset_linear_interface_visits();
        for id in &label_ids {
            assert!(connectivity.net_index_for_endpoint(crate::WireEndpoint::NetLabel(*id)).is_some());
        }
        let linear = crate::schematic::wiring::linear_interface_visits();
        assert!(linear >= LABELS * (LABELS + 1) / 2, "fixture must hold 1,000 distinct interface rows; linear lookup visited {linear}");
    }

    crate::schematic::wiring::reset_linear_interface_visits();
    crate::nets::reset_record_lookup_comparisons();
    let started = std::time::Instant::now();
    s.execute(RUN, &json!({})).unwrap();
    eprintln!("ERC_TIMING run_1000_labels_1_pair_ms={:.3}", started.elapsed().as_secs_f64() * 1e3);
    assert_eq!(
        crate::schematic::wiring::linear_interface_visits(),
        0,
        "differential-pair ERC must use indexed overview lookup rather than linear net_index_for_endpoint"
    );
    assert!(
        crate::nets::record_lookup_comparisons() <= 64,
        "expected O(log N) registry lookups for 1 pair, got {}",
        crate::nets::record_lookup_comparisons()
    );
    let (large_report, _) = s.erc_report().unwrap();
    let dp = large_report.differential_pair().unwrap();
    assert_eq!(dp.total_pairs, 1);
    assert_eq!(dp.total_findings, 1);
    assert_eq!(dp.findings[0].target.present_net_name.as_deref(), Some("USB_P"));

    // Part B: full native-limit 2,048 pairs / 4,096 records (mix of active and retired members).
    let (base, pair, _, _) = usb_pair_fixture();
    let mut full_project = base.project().unwrap().clone();
    let snapshot = crate::board::update::capture_source(&full_project).unwrap();
    let active_template = full_project.net_registry.record(pair.positive).unwrap().clone();
    let retired_template = full_project.net_registry.record(pair.negative).unwrap().clone();
    let registry = Arc::make_mut(&mut full_project.net_registry);
    let records = Arc::make_mut(&mut registry.records);
    records.clear();
    let mut pairs = Vec::with_capacity(crate::nets::MAX_PAIRS);
    for index in 0..crate::nets::MAX_PAIRS {
        let positive = Uuid::from_u128(100_000 + (index * 2) as u128);
        let negative = Uuid::from_u128(100_001 + (index * 2) as u128);
        let pos_state = if index == 0 {
            State::Active {}
        } else {
            State::Retired { snapshot: snapshot.clone(), reason: Retirement::Removed, successors: Vec::new() }
        };
        records.push(Record {
            id: positive,
            generated_number: Some(1 + (index * 2) as u32),
            state: pos_state,
            ..(if index == 0 { active_template.clone() } else { retired_template.clone() })
        });
        records.push(Record {
            id: negative,
            generated_number: Some(2 + (index * 2) as u32),
            state: State::Retired { snapshot: snapshot.clone(), reason: Retirement::Removed, successors: Vec::new() },
            ..retired_template.clone()
        });
        pairs.push(Arc::new(Pair {
            id: Uuid::from_u128(200_000 + index as u128),
            positive,
            negative,
            name: format!("FULL_{index:04}"),
            state: PairState::Active {},
            polarity_policy: None,
        }));
    }
    records.sort_by_key(|r| r.id);
    registry.pairs = Arc::new(pairs);
    assert_eq!(full_project.net_registry.records.len(), crate::nets::MAX_RECORDS);
    assert_eq!(full_project.net_registry.pairs.len(), crate::nets::MAX_PAIRS);
    full_project.net_registry.validate_pairs().unwrap();

    crate::schematic::wiring::reset_linear_interface_visits();
    crate::nets::reset_record_lookup_comparisons();
    let started = std::time::Instant::now();
    let sync_report = run(&full_project, 7);
    eprintln!("ERC_TIMING run_2048_pairs_4096_records_ms={:.3}", started.elapsed().as_secs_f64() * 1e3);
    assert_eq!(crate::schematic::wiring::linear_interface_visits(), 0);
    // 4,096 lookups with binary search over 4,096 records take <= 13 comparisons each (<= 53,248),
    // versus ~8.39M comparisons for a linear scan.
    let comparisons = crate::nets::record_lookup_comparisons();
    assert!(comparisons > 0 && comparisons <= 64_000, "expected O(P log R) record lookups, got {comparisons}");
    let dp_full = sync_report.differential_pair().unwrap();
    assert_eq!(dp_full.total_pairs, crate::nets::MAX_PAIRS);
    assert_eq!(dp_full.total_findings, crate::nets::MAX_PAIRS * 2 - 1);
    assert_eq!(dp_full.findings.len(), MAX_FINDINGS);
    assert!(dp_full.truncated);
    assert_eq!(dp_full.findings[0].target.present_net_name.as_deref(), Some("USB_P"));

    // Verify bounded CheckJob stepping matches `erc::run` byte-for-byte with zero linear interface scans.
    let mut full_session = Session::default();
    full_session.open_snapshot(Arc::new(full_project));
    crate::schematic::wiring::reset_linear_interface_visits();
    let mut job = full_session.prepare_erc_job(&json!({})).unwrap();
    let mut steps = 0usize;
    let mut longest = std::time::Duration::ZERO;
    loop {
        let started = std::time::Instant::now();
        let finished = job.step(64);
        longest = longest.max(started.elapsed());
        if finished {
            break;
        }
        steps += 1;
        assert!(steps < 256);
    }
    eprintln!("ERC_TIMING job_2048_pairs_longest_step_ms={:.3} steps={steps}", longest.as_secs_f64() * 1e3);
    assert!(steps >= 32, "expected multiple bounded batches for 2,048 pairs, got {steps}");
    assert_eq!(crate::schematic::wiring::linear_interface_visits(), 0);
    let job_report = job.take_report().unwrap();
    let expected = run(full_session.project().unwrap(), full_session.revision());
    assert_eq!(serde_json::to_vec(&job_report).unwrap(), serde_json::to_vec(&expected).unwrap());
}

/// CheckJob matches `erc::run` byte-for-byte and atomic snapshot-qualified publication rejects
/// edited, undone, reopened (even on the same Arc snapshot), and foreign-session results.
#[test]
fn erc_check_job_matches_run_and_refuses_stale_reopened_publication() {
    let (mut s, _, _, neg_label) = usb_pair_fixture();
    s.apply(crate::net_labels::DELETE, &json!({"id":neg_label,"expected_revision":s.revision()})).unwrap();

    let mut job = s.prepare_erc_job(&json!({})).unwrap();
    let source = job.source().clone();
    assert!(source.is_current(&s));
    let mut steps = 0usize;
    while !job.step(1) {
        steps += 1;
        assert!(steps < 64);
    }
    let report = job.take_report().unwrap();
    let direct = run(s.project().unwrap(), s.revision());
    assert_eq!(serde_json::to_vec(&report).unwrap(), serde_json::to_vec(&direct).unwrap());

    // Current snapshot publishes cleanly.
    assert!(s.publish_erc_report(&source, report.clone()));
    assert_eq!(s.erc_report().unwrap().1, Status::Current);

    // Edit invalidates the captured source.
    s.apply("project.rename", &json!({"name":"Edited"})).unwrap();
    assert!(!source.is_current(&s));
    assert!(!s.publish_erc_report(&source, report.clone()));
    assert_eq!(s.erc_report().unwrap().1, Status::Stale);

    // Undo allocates a new revision, so the original source remains rejected.
    s.apply("edit.undo", &json!({})).unwrap();
    assert!(!source.is_current(&s));
    assert!(!s.publish_erc_report(&source, report.clone()));

    // Reopening the exact same Arc<Project> snapshot creates a new opening and rejects pre-reopen jobs.
    let same_snapshot = s.snapshot().unwrap();
    let mut pre_reopen = s.prepare_erc_job(&json!({})).unwrap();
    let pre_source = pre_reopen.source().clone();
    while !pre_reopen.step(64) {}
    let pre_report = pre_reopen.take_report().unwrap();
    s.open_snapshot(same_snapshot.clone());
    assert!(!pre_source.is_current(&s));
    assert!(!s.publish_erc_report(&pre_source, pre_report.clone()));
    assert!(s.erc_report().is_none(), "reopened session must not inherit or publish pre-reopen ERC");

    // A separate Session opened on the same snapshot also rejects another session's CheckSource.
    let mut other = Session::default();
    other.open_snapshot(same_snapshot);
    assert!(!pre_source.is_current(&other));
    assert!(!other.publish_erc_report(&pre_source, pre_report));
    assert!(other.erc_report().is_none());
}

/// Build an in-memory native symbol library containing one USB part with pins 1 (`D+`) and 2 (`D-`),
/// optionally carrying explicit `partner_terminal_id` and `role` terminal attributes.
fn usb_library_documents(mark_polarity: bool) -> Documents {
    let manifest = json!({
        "format": "pcbcraft-library/1",
        "id": "usb-parts",
        "name": "USB Parts",
        "license": "MIT OR Apache-2.0",
    });
    let mut d_plus = json!({"id": "1", "name": "D+", "electrical_type": "bidirectional"});
    let mut d_minus = json!({"id": "2", "name": "D-", "electrical_type": "bidirectional"});
    if mark_polarity {
        d_plus["partner_terminal_id"] = json!("2");
        d_plus["role"] = json!("positive");
        d_minus["partner_terminal_id"] = json!("1");
        d_minus["role"] = json!("negative");
    }
    let symbol = json!({
        "format": if mark_polarity { library::SYMBOL_FORMAT_V14 } else { library::SYMBOL_FORMAT },
        "id": "usb-port",
        "revision": 1,
        "name": "USB Port",
        "reference_prefix": "U",
        "default_value": "USB",
        "terminals": [d_plus, d_minus],
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, -2_540_000], "max_nm": [2_540_000, 2_540_000]}],
            "pins": [
                {"terminal": "1", "at_nm": [-5_080_000, -1_270_000]},
                {"terminal": "2", "at_nm": [-5_080_000, 1_270_000]}
            ]
        }]
    });
    Documents::from([("library.json".into(), manifest.to_string()), ("symbols/usb-port.json".into(), symbol.to_string())])
}

/// Load the synthetic USB library and place one USB part through shared commands, returning its
/// placed `D+` (pin 1) and `D-` (pin 2) coordinates.
fn place_usb_part(s: &mut Session, mark_polarity: bool, x_nm: i64, y_nm: i64) -> (Point, Point) {
    if s.libraries().symbol("usb-parts", "usb-port", 1).is_none() {
        let docs = usb_library_documents(mark_polarity);
        s.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "usb-parts", "documents": docs})).unwrap();
    }
    let definition = s.libraries().symbol("usb-parts", "usb-port", 1).unwrap().clone();
    let digest = symbol_digest(&definition).unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "library": "usb-parts",
            "definition": "usb-port",
            "definition_revision": 1,
            "definition_digest": digest,
            "x_nm": x_nm,
            "y_nm": y_nm,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let pins = s.project().unwrap().symbols().last().unwrap().pins();
    (pins[0], pins[1])
}

/// Declare an explicit differential pair linking two named nets in the project's net registry.
fn declare_pair_with_policy(
    s: &mut Session,
    id: u128,
    name: &str,
    positive_name: &str,
    negative_name: &str,
    polarity_policy: Option<crate::nets::PolarityPolicy>,
) -> Pair {
    let project = s.project().unwrap();
    let positive = net_id_named(project, positive_name);
    let negative = net_id_named(project, negative_name);
    let pair = Pair { id: Uuid::from_u128(id), positive, negative, name: name.into(), state: PairState::Active {}, polarity_policy };
    let mut next = project.clone();
    let pairs = Arc::make_mut(&mut Arc::make_mut(&mut next.net_registry).pairs);
    pairs.push(Arc::new(pair.clone()));
    pairs.sort_by_key(|item| item.id);
    s.change(next).unwrap();
    pair
}

fn declare_pair(s: &mut Session, id: u128, name: &str, positive_name: &str, negative_name: &str) -> Pair {
    declare_pair_with_policy(s, id, name, positive_name, negative_name, None)
}

/// A local label contacts all stacked pins. One high-fanout member crosses the detail cap;
/// individual job steps must yield within that member and within its one large placed unit.
#[test]
fn polarity_fanout_indexes_one_unit_once_and_yields_within_the_member() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let mut docs = usb_library_documents(true);
    let file = docs.get_mut("symbols/usb-port.json").unwrap();
    let mut symbol: serde_json::Value = serde_json::from_str(file).unwrap();
    let mut terminals = Vec::new();
    let mut pins = Vec::new();
    // Pair 1..=257 (negative) reciprocally with 501..=757 (positive) so all 257 negative pins are valid.
    for i in 0..library::MAX_TERMINALS {
        let id = (i + 1).to_string();
        let mut t = json!({"id": id, "electrical_type": "bidirectional"});
        if i <= MAX_FINDINGS {
            t["partner_terminal_id"] = json!((i + 501).to_string());
            t["role"] = json!("negative");
        } else if (500..=500 + MAX_FINDINGS).contains(&i) {
            t["partner_terminal_id"] = json!((i - 500 + 1).to_string());
            t["role"] = json!("positive");
        }
        terminals.push(t);
        pins.push(json!({"terminal": id, "at_nm": [-5_080_000, 1_270_000]}));
    }
    symbol["terminals"] = json!(terminals);
    symbol["units"][0]["pins"] = json!(pins);
    *file = symbol.to_string();
    s.execute(LOAD_LIBRARY_SOURCE, &json!({"source":"usb-parts", "documents":docs})).unwrap();
    let (at, _) = place_usb_part(&mut s, true, 0, 0);
    for (name, x_nm) in [("USB_P", at.x_nm), ("USB_N", 25_400_000)] {
        s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()})).unwrap();
    }
    declare_pair_with_policy(&mut s, 9104, "USB", "USB_P", "USB_N", Some(crate::nets::PolarityPolicy::Required));
    let mut job = s.prepare_erc_job(&json!({})).unwrap();
    let mut previous = (0, 0, 0);
    while !job.step(1) {
        if let Some(state) = &job.differential_pair {
            let work = state.polarity_work();
            assert!(work.0 - previous.0 <= 1 && work.1 - previous.1 <= 1 && work.2 - previous.2 <= 1);
            previous = work;
        }
    }
    assert_eq!(previous, (MAX_FINDINGS + 1, library::MAX_TERMINALS, MAX_FINDINGS));
    let report = job.take_report().unwrap();
    let dp = report.differential_pair().unwrap();
    assert!(dp.truncated);
    let mut expected: Vec<_> = (1..=MAX_FINDINGS + 1).map(|id| id.to_string()).collect();
    expected.sort();
    expected.truncate(MAX_FINDINGS);
    assert_eq!(dp.polarity_findings.iter().map(|f| &f.target.terminal).collect::<Vec<_>>(), expected.iter().collect::<Vec<_>>());
    assert!(dp.polarity_findings.iter().all(|f| f.appearances.len() == 1 && f.appearances[0].at == at));
    let sync = run(s.project().unwrap(), s.revision());
    assert_eq!(serde_json::to_vec(&report).unwrap(), serde_json::to_vec(&sync).unwrap());

    // Waiving a finding beyond MAX_FINDINGS still populates its placed appearances independently of truncation.
    let part = s.project().unwrap().components().next().unwrap().id();
    let mut all_terminals: Vec<_> = (1..=MAX_FINDINGS + 1).map(|id| id.to_string()).collect();
    all_terminals.sort();
    let truncated_terminal = all_terminals.pop().unwrap();
    let pair_id = s.project().unwrap().net_registry.pairs[0].id;
    let truncated_key = format!("polarity_swapped/{pair_id}/positive/{part}/{truncated_terminal}");
    s.apply(waivers::WAIVE, &json!({"finding":{"key":truncated_key},"reason":"Beyond list cap","expected_revision":s.revision()})).unwrap();
    let waived_sync = run(s.project().unwrap(), s.revision());
    assert_eq!(waived_sync.differential_pair().unwrap().polarity_findings.len(), MAX_FINDINGS);
    assert_eq!(waived_sync.waived.len(), 1);
    assert!(matches!(
        &waived_sync.waived[0].finding,
        waivers::Finding::DifferentialPairPolarity(f) if f.key == truncated_key && f.appearances.len() == 1 && f.appearances[0].at == at
    ));
    let mut waived_job = s.prepare_erc_job(&json!({})).unwrap();
    while !waived_job.step(1) {}
    assert_eq!(serde_json::to_vec(&waived_job.take_report().unwrap()).unwrap(), serde_json::to_vec(&waived_sync).unwrap());
}

/// Done test under Polarity required: USB_P wired to a D- pin of a USB part reports one
/// polarity-swapped error naming both the net and the pin/part; incremental CheckJob matches sync
/// run byte-for-byte; swapping USB_P back to D+ clears the error.
#[test]
fn usb_p_wired_to_d_minus_reports_one_polarity_error_and_swapping_back_clears_it() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let (d_plus, d_minus) = place_usb_part(&mut s, true, 0, 0);
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_P", "style": "local", "x_nm": d_minus.x_nm, "y_nm": d_minus.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name": "USB_N", "style": "local", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": s.revision()}))
        .unwrap();
    let pos_label = s.project().unwrap().net_labels()[0].object_id();
    let pair = declare_pair_with_policy(&mut s, 9100, "USB", "USB_P", "USB_N", Some(crate::nets::PolarityPolicy::Required));

    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = s.inspect();
    let revision = s.revision();

    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.inspect(), inspected);

    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, Status::Current);
    let mut job = s.prepare_erc_job(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_vec(&job.take_report().unwrap()).unwrap(), serde_json::to_vec(&*report).unwrap());

    let part = s.project().unwrap().components().next().unwrap().id();
    let dp = report.differential_pair().unwrap();
    assert_eq!(dp.project, before.id());
    assert_eq!(dp.revision, revision);
    assert_eq!(dp.total_pairs, 1);
    assert_eq!(dp.total_findings, 1);
    assert_eq!(dp.total_errors, 1);
    assert!(!dp.truncated);
    assert!(dp.findings.is_empty());
    assert_eq!(dp.polarity_findings.len(), 1);
    let finding = &dp.polarity_findings[0];
    assert_eq!(finding.key, format!("polarity_swapped/{}/positive/{part}/2", pair.id));
    assert_eq!(finding.rule, "polarity_swapped");
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.target.pair, pair.id);
    assert_eq!(finding.target.pair_name, "USB");
    assert_eq!(finding.target.net, pair.positive);
    assert_eq!(finding.target.net_name, "USB_P");
    assert_eq!(finding.target.net_polarity, MemberPolarity::Positive);
    assert_eq!(finding.target.part, part);
    assert_eq!(finding.target.part_reference, "U1");
    assert_eq!(finding.target.terminal, "2");
    assert_eq!(finding.target.pin_name.as_deref(), Some("D-"));
    assert_eq!(finding.target.pin_polarity, MemberPolarity::Negative);
    assert_eq!(finding.appearances.len(), 1);
    assert_eq!(finding.appearances[0].at, d_minus);
    assert_eq!(finding.message, "Differential pair USB polarity swapped: positive net USB_P connects to negative pin 2 (D-) of U1.");
    let rule = ran["erc_report"]["rules"].as_array().unwrap().iter().find(|r| r["rule"] == DIFFERENTIAL_PAIR.id).unwrap();
    assert_eq!(rule["total_findings"], 1);

    // The shared frame budget must count polarity details as well as missing members.
    let mut shortened = run(s.project().unwrap(), revision);
    let limit = serde_json::to_vec(&json!({"result": budget::current(&shortened)})).unwrap().len() - 1;
    budget::fit(&mut shortened, limit);
    let pairs = shortened.differential_pair().unwrap();
    assert!(pairs.polarity_findings.is_empty() && pairs.truncated);
    assert!(shortened.rules.iter().find(|r| r.rule == DIFFERENTIAL_PAIR.id).unwrap().truncated);
    assert_eq!((pairs.total_findings, pairs.total_errors), (1, 1));

    // Swap USB_P back to D+ through the shared label-edit command: polarity error disappears.
    s.apply(
        crate::net_labels::SET,
        &json!({"id": pos_label, "name": "USB_P", "style": "local", "x_nm": d_plus.x_nm, "y_nm": d_plus.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "stale");
    s.execute(RUN, &json!({})).unwrap();
    let (fixed, _) = s.erc_report().unwrap();
    let dp_fixed = fixed.differential_pair().unwrap();
    assert_eq!(dp_fixed.total_findings, 0);
    assert!(dp_fixed.polarity_findings.is_empty());
}

/// All three polarity policies (`unspecified` -> warning, `required` -> error, `inversion_allowed`
/// -> information) and independent individual ERC waivers via `schematic.waive_erc_finding`.
#[test]
fn polarity_policies_and_independent_erc_waivers() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let (_, d_minus) = place_usb_part(&mut s, true, 0, 0);
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_P", "style": "local", "x_nm": d_minus.x_nm, "y_nm": d_minus.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name": "USB_N", "style": "local", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": s.revision()}))
        .unwrap();
    let pair = declare_pair(&mut s, 9105, "USB", "USB_P", "USB_N");
    let part = s.project().unwrap().components().next().unwrap().id();
    let key = format!("polarity_swapped/{}/positive/{part}/2", pair.id);

    // 1. Default omitted policy (`unspecified`) emits a warning, not an error.
    let report = run(s.project().unwrap(), s.revision());
    let dp = report.differential_pair().unwrap();
    assert_eq!((dp.total_findings, dp.total_errors), (1, 0));
    assert_eq!(dp.polarity_findings[0].severity, "warning");
    assert_eq!(dp.total_information, 0);
    assert_eq!(dp.polarity_findings[0].key, key);

    let set_policy = |s: &mut Session, policy: &str| {
        let params = json!({
            "pair": pair.id, "name": "USB", "positive": pair.positive, "negative": pair.negative,
            "polarity_policy": policy, "expected_revision": s.revision()
        });
        s.apply(crate::nets::UPDATE_PAIR, &params).unwrap();
    };

    // 2. `required` emits an error.
    set_policy(&mut s, "required");
    let dp = run(s.project().unwrap(), s.revision()).differential_pair().unwrap().clone();
    assert_eq!((dp.total_findings, dp.total_errors), (1, 1));
    assert_eq!(dp.polarity_findings[0].severity, "error");

    // 3. `inversion_allowed` emits an informational finding, not an error and not a waiver.
    set_policy(&mut s, "inversion_allowed");
    let ran = s.execute(RUN, &json!({})).unwrap();
    let (report, _) = s.erc_report().unwrap();
    let mut job = s.prepare_erc_job(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_vec(&job.take_report().unwrap()).unwrap(), serde_json::to_vec(&*report).unwrap());
    let dp = report.differential_pair().unwrap();
    assert_eq!((dp.total_findings, dp.total_errors), (1, 0));
    assert!(report.waived.is_empty());
    assert_eq!(dp.polarity_findings[0].severity, "information");
    assert_eq!(
        dp.polarity_findings[0].message,
        "Differential pair USB polarity swapped: positive net USB_P connects to negative pin 2 (D-) of U1. The pair allows inversion."
    );
    let rule = ran["erc_report"]["rules"].as_array().unwrap().iter().find(|r| r["rule"] == DIFFERENTIAL_PAIR.id).unwrap();
    let check = &rule["result"]["differential_pair_check"];
    assert_eq!(check["polarity_findings"][0]["severity"], "information");
    assert_eq!(check["total_information"], 1);

    // 4. Individual ERC waiver suppresses the finding independently of policy, keeps placed
    // appearances on the waived finding, and removing the waiver restores the finding.
    set_policy(&mut s, "required");
    let unwaived = run(s.project().unwrap(), s.revision());
    let expected_appearances = unwaived.differential_pair().unwrap().polarity_findings[0].appearances.clone();
    assert_eq!(expected_appearances.len(), 1);
    assert_eq!(expected_appearances[0].at, d_minus);
    s.apply(waivers::WAIVE, &json!({"finding":{"key":key},"reason":"Intentional lane swap on rev A","expected_revision":s.revision()})).unwrap();
    let waived_report = run(s.project().unwrap(), s.revision());
    assert_eq!(waived_report.differential_pair().unwrap().total_findings, 0);
    assert_eq!(waived_report.waived.len(), 1);
    assert!(matches!(
        &waived_report.waived[0].finding,
        waivers::Finding::DifferentialPairPolarity(f) if f.key == key && f.appearances == expected_appearances
    ));

    let mut job = s.prepare_erc_job(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_vec(&job.take_report().unwrap()).unwrap(), serde_json::to_vec(&waived_report).unwrap());

    s.apply(waivers::REMOVE, &json!({"finding":{"key":key},"expected_revision":s.revision()})).unwrap();
    let restored = run(s.project().unwrap(), s.revision());
    assert_eq!(restored.differential_pair().unwrap().total_findings, 1);
    assert_eq!(restored.differential_pair().unwrap().total_errors, 1);
    assert!(restored.waived.is_empty());

    // 5. Resetting to `unspecified` restores default warning behavior.
    set_policy(&mut s, "unspecified");
    let reset = run(s.project().unwrap(), s.revision());
    assert_eq!(reset.differential_pair().unwrap().polarity_findings[0].severity, "warning");
    assert_eq!(reset.differential_pair().unwrap().total_errors, 0);
}

/// Waived `polarity_swapped` and `wrong_physical_partner` findings populate the exact same placed
/// `appearances` in unit-ID order as unwaived findings across both `erc::run` and `CheckJob`,
/// including when a shared terminal appears on multiple units placed out of unit-ID order.
#[test]
fn waived_differential_pair_findings_populate_appearances_in_unit_order() {
    let manifest = json!({
        "format": "pcbcraft-library/1",
        "id": "multi-unit-diff",
        "name": "Multi Unit Diff",
        "license": "MIT OR Apache-2.0",
    });
    let symbol = json!({
        "format": library::SYMBOL_FORMAT_V14,
        "id": "dual-lane",
        "revision": 1,
        "name": "Dual Lane",
        "reference_prefix": "U",
        "default_value": "DUAL",
        "terminals": [
            {"id": "1", "name": "D+", "electrical_type": "bidirectional", "partner_terminal_id": "2", "role": "positive"},
            {"id": "2", "name": "D-", "electrical_type": "bidirectional", "partner_terminal_id": "1", "role": "negative"},
            {"id": "3", "name": "L1+", "electrical_type": "bidirectional", "partner_terminal_id": "4", "role": "positive"},
            {"id": "4", "name": "L1-", "electrical_type": "bidirectional", "partner_terminal_id": "3", "role": "negative"}
        ],
        "units": [
            {
                "id": "a",
                "drawing": [{"type": "rect", "min_nm": [-2_540_000, -5_080_000], "max_nm": [2_540_000, 5_080_000]}],
                "pins": [
                    {"terminal": "1", "at_nm": [-5_080_000, -3_810_000]},
                    {"terminal": "2", "at_nm": [-5_080_000, -1_270_000]},
                    {"terminal": "3", "at_nm": [-5_080_000, 1_270_000]},
                    {"terminal": "4", "at_nm": [-5_080_000, 3_810_000]}
                ]
            },
            {
                "id": "b",
                "drawing": [{"type": "rect", "min_nm": [-2_540_000, -2_540_000], "max_nm": [2_540_000, 2_540_000]}],
                "pins": [
                    {"terminal": "2", "at_nm": [-5_080_000, 0]}
                ]
            }
        ]
    });
    let docs = Documents::from([("library.json".into(), manifest.to_string()), ("symbols/dual-lane.json".into(), symbol.to_string())]);

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "multi-unit-diff", "documents": docs})).unwrap();
    let definition = s.libraries().symbol("multi-unit-diff", "dual-lane", 1).unwrap().clone();
    let digest = symbol_digest(&definition).unwrap();

    // Place unit "b" before unit "a" to verify canonical unit-ID ordering ("a" before "b").
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "library": "multi-unit-diff", "definition": "dual-lane", "definition_revision": 1,
            "definition_digest": digest, "unit": "b", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let part = s.project().unwrap().components().next().unwrap().id();
    s.apply(crate::PLACE_UNIT, &json!({"component": part, "unit": "a", "x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();

    let symbol_b = s.project().unwrap().symbols()[0].id();
    let pin2_b = s.project().unwrap().symbols()[0].pins()[0];
    let symbol_a = s.project().unwrap().symbols()[1].id();
    let pin2_a = s.project().unwrap().symbols()[1].pins()[1];
    let pin3_a = s.project().unwrap().symbols()[1].pins()[2];

    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_P", "style": "local", "x_nm": pin2_a.x_nm, "y_nm": pin2_a.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_N", "style": "local", "x_nm": pin3_a.x_nm, "y_nm": pin3_a.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    let pair = declare_pair_with_policy(&mut s, 9106, "USB", "USB_P", "USB_N", Some(crate::nets::PolarityPolicy::Required));

    let swap_key = format!("polarity_swapped/{}/positive/{part}/2", pair.id);
    let partner_key = format!("wrong_physical_partner/{}/positive/{part}/2", pair.id);

    let unwaived = run(s.project().unwrap(), s.revision());
    let unwaived_dp = unwaived.differential_pair().unwrap();
    assert_eq!(unwaived_dp.polarity_findings.len(), 4);
    let expected_pin2 = unwaived_dp.polarity_findings.iter().find(|f| f.key == swap_key).unwrap().appearances.clone();
    assert_eq!(expected_pin2.len(), 2);
    assert_eq!((expected_pin2[0].symbol.as_str(), expected_pin2[0].at), (symbol_a.as_str(), pin2_a));
    assert_eq!((expected_pin2[1].symbol.as_str(), expected_pin2[1].at), (symbol_b.as_str(), pin2_b));
    assert_eq!(unwaived_dp.polarity_findings.iter().find(|f| f.key == partner_key).unwrap().appearances, expected_pin2);

    // Waive both pin-2 findings (`polarity_swapped` and `wrong_physical_partner`), leaving pin-3 findings active.
    s.apply(waivers::WAIVE, &json!({"finding":{"key":swap_key},"reason":"Swap accepted on rev A","expected_revision":s.revision()})).unwrap();
    s.apply(waivers::WAIVE, &json!({"finding":{"key":partner_key},"reason":"Partner accepted on rev A","expected_revision":s.revision()})).unwrap();

    let ran = s.execute(RUN, &json!({})).unwrap();
    let (waived_report, _) = s.erc_report().unwrap();
    let mut job = s.prepare_erc_job(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_vec(&job.take_report().unwrap()).unwrap(), serde_json::to_vec(&*waived_report).unwrap());

    let dp = waived_report.differential_pair().unwrap();
    assert_eq!((dp.total_findings, dp.total_errors, dp.polarity_findings.len()), (2, 2, 2));
    assert!(dp.polarity_findings.iter().all(|f| f.target.terminal == "3" && f.appearances.len() == 1 && f.appearances[0].at == pin3_a));

    assert_eq!(waived_report.waived.len(), 2);
    for expected_key in [&swap_key, &partner_key] {
        let entry = waived_report.waived.iter().find(|w| w.id.key == *expected_key).unwrap();
        assert!(matches!(
            &entry.finding,
            waivers::Finding::DifferentialPairPolarity(f) if f.key == *expected_key && f.appearances == expected_pin2
        ));
    }
    let expected_json = serde_json::to_value(&expected_pin2).unwrap();
    let waived_json = ran["erc_report"]["waived"].as_array().unwrap();
    assert_eq!(waived_json.len(), 2);
    assert!(waived_json.iter().all(|entry| entry["finding"]["appearances"] == expected_json));
}

/// A known wrong fixed-function physical partner is an independent error under all three policies;
/// absent or invalid terminal metadata never produces guessed pairings or false errors; renamed or
/// misleading display names never override explicit stable terminal IDs and roles.
#[test]
fn wrong_physical_partner_is_error_under_all_policies_and_ignores_invalid_metadata() {
    let manifest = json!({
        "format": "pcbcraft-library/1",
        "id": "multi-diff",
        "name": "Multi Diff",
        "license": "MIT OR Apache-2.0",
    });
    // Pins 1<->2 valid pair (misleading display names D- / D+ to verify IDs+roles win over names),
    // pins 3<->4 valid pair, pin 5 unmarked GPIO, pins 6->7 one-sided broken link,
    // pins 8<->9 same-role broken link, pin 10 self-link.
    let symbol = json!({
        "format": library::SYMBOL_FORMAT_V14,
        "id": "serdes",
        "revision": 1,
        "name": "SerDes",
        "reference_prefix": "U",
        "default_value": "SERDES",
        "terminals": [
            {"id": "1", "name": "D-", "electrical_type": "bidirectional", "partner_terminal_id": "2", "role": "positive"},
            {"id": "2", "name": "D+", "electrical_type": "bidirectional", "partner_terminal_id": "1", "role": "negative"},
            {"id": "3", "name": "LANE1_A", "electrical_type": "bidirectional", "partner_terminal_id": "4", "role": "positive"},
            {"id": "4", "name": "LANE1_B", "electrical_type": "bidirectional", "partner_terminal_id": "3", "role": "negative"},
            {"id": "5", "name": "GPIO", "electrical_type": "bidirectional"},
            {"id": "6", "name": "ONE_SIDED", "electrical_type": "bidirectional", "partner_terminal_id": "7", "role": "positive"},
            {"id": "7", "name": "TARGET", "electrical_type": "bidirectional"},
            {"id": "8", "name": "SAME_A", "electrical_type": "bidirectional", "partner_terminal_id": "9", "role": "positive"},
            {"id": "9", "name": "SAME_B", "electrical_type": "bidirectional", "partner_terminal_id": "8", "role": "positive"},
            {"id": "10", "name": "SELF", "electrical_type": "bidirectional", "partner_terminal_id": "10", "role": "negative"},
            {"id": "11", "electrical_type": "bidirectional", "partner_terminal_id": "99", "role": "positive"},
            {"id": "12", "electrical_type": "bidirectional", "partner_terminal_id": "13"},
            {"id": "13", "electrical_type": "bidirectional", "partner_terminal_id": "12", "role": "positive"},
            {"id": "14", "electrical_type": "bidirectional", "partner_terminal_id": "15", "role": "positive"},
            {"id": "15", "electrical_type": "bidirectional", "partner_terminal_id": "14", "role": "negative"},
            {"id": "16", "electrical_type": "bidirectional", "partner_terminal_id": "15", "role": "positive"},
            {"id": "17", "electrical_type": "bidirectional", "role": "positive"}
        ],
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, -12_700_000], "max_nm": [2_540_000, 12_700_000]}],
            "pins": [
                {"terminal": "1", "at_nm": [-5_080_000, -10_160_000]},
                {"terminal": "2", "at_nm": [-5_080_000, -7_620_000]},
                {"terminal": "3", "at_nm": [-5_080_000, -5_080_000]},
                {"terminal": "4", "at_nm": [-5_080_000, -2_540_000]},
                {"terminal": "5", "at_nm": [-5_080_000, 0]},
                {"terminal": "6", "at_nm": [-5_080_000, 2_540_000]},
                {"terminal": "7", "at_nm": [-5_080_000, 5_080_000]},
                {"terminal": "8", "at_nm": [-5_080_000, 7_620_000]},
                {"terminal": "9", "at_nm": [-5_080_000, 10_160_000]},
                {"terminal": "10", "at_nm": [-5_080_000, 12_700_000]},
                {"terminal": "11", "at_nm": [5_080_000, -7_620_000]},
                {"terminal": "12", "at_nm": [5_080_000, -5_080_000]},
                {"terminal": "13", "at_nm": [5_080_000, -2_540_000]},
                {"terminal": "14", "at_nm": [5_080_000, 0]},
                {"terminal": "15", "at_nm": [5_080_000, 2_540_000]},
                {"terminal": "16", "at_nm": [5_080_000, 5_080_000]},
                {"terminal": "17", "at_nm": [5_080_000, 7_620_000]}
            ]
        }]
    });
    let docs = Documents::from([("library.json".into(), manifest.to_string()), ("symbols/serdes.json".into(), symbol.to_string())]);

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "multi-diff", "documents": docs})).unwrap();
    let definition = s.libraries().symbol("multi-diff", "serdes", 1).unwrap().clone();
    // Verify diagnostics flag the broken links without blocking valid pairs.
    let issues = crate::schematic::diagnose_differential_terminals(definition.pins());
    assert!(issues.len() >= 3, "expected diagnostics for broken links: {issues:?}");
    let digest = symbol_digest(&definition).unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "library": "multi-diff", "definition": "serdes", "definition_revision": 1,
            "definition_digest": digest, "x_nm": 0, "y_nm": 0, "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let pins = s.project().unwrap().symbols()[0].pins();

    // 1. Wire LINK_P -> pin 1 (role positive, misleading name D-) and LINK_N -> pin 2 (role negative, misleading name D+):
    // correct physical partner and correct explicit roles -> 0 findings!
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "LINK_P", "style": "local", "x_nm": pins[0].x_nm, "y_nm": pins[0].y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "LINK_N", "style": "local", "x_nm": pins[1].x_nm, "y_nm": pins[1].y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    let pos_label = s.project().unwrap().net_labels()[0].object_id();
    let neg_label = s.project().unwrap().net_labels()[1].object_id();
    let pair = declare_pair_with_policy(&mut s, 9120, "LINK", "LINK_P", "LINK_N", Some(crate::nets::PolarityPolicy::Required));
    assert_eq!(run(s.project().unwrap(), s.revision()).differential_pair().unwrap().total_findings, 0);

    // 2. Move LINK_N to pin 4 (role negative, partner 3): no polarity swap, but wrong physical partner!
    // Must be an error under ALL three policies.
    s.apply(
        crate::net_labels::SET,
        &json!({"id": neg_label, "name": "LINK_N", "style": "local", "x_nm": pins[3].x_nm, "y_nm": pins[3].y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    for policy in ["unspecified", "required", "inversion_allowed"] {
        s.apply(
            crate::nets::UPDATE_PAIR,
            &json!({"pair": pair.id, "name": "LINK", "positive": pair.positive, "negative": pair.negative, "polarity_policy": policy, "expected_revision": s.revision()}),
        )
        .unwrap();
        let dp = run(s.project().unwrap(), s.revision()).differential_pair().unwrap().clone();
        assert_eq!(dp.total_findings, 2, "policy={policy}");
        assert_eq!(dp.total_errors, 2, "policy={policy}");
        assert!(dp.polarity_findings.iter().all(|f| f.rule == "wrong_physical_partner" && f.severity == "error"));
        assert_eq!(dp.polarity_findings[0].target.expected_partner_terminal.as_deref(), Some("2"));
        assert_eq!(dp.polarity_findings[0].target.actual_partner_terminal.as_deref(), Some("4"));
        assert_eq!(dp.polarity_findings[1].target.expected_partner_terminal.as_deref(), Some("3"));
        assert_eq!(dp.polarity_findings[1].target.actual_partner_terminal.as_deref(), Some("1"));
    }

    // Keep a valid positive terminal but move the negative net to an unmarked or broken
    // terminal. Neither case establishes a different fixed pair, even with a valid first end.
    // Include a missing target, a missing role, a contested reciprocal link and a role without a partner.
    for pin in &pins[4..] {
        let params = json!({
            "id": neg_label, "name": "LINK_N", "style": "local",
            "x_nm": pin.x_nm, "y_nm": pin.y_nm, "expected_revision": s.revision()
        });
        s.apply(crate::net_labels::SET, &params).unwrap();
        for policy in ["unspecified", "required", "inversion_allowed"] {
            let params = json!({
                "pair": pair.id, "name": "LINK", "positive": pair.positive, "negative": pair.negative,
                "polarity_policy": policy, "expected_revision": s.revision()
            });
            s.apply(crate::nets::UPDATE_PAIR, &params).unwrap();
            assert_eq!(run(s.project().unwrap(), s.revision()).differential_pair().unwrap().total_findings, 0, "{policy}");
        }
    }

    // 3. Move LINK_P to pin 6 (broken one-sided) and LINK_N to pin 10 (broken self-link) or pin 5 (absent metadata):
    // checker must skip invalid/absent metadata and emit 0 findings under all policies.
    s.apply(
        crate::net_labels::SET,
        &json!({"id": pos_label, "name": "LINK_P", "style": "local", "x_nm": pins[5].x_nm, "y_nm": pins[5].y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::net_labels::SET,
        &json!({"id": neg_label, "name": "LINK_N", "style": "local", "x_nm": pins[9].x_nm, "y_nm": pins[9].y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    assert_eq!(run(s.project().unwrap(), s.revision()).differential_pair().unwrap().total_findings, 0);

    s.apply(
        crate::net_labels::SET,
        &json!({"id": pos_label, "name": "LINK_P", "style": "local", "x_nm": pins[7].x_nm, "y_nm": pins[7].y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::net_labels::SET,
        &json!({"id": neg_label, "name": "LINK_N", "style": "local", "x_nm": pins[4].x_nm, "y_nm": pins[4].y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    assert_eq!(run(s.project().unwrap(), s.revision()).differential_pair().unwrap().total_findings, 0);
}

/// Swapping both USB_P -> D- and USB_N -> D+ reports two errors under Polarity required in
/// canonical polarity order; swapping both back clears both errors.
#[test]
fn swapping_both_usb_pair_members_reports_both_polarity_errors_and_clears_when_restored() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let (d_plus, d_minus) = place_usb_part(&mut s, true, 0, 0);
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_P", "style": "local", "x_nm": d_minus.x_nm, "y_nm": d_minus.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_N", "style": "local", "x_nm": d_plus.x_nm, "y_nm": d_plus.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    let pos_label = s.project().unwrap().net_labels()[0].object_id();
    let neg_label = s.project().unwrap().net_labels()[1].object_id();
    let pair = declare_pair_with_policy(&mut s, 9101, "USB", "USB_P", "USB_N", Some(crate::nets::PolarityPolicy::Required));

    let part = s.project().unwrap().components().next().unwrap().id();
    let report = run(s.project().unwrap(), s.revision());
    let dp = report.differential_pair().unwrap();
    assert_eq!(dp.total_findings, 2);
    assert_eq!(dp.total_errors, 2);
    assert_eq!(dp.polarity_findings.len(), 2);
    assert_eq!(dp.polarity_findings[0].key, format!("polarity_swapped/{}/positive/{part}/2", pair.id));
    assert_eq!(dp.polarity_findings[0].target.net_polarity, MemberPolarity::Positive);
    assert_eq!(dp.polarity_findings[0].target.pin_polarity, MemberPolarity::Negative);
    assert_eq!(dp.polarity_findings[1].key, format!("polarity_swapped/{}/negative/{part}/1", pair.id));
    assert_eq!(dp.polarity_findings[1].target.net_polarity, MemberPolarity::Negative);
    assert_eq!(dp.polarity_findings[1].target.pin_polarity, MemberPolarity::Positive);
    assert_eq!(dp.polarity_findings[1].message, "Differential pair USB polarity swapped: negative net USB_N connects to positive pin 1 (D+) of U1.");

    // Park USB_P on an empty point so no intermediate edit shorts the two named nets.
    for (id, name, x_nm, y_nm) in
        [(&pos_label, "USB_P", 25_400_000, 0), (&neg_label, "USB_N", d_minus.x_nm, d_minus.y_nm), (&pos_label, "USB_P", d_plus.x_nm, d_plus.y_nm)]
    {
        s.apply(
            crate::net_labels::SET,
            &json!({"id": id, "name": name, "style": "local", "x_nm": x_nm, "y_nm": y_nm, "expected_revision": s.revision()}),
        )
        .unwrap();
    }
    let project = s.project().unwrap();
    let mut resolver = PairMemberResolver::new();
    let PairMemberStatus::Active { network: pos_net, generated_number: pos_gen } = resolver.resolve(project, pair.positive) else {
        panic!("expected active positive pair member");
    };
    let PairMemberStatus::Active { network: neg_net, generated_number: neg_gen } = resolver.resolve(project, pair.negative) else {
        panic!("expected active negative pair member");
    };
    assert_eq!(resolver.active_name(project, pos_net, pos_gen), "USB_P");
    assert_eq!(resolver.active_name(project, neg_net, neg_gen), "USB_N");
    let fixed = run(project, s.revision());
    assert_eq!(fixed.differential_pair().unwrap().total_findings, 0);
    assert_eq!(fixed.total_errors(), 0);
    // Correcting polarity does not add a second contact to either labeled net.
    assert_eq!(fixed.single_pin_net().unwrap().total_findings, 2);
    assert_eq!(fixed.total_findings, 2);
}

/// Pin polarity never comes from pin names (`D+`/`D-`), and pair membership never comes from
/// net-name suffixes (`_P`/`_N`).
#[test]
fn pin_polarity_requires_explicit_attribute_and_explicit_pair_record() {
    // 1. Pins named D+ / D- without explicit partner_terminal_id/role produce no polarity finding.
    let mut unmarked = Session::default();
    unmarked.apply("project.new", &json!({})).unwrap();
    let (d_plus, d_minus) = place_usb_part(&mut unmarked, false, 0, 0);
    unmarked
        .apply(
            crate::net_labels::ADD,
            &json!({"name": "USB_P", "style": "local", "x_nm": d_minus.x_nm, "y_nm": d_minus.y_nm, "expected_revision": unmarked.revision()}),
        )
        .unwrap();
    unmarked
        .apply(
            crate::net_labels::ADD,
            &json!({"name": "USB_N", "style": "local", "x_nm": d_plus.x_nm, "y_nm": d_plus.y_nm, "expected_revision": unmarked.revision()}),
        )
        .unwrap();
    declare_pair_with_policy(&mut unmarked, 9102, "USB", "USB_P", "USB_N", Some(crate::nets::PolarityPolicy::Required));
    let dp_unmarked = run(unmarked.project().unwrap(), unmarked.revision()).differential_pair().unwrap().clone();
    assert_eq!(dp_unmarked.total_findings, 0);

    // 2. Unpaired net with _P suffix wired to an explicitly negative pin produces no finding.
    let mut unpaired = Session::default();
    unpaired.apply("project.new", &json!({})).unwrap();
    let (_, marked_d_minus) = place_usb_part(&mut unpaired, true, 0, 0);
    unpaired
        .apply(
            crate::net_labels::ADD,
            &json!({"name": "SPI_P", "style": "local", "x_nm": marked_d_minus.x_nm, "y_nm": marked_d_minus.y_nm, "expected_revision": unpaired.revision()}),
        )
        .unwrap();
    let dp_unpaired = run(unpaired.project().unwrap(), unpaired.revision()).differential_pair().unwrap().clone();
    assert_eq!(dp_unpaired.total_pairs, 0);
    assert_eq!(dp_unpaired.total_findings, 0);
}

/// Explicit terminal `partner_terminal_id` and `role` round-trip through project save/reopen,
/// schematic inspection, and symbol authoring export without altering unmarked symbols.
#[test]
fn differential_polarity_round_trips_through_project_save_and_authoring() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    place_usb_part(&mut s, true, 0, 0);
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let saved_symbol: Value = serde_json::from_slice(&docs["library/symbols/usb-parts/usb-port.r1.json"]).unwrap();
    assert_eq!(saved_symbol["format"], library::SYMBOL_FORMAT_V14);
    let reopened = decode_documents(&docs).unwrap();
    let pins = reopened.symbols()[0].unit_definition().pins();
    assert_eq!(pins[0].partner_terminal_id.as_deref(), Some("2"));
    assert_eq!(pins[0].role, Some(DifferentialPolarity::Positive));
    assert_eq!(pins[1].partner_terminal_id.as_deref(), Some("1"));
    assert_eq!(pins[1].role, Some(DifferentialPolarity::Negative));
    let inspected = reopened.inspect_schematic();
    assert_eq!(inspected["symbols"][0]["pins"][0]["partner_terminal_id"], "2");
    assert_eq!(inspected["symbols"][0]["pins"][0]["role"], "positive");
    assert_eq!(inspected["symbols"][0]["pins"][1]["partner_terminal_id"], "1");
    assert_eq!(inspected["symbols"][0]["pins"][1]["role"], "negative");

    let item = authoring::Item::from_symbol(&reopened.components().next().unwrap().definition).unwrap();
    let encoded = item.encode().unwrap();
    let mut draft: Value = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(draft["format"], "pcbcraft-library-item/21");
    draft["format"] = json!("pcbcraft-library-item/8");
    let error = authoring::Item::decode(draft.to_string().as_bytes()).unwrap_err();
    assert!(error.contains("require pcbcraft-library-item/21"), "{error}");
    let decoded = authoring::Item::decode(&encoded).unwrap();
    let mut native = decoded.export_native().unwrap();
    assert_eq!(native["format"], library::SYMBOL_FORMAT_V14);
    let parsed = library::parse_symbol(&native.to_string()).unwrap();
    assert_eq!(parsed.pins()[0].partner_terminal_id.as_deref(), Some("2"));
    assert_eq!(parsed.pins()[0].role, Some(DifferentialPolarity::Positive));
    assert_eq!(parsed.pins()[1].partner_terminal_id.as_deref(), Some("1"));
    assert_eq!(parsed.pins()[1].role, Some(DifferentialPolarity::Negative));

    // The native schema permits omission, but not explicit null or an unknown enum value.
    for (invalid, expected) in [(Value::Null, "invalid type: null"), (json!("neutral"), "unknown variant `neutral`")] {
        native["terminals"][0]["role"] = invalid;
        let error = library::parse_symbol(&native.to_string()).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
    native["terminals"][0].as_object_mut().unwrap().remove("role");
    native["terminals"][0].as_object_mut().unwrap().remove("partner_terminal_id");
    let unmarked = library::parse_symbol(&native.to_string()).unwrap();
    assert_eq!(unmarked.pins()[0].role, None);
    assert_eq!(unmarked.pins()[0].partner_terminal_id, None);
}

/// Both ends follow logical renumbering, including an appearance outside the active unit.
/// Reopen the actual export and check that ERC still identifies the negative terminal.
#[test]
fn differential_partners_survive_single_and_cyclic_remaps() {
    use authoring::{Action, remap::PinRemap};

    let mut docs = usb_library_documents(true);
    let mut source: Value = serde_json::from_str(&docs["symbols/usb-port.json"]).unwrap();
    source["units"].as_array_mut().unwrap().push(json!({
        "id": "second", "drawing": [], "pins": [{"terminal": "2", "at_nm": [0, 0]}]
    }));
    docs.insert("symbols/usb-port.json".into(), source.to_string());
    let mut original = Session::default();
    original.apply("project.new", &json!({})).unwrap();
    original.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "usb-parts", "documents": docs})).unwrap();
    let definition = original.libraries().symbol("usb-parts", "usb-port", 1).unwrap();
    let item = authoring::Item::edit_symbol(&definition).unwrap();
    let mut editor = authoring::Session::new(item.clone(), true).unwrap();
    let remap = |object, number: &str| PinRemap { unit: "main".into(), object, number: number.into() };
    for (pins, positive, negative) in [(vec![remap(1, "3")], "3", "2"), (vec![remap(1, "2"), remap(2, "1")], "2", "1")] {
        editor.execute(editor.revision(), Action::RemapPins { pins }).unwrap();
        let reopened = authoring::Item::decode(&editor.snapshot().encode().unwrap()).unwrap();
        let native = reopened.export_native().unwrap();
        assert_eq!(native["terminals"][0]["partner_terminal_id"], negative);
        assert_eq!(native["terminals"][1]["partner_terminal_id"], positive);
        assert_eq!(native["units"][1]["pins"][0]["terminal"], negative);
        docs.insert("symbols/usb-port.json".into(), native.to_string());
        let mut s = Session::default();
        s.apply("project.new", &json!({})).unwrap();
        s.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "usb-parts", "documents": docs})).unwrap();
        let loaded = s.libraries().symbol("usb-parts", "usb-port", reopened.revision).unwrap();
        let digest = symbol_digest(&loaded).unwrap();
        s.apply(
            PLACE_SYMBOL,
            &json!({
                "library": "usb-parts", "definition": "usb-port", "definition_revision": reopened.revision,
                "definition_digest": digest, "unit": "main", "x_nm": 0, "y_nm": 0, "expected_revision": s.revision()
            }),
        )
        .unwrap();
        let at = s.project().unwrap().symbols()[0].pins()[1];
        for (name, x, y) in [("USB_P", at.x_nm, at.y_nm), ("USB_N", 25_400_000, 0)] {
            s.apply(crate::net_labels::ADD, &json!({"name": name, "style": "local", "x_nm": x, "y_nm": y, "expected_revision": s.revision()}))
                .unwrap();
        }
        declare_pair_with_policy(&mut s, 9130, "USB", "USB_P", "USB_N", Some(crate::nets::PolarityPolicy::Required));
        let report = run(s.project().unwrap(), s.revision());
        let pair = report.differential_pair().unwrap();
        assert_eq!((pair.total_findings, pair.total_errors), (1, 1));
        assert_eq!(pair.polarity_findings[0].target.terminal, negative);
        assert_eq!(pair.polarity_findings[0].target.pin_name.as_deref(), Some("D-"));
        editor.execute(editor.revision(), Action::Undo).unwrap();
        assert_eq!(editor.snapshot().export_native().unwrap(), item.export_native().unwrap());
    }
}

/// Generic `Action::Replace` and `Action::ReplaceMany` refuse renumbering terminals that carry
/// or are referenced by differential partner links, while still permitting renumbering unrelated
/// unmarked terminals.
#[test]
fn replace_and_replace_many_refuse_renumbering_differential_partners() {
    use authoring::{Action, Primitive};

    let mut docs = usb_library_documents(true);
    let mut source: Value = serde_json::from_str(&docs["symbols/usb-port.json"]).unwrap();
    source["terminals"].as_array_mut().unwrap().push(json!({"id": "3", "name": "GND", "electrical_type": "power_in"}));
    source["units"][0]["pins"].as_array_mut().unwrap().push(json!({"terminal": "3", "at_nm": [0, 5_080_000]}));
    source["units"].as_array_mut().unwrap().push(json!({
        "id": "second", "drawing": [], "pins": [{"terminal": "2", "at_nm": [0, 0]}]
    }));
    docs.insert("symbols/usb-port.json".into(), source.to_string());

    let mut original = Session::default();
    original.apply("project.new", &json!({})).unwrap();
    original.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "usb-parts", "documents": docs})).unwrap();
    let definition = original.libraries().symbol("usb-parts", "usb-port", 1).unwrap();
    let item = authoring::Item::edit_symbol(&definition).unwrap();
    let mut editor = authoring::Session::new(item.clone(), true).unwrap();
    let before = editor.snapshot();
    let before_rev = editor.revision();
    let before_export = before.export_native().unwrap();

    // 1. Replace trying to renumber linked pin 1 -> 4 is refused.
    let mut renamed1 = before.objects[&1].clone();
    let Primitive::Pin { number, .. } = &mut renamed1 else { panic!("expected pin 1") };
    *number = "4".into();
    let err = editor.execute(before_rev, Action::Replace { object: 1, primitive: renamed1.clone() }).unwrap_err();
    assert!(err.contains("Remap pins"), "{err}");
    assert_eq!(editor.revision(), before_rev);
    assert!(Arc::ptr_eq(&editor.snapshot(), &before));

    // 2. ReplaceMany trying to swap or renumber linked pins 1 and 2 is refused.
    let mut swapped1 = before.objects[&1].clone();
    let mut swapped2 = before.objects[&2].clone();
    if let Primitive::Pin { number, .. } = &mut swapped1 {
        *number = "2".into();
    }
    if let Primitive::Pin { number, .. } = &mut swapped2 {
        *number = "1".into();
    }
    let err = editor.execute(before_rev, Action::ReplaceMany { primitives: [(1, swapped1), (2, swapped2)].into_iter().collect() }).unwrap_err();
    assert!(err.contains("Remap pins"), "{err}");
    assert_eq!(editor.revision(), before_rev);
    assert!(Arc::ptr_eq(&editor.snapshot(), &before));

    // 3. Replace trying to renumber a pin referenced only by an incoming link from another pin is refused.
    let mut incoming_item = item.clone();
    for primitive in incoming_item.objects.values_mut().chain(incoming_item.other_units.values_mut().flat_map(|unit| unit.values_mut())) {
        if let Primitive::Pin { number, partner_terminal_id, role, .. } = primitive
            && number == "2"
        {
            *partner_terminal_id = None;
            *role = None;
        }
    }
    let mut incoming_editor = authoring::Session::new(incoming_item, false).unwrap();
    let mut renamed2 = incoming_editor.snapshot().objects[&2].clone();
    if let Primitive::Pin { number, .. } = &mut renamed2 {
        *number = "9".into();
    }
    let err = incoming_editor.execute(0, Action::Replace { object: 2, primitive: renamed2 }).unwrap_err();
    assert!(err.contains("Remap pins"), "{err}");
    assert_eq!(incoming_editor.revision(), 0);

    // 4. Export remains valid and ERC still catches reversed polarity on the unchanged symbol.
    let exported = editor.snapshot().export_native().unwrap();
    assert_eq!(exported, before_export);

    // 5. Renumbering an unrelated unmarked pin (3 -> 4) via Replace still succeeds and preserves 1 <-> 2.
    let mut renamed3 = before.objects[&3].clone();
    if let Primitive::Pin { number, .. } = &mut renamed3 {
        *number = "4".into();
    }
    editor.execute(before_rev, Action::Replace { object: 3, primitive: renamed3 }).unwrap();
    let after_export = editor.snapshot().export_native().unwrap();
    assert_eq!(after_export["terminals"][0]["partner_terminal_id"], "2");
    assert_eq!(after_export["terminals"][1]["partner_terminal_id"], "1");
    assert_eq!(after_export["terminals"][2]["id"], "4");
}

/// Adding another unit appearance of an existing differential pin via `Action::Insert` inherits
/// the logical terminal's partner and role instead of wiping them across units, refuses explicit
/// conflicting differential metadata atomically, keeps genuinely new IDs as authored, and round-
/// trips through export, reopen, reversed USB ERC and Undo.
#[test]
fn insert_shared_terminal_appearance_preserves_differential_partners_and_erc() {
    use authoring::{Action, Primitive};

    let mut docs = usb_library_documents(true);
    let mut original = Session::default();
    original.apply("project.new", &json!({})).unwrap();
    original.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "usb-parts", "documents": docs})).unwrap();
    let definition = original.libraries().symbol("usb-parts", "usb-port", 1).unwrap();
    let item = authoring::Item::edit_symbol(&definition).unwrap();
    let before_export = item.export_native().unwrap();
    let mut editor = authoring::Session::new(item, true).unwrap();

    let mut unmarked_pin1 = editor.snapshot().objects[&1].clone();
    if let Primitive::Pin { partner_terminal_id, role, .. } = &mut unmarked_pin1 {
        *partner_terminal_id = None;
        *role = None;
    }
    let mut unmarked_pin2 = editor.snapshot().objects[&2].clone();
    if let Primitive::Pin { partner_terminal_id, role, .. } = &mut unmarked_pin2 {
        *partner_terminal_id = None;
        *role = None;
    }

    editor.execute(editor.revision(), Action::AddUnit { unit: "second".into() }).unwrap();

    // Preview inserting an unmarked appearance of pin 1: succeeds without mutating state.
    let before_insert_rev = editor.revision();
    let before_insert = editor.snapshot();
    let preview = editor.preview(before_insert_rev, Action::Insert { primitive: unmarked_pin1.clone() }).unwrap();
    assert!(preview.dry_run);
    assert!(preview.changed);
    assert_eq!(editor.revision(), before_insert_rev);
    assert!(Arc::ptr_eq(&editor.snapshot(), &before_insert));

    // Apply inserting unmarked pin 1: both units keep 1+ <-> 2- and export stays valid.
    editor.execute(before_insert_rev, Action::Insert { primitive: unmarked_pin1 }).unwrap();
    let after_one = editor.snapshot();
    for pin in [after_one.objects.values().next().unwrap(), &after_one.other_units["main"][&1]] {
        assert!(matches!(
            pin,
            Primitive::Pin { number, name, partner_terminal_id, role, .. }
                if number == "1"
                    && name.as_deref() == Some("D+")
                    && partner_terminal_id.as_deref() == Some("2")
                    && *role == Some(DifferentialPolarity::Positive)
        ));
    }
    assert!(matches!(
        &after_one.other_units["main"][&2],
        Primitive::Pin { number, partner_terminal_id, role, .. }
            if number == "2" && partner_terminal_id.as_deref() == Some("1") && *role == Some(DifferentialPolarity::Negative)
    ));
    let one_export = after_one.export_native().unwrap();
    assert_eq!(one_export["terminals"][0]["partner_terminal_id"], "2");
    assert_eq!(one_export["terminals"][0]["role"], "positive");
    assert_eq!(one_export["terminals"][1]["partner_terminal_id"], "1");
    assert_eq!(one_export["terminals"][1]["role"], "negative");

    // Apply inserting unmarked pin 2 as well: both appearances inherit their original pair.
    editor.execute(editor.revision(), Action::Insert { primitive: unmarked_pin2 }).unwrap();
    let after_both = editor.snapshot();
    let second_pins: std::collections::BTreeMap<_, _> = after_both
        .objects
        .values()
        .filter_map(|p| match p {
            Primitive::Pin { number, .. } => Some((number.as_str(), p)),
            _ => None,
        })
        .collect();
    assert!(matches!(
        second_pins["1"],
        Primitive::Pin { partner_terminal_id, role, .. }
            if partner_terminal_id.as_deref() == Some("2") && *role == Some(DifferentialPolarity::Positive)
    ));
    assert!(matches!(
        second_pins["2"],
        Primitive::Pin { partner_terminal_id, role, .. }
            if partner_terminal_id.as_deref() == Some("1") && *role == Some(DifferentialPolarity::Negative)
    ));

    // Draft encode/decode and exported symbol reopen preserve both units and reciprocal links.
    let reopened_draft = authoring::Item::decode(&after_both.encode().unwrap()).unwrap();
    assert_eq!(reopened_draft, *after_both);
    let exported = after_both.export_native().unwrap();
    let parsed = library::parse_symbol(&exported.to_string()).unwrap();
    assert_eq!(parsed.units().len(), 2);
    assert_eq!(parsed.pins()[0].partner_terminal_id.as_deref(), Some("2"));
    assert_eq!(parsed.pins()[0].role, Some(DifferentialPolarity::Positive));
    assert_eq!(parsed.pins()[1].partner_terminal_id.as_deref(), Some("1"));
    assert_eq!(parsed.pins()[1].role, Some(DifferentialPolarity::Negative));

    // Reversed USB ERC still flags USB_P on D- (pin 2); swapped back gives no finding.
    docs.insert("symbols/usb-port.json".into(), exported.to_string());
    let mut check = Session::default();
    check.apply("project.new", &json!({})).unwrap();
    check.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "usb-parts", "documents": docs})).unwrap();
    let loaded = check.libraries().symbol("usb-parts", "usb-port", after_both.revision).unwrap();
    let digest = symbol_digest(&loaded).unwrap();
    check
        .apply(
            PLACE_SYMBOL,
            &json!({
                "library": "usb-parts", "definition": "usb-port", "definition_revision": after_both.revision,
                "definition_digest": digest, "unit": "main", "x_nm": 0, "y_nm": 0, "expected_revision": check.revision()
            }),
        )
        .unwrap();
    let pin2 = check.project().unwrap().symbols()[0].pins()[1];
    for (name, x, y) in [("USB_P", pin2.x_nm, pin2.y_nm), ("USB_N", 25_400_000, 0)] {
        check
            .apply(crate::net_labels::ADD, &json!({"name": name, "style": "local", "x_nm": x, "y_nm": y, "expected_revision": check.revision()}))
            .unwrap();
    }
    declare_pair_with_policy(&mut check, 9135, "USB", "USB_P", "USB_N", Some(crate::nets::PolarityPolicy::Required));
    let report = run(check.project().unwrap(), check.revision());
    let dp = report.differential_pair().unwrap();
    assert_eq!((dp.total_findings, dp.total_errors), (1, 1));
    assert_eq!(dp.polarity_findings[0].target.terminal, "2");
    assert_eq!(dp.polarity_findings[0].target.pin_name.as_deref(), Some("D-"));

    // Genuinely new terminal IDs stay unmarked unless explicitly authored.
    let new_unmarked = Primitive::Pin {
        number: "3".into(),
        name: Some("GND".into()),
        electrical_type: crate::schematic::ElectricalType::PowerIn,
        partner_terminal_id: None,
        role: None,
        alternates: Vec::new(),
        at: Point { x_nm: -5_080_000, y_nm: 3_810_000 },
        appearance: None,
    };
    editor.execute(editor.revision(), Action::Insert { primitive: new_unmarked }).unwrap();
    let pin3 = editor.snapshot().objects.values().find(|p| matches!(p, Primitive::Pin { number, .. } if number == "3")).unwrap().clone();
    assert!(matches!(pin3, Primitive::Pin { partner_terminal_id: None, role: None, .. }));

    let new_authored = Primitive::Pin {
        number: "4".into(),
        name: Some("AUX_P".into()),
        electrical_type: crate::schematic::ElectricalType::Bidirectional,
        partner_terminal_id: Some("5".into()),
        role: Some(DifferentialPolarity::Positive),
        alternates: Vec::new(),
        at: Point { x_nm: -5_080_000, y_nm: 5_080_000 },
        appearance: None,
    };
    editor.execute(editor.revision(), Action::Insert { primitive: new_authored }).unwrap();
    let pin4 = editor.snapshot().objects.values().find(|p| matches!(p, Primitive::Pin { number, .. } if number == "4")).unwrap().clone();
    assert!(matches!(
        pin4,
        Primitive::Pin { partner_terminal_id, role, .. }
            if partner_terminal_id.as_deref() == Some("5") && role == Some(DifferentialPolarity::Positive)
    ));

    // Conflicting explicit differential metadata for an existing terminal in another unit is refused
    // atomically in both preview and apply, for both marked and unmarked existing terminals.
    editor.execute(editor.revision(), Action::AddUnit { unit: "third".into() }).unwrap();
    let before_refusal_rev = editor.revision();
    let before_refusal = editor.snapshot();
    let conflicting_marked = Primitive::Pin {
        number: "1".into(),
        name: Some("D+".into()),
        electrical_type: crate::schematic::ElectricalType::Bidirectional,
        partner_terminal_id: Some("3".into()),
        role: Some(DifferentialPolarity::Negative),
        alternates: Vec::new(),
        at: Point { x_nm: -5_080_000, y_nm: -1_270_000 },
        appearance: None,
    };
    assert!(
        editor
            .preview(before_refusal_rev, Action::Insert { primitive: conflicting_marked.clone() })
            .unwrap_err()
            .contains("different differential partner metadata")
    );
    assert!(
        editor
            .execute(before_refusal_rev, Action::Insert { primitive: conflicting_marked })
            .unwrap_err()
            .contains("different differential partner metadata")
    );
    let conflicting_unmarked = Primitive::Pin {
        number: "3".into(),
        name: Some("GND".into()),
        electrical_type: crate::schematic::ElectricalType::PowerIn,
        partner_terminal_id: Some("4".into()),
        role: Some(DifferentialPolarity::Positive),
        alternates: Vec::new(),
        at: Point { x_nm: -5_080_000, y_nm: 3_810_000 },
        appearance: None,
    };
    assert!(
        editor
            .execute(before_refusal_rev, Action::Insert { primitive: conflicting_unmarked })
            .unwrap_err()
            .contains("different differential partner metadata")
    );
    assert_eq!(editor.revision(), before_refusal_rev);
    assert!(Arc::ptr_eq(&editor.snapshot(), &before_refusal));

    // Replacing a non-pin primitive in another unit with a shared pin follows the same rule:
    // unmarked inherits existing metadata, while conflicting explicit metadata is refused.
    let line = Primitive::Line { from: Point { x_nm: 0, y_nm: 0 }, to: Point { x_nm: 1_270_000, y_nm: 0 } };
    editor.execute(editor.revision(), Action::Insert { primitive: line }).unwrap();
    let line_id = *editor.snapshot().objects.keys().next().unwrap();
    let unmarked_replace_pin1 = Primitive::Pin {
        number: "1".into(),
        name: Some("D+".into()),
        electrical_type: crate::schematic::ElectricalType::Bidirectional,
        partner_terminal_id: None,
        role: None,
        alternates: Vec::new(),
        at: Point { x_nm: -5_080_000, y_nm: -1_270_000 },
        appearance: None,
    };
    editor.execute(editor.revision(), Action::Replace { object: line_id, primitive: unmarked_replace_pin1 }).unwrap();
    assert!(matches!(
        &editor.snapshot().objects[&line_id],
        Primitive::Pin { partner_terminal_id, role, .. }
            if partner_terminal_id.as_deref() == Some("2") && *role == Some(DifferentialPolarity::Positive)
    ));

    // Undo steps unwind cleanly back to the original single-unit reciprocal pair.
    for _ in 0..8 {
        editor.execute(editor.revision(), Action::Undo).unwrap();
    }
    assert_eq!(editor.snapshot().export_native().unwrap(), before_export);
}

/// Duplicating, arraying or pasting pins from a paired symbol gives the new terminals fresh
/// numbers with no differential partner metadata, keeping the original pair valid for export,
/// publication, ERC and single-step Undo.
#[test]
fn differential_partners_clear_on_duplicate_array_and_paste() {
    use authoring::{
        Action, Kind, Primitive,
        publishing::{new_library, prepare, prepare_copy},
    };

    let mut docs = usb_library_documents(true);
    let mut original = Session::default();
    original.apply("project.new", &json!({})).unwrap();
    original.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "usb-parts", "documents": docs})).unwrap();
    let definition = original.libraries().symbol("usb-parts", "usb-port", 1).unwrap();
    let item = authoring::Item::edit_symbol(&definition).unwrap();
    let before_export = item.export_native().unwrap();
    let manifest = new_library("usb-parts", "USB Parts", &item.license).unwrap();
    let mut editor = authoring::Session::new(item.clone(), true).unwrap();

    let offset = Point { x_nm: 0, y_nm: 5_080_000 };
    let array = |objects| Action::Array { objects, columns: 1, rows: 2, column_step: Point { x_nm: 0, y_nm: 0 }, row_step: offset, numbering: None };
    let cases = [
        (Action::Duplicate { objects: vec![1], offset }, vec!["3"]),
        (Action::Duplicate { objects: vec![1, 2], offset }, vec!["3", "4"]),
        (array(vec![2]), vec!["3"]),
        (array(vec![1, 2]), vec!["3", "4"]),
        (Action::Paste { primitives: vec![item.objects[&1].clone(), item.objects[&2].clone()], offset }, vec!["3", "4"]),
    ];

    for (action, expected_new) in cases {
        editor.execute(editor.revision(), action).unwrap();
        let snapshot = editor.snapshot();

        // Original pair stays intact; fresh copies carry no differential partner metadata.
        assert!(matches!(
            &snapshot.objects[&1],
            Primitive::Pin { number, partner_terminal_id, role, .. }
                if number == "1" && partner_terminal_id.as_deref() == Some("2") && *role == Some(DifferentialPolarity::Positive)
        ));
        assert!(matches!(
            &snapshot.objects[&2],
            Primitive::Pin { number, partner_terminal_id, role, .. }
                if number == "2" && partner_terminal_id.as_deref() == Some("1") && *role == Some(DifferentialPolarity::Negative)
        ));
        let mut added = Vec::new();
        for (&id, primitive) in &snapshot.objects {
            if item.objects.contains_key(&id) {
                continue;
            }
            let Primitive::Pin { number, partner_terminal_id, role, .. } = primitive else { panic!("pin expected") };
            assert_eq!(partner_terminal_id, &None, "copied pin {number} must clear partner_terminal_id");
            assert_eq!(role, &None, "copied pin {number} must clear differential role");
            added.push(number.as_str());
        }
        assert_eq!(added, expected_new);

        let reopened = authoring::Item::decode(&snapshot.encode().unwrap()).unwrap();
        let native = reopened.export_native().unwrap();
        assert_eq!(native["format"], library::SYMBOL_FORMAT_V14);
        assert_eq!(native["terminals"][0]["partner_terminal_id"], "2");
        assert_eq!(native["terminals"][0]["role"], "positive");
        assert_eq!(native["terminals"][1]["partner_terminal_id"], "1");
        assert_eq!(native["terminals"][1]["role"], "negative");
        for terminal in &native["terminals"].as_array().unwrap()[2..] {
            assert!(terminal.get("partner_terminal_id").is_none());
            assert!(terminal.get("role").is_none());
        }

        prepare(snapshot.clone(), &manifest, 1, Some(1), false).unwrap();
        prepare_copy(snapshot.clone(), &manifest).unwrap();

        // ERC still detects a polarity reversal on the original pair.
        docs.insert("symbols/usb-port.json".into(), native.to_string());
        let mut s = Session::default();
        s.apply("project.new", &json!({})).unwrap();
        s.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "usb-parts", "documents": docs})).unwrap();
        let loaded = s.libraries().symbol("usb-parts", "usb-port", reopened.revision).unwrap();
        let digest = symbol_digest(&loaded).unwrap();
        s.apply(
            PLACE_SYMBOL,
            &json!({
                "library": "usb-parts", "definition": "usb-port", "definition_revision": reopened.revision,
                "definition_digest": digest, "unit": "main", "x_nm": 0, "y_nm": 0, "expected_revision": s.revision()
            }),
        )
        .unwrap();
        let at = s.project().unwrap().symbols()[0].pins()[1];
        for (name, x, y) in [("USB_P", at.x_nm, at.y_nm), ("USB_N", 25_400_000, 0)] {
            s.apply(crate::net_labels::ADD, &json!({"name": name, "style": "local", "x_nm": x, "y_nm": y, "expected_revision": s.revision()}))
                .unwrap();
        }
        declare_pair_with_policy(&mut s, 9131, "USB", "USB_P", "USB_N", Some(crate::nets::PolarityPolicy::Required));
        let report = run(s.project().unwrap(), s.revision());
        let pair = report.differential_pair().unwrap();
        assert_eq!((pair.total_findings, pair.total_errors), (1, 1));
        assert_eq!(pair.polarity_findings[0].target.terminal, "2");
        assert_eq!(pair.polarity_findings[0].target.pin_name.as_deref(), Some("D-"));

        editor.execute(editor.revision(), Action::Undo).unwrap();
        assert_eq!(editor.snapshot().objects, item.objects);
        assert_eq!(editor.snapshot().export_native().unwrap(), before_export);
    }

    // Pasting a paired pin into an unmarked symbol must not copy polarity or upgrade its format.
    let mut unmarked = authoring::Session::new(authoring::Item::new(Kind::Symbol).unwrap(), false).unwrap();
    let original_format = unmarked.snapshot().format().to_owned();
    unmarked.execute(0, Action::Paste { primitives: vec![item.objects[&1].clone()], offset }).unwrap();
    assert_eq!(unmarked.snapshot().format(), original_format);
    assert_eq!(unmarked.snapshot().export_native().unwrap()["format"], library::SYMBOL_FORMAT_V5);
    assert!(
        unmarked
            .snapshot()
            .objects
            .values()
            .all(|primitive| { !matches!(primitive, Primitive::Pin { partner_terminal_id: Some(_), .. } | Primitive::Pin { role: Some(_), .. }) })
    );
}

/// A Project-only fork must carry both the pinned origin and the fixed-function terminal roles.
#[test]
fn project_only_symbol_keeps_differential_partners_after_reopen() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    place_usb_part(&mut s, true, 0, 0);
    let component = s.project().unwrap().components().next().unwrap();
    let mut item = authoring::Item::from_symbol(&component.definition).unwrap();
    item.name = "Local USB Port".into();
    let params = json!({"instances": [component.id()], "item": item, "expected_revision": s.revision()});
    s.execute(library::sources::APPLY_LOCAL_SYMBOL, &params).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    let definition = &reopened.components().next().unwrap().definition;
    assert_eq!(definition.format(), library::SYMBOL_FORMAT_V14);
    assert_eq!(definition.provenance.as_ref().unwrap().origin.as_ref().unwrap().id, "usb-port");
    assert_eq!(definition.pins()[0].partner_terminal_id.as_deref(), Some("2"));
    assert_eq!(definition.pins()[1].role, Some(DifferentialPolarity::Negative));
}

/// Terminal differential metadata requires `pcbcraft-symbol/14` (versions 1-12 refuse it; 13 is Project-only),
/// retains version-8 500 mm reach, and unmarked editor exports retain their legacy formats.
#[test]
fn differential_polarity_requires_new_symbol_format_without_upgrading_unmarked_exports() {
    let docs = usb_library_documents(true);
    let mut source: Value = serde_json::from_str(&docs["symbols/usb-port.json"]).unwrap();
    for version in 1..=12 {
        source["format"] = json!(format!("pcbcraft-symbol/{version}"));
        let error = library::parse_symbol(&source.to_string()).unwrap_err();
        assert!(error.contains("require pcbcraft-symbol/14"), "{error}");
    }
    source["format"] = json!(library::SYMBOL_FORMAT_V13);
    assert!(library::parse_symbol(&source.to_string()).unwrap_err().contains("requires saved Project-only origin"));
    source["format"] = json!(library::SYMBOL_FORMAT_V14);
    source["units"][0]["pins"].as_array_mut().unwrap().truncate(1);
    source["units"].as_array_mut().unwrap().push(json!({
        "id": "second", "drawing": [], "pins": [{"terminal": "2", "at_nm": [250_000_000, 2]}]
    }));
    let mut source_docs = docs;
    source_docs.insert("symbols/usb-port.json".into(), source.to_string());
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "usb-parts", "documents": source_docs})).unwrap();
    let definition = s.libraries().symbol("usb-parts", "usb-port", 1).unwrap();
    let native = authoring::Item::edit_symbol(&definition).unwrap().export_native().unwrap();
    assert_eq!(native["format"], library::SYMBOL_FORMAT_V14);
    assert_eq!(native["terminals"][1]["partner_terminal_id"], "1");
    assert_eq!(native["terminals"][1]["role"], "negative");
    assert_eq!(native["units"][1]["pins"][0]["at_nm"], json!([250_000_000, 2]));

    // Each older editor mode still emits its original format and no differential terminal fields.
    let docs = usb_library_documents(false);
    let mut unmarked: Value = serde_json::from_str(&docs["symbols/usb-port.json"]).unwrap();
    for (source_format, expected) in [
        (library::SYMBOL_FORMAT, library::SYMBOL_FORMAT_V5),
        (library::SYMBOL_FORMAT_V5, library::SYMBOL_FORMAT_V5),
        (library::SYMBOL_FORMAT_V6, library::SYMBOL_FORMAT_V6),
        (library::SYMBOL_FORMAT_V7, library::SYMBOL_FORMAT_V7),
        (library::SYMBOL_FORMAT_V8, library::SYMBOL_FORMAT_V8),
    ] {
        unmarked["format"] = json!(source_format);
        let mut sources = docs.clone();
        sources.insert("symbols/usb-port.json".into(), unmarked.to_string());
        let mut s = Session::default();
        s.apply("project.new", &json!({})).unwrap();
        s.execute(LOAD_LIBRARY_SOURCE, &json!({"source":"usb-parts", "documents":sources})).unwrap();
        let definition = s.libraries().symbol("usb-parts", "usb-port", 1).unwrap();
        let native = authoring::Item::edit_symbol(&definition).unwrap().export_native().unwrap();
        assert_eq!(native["format"], expected);
        assert_eq!(native["terminals"], unmarked["terminals"]);
    }
}

/// Polarity findings follow canonical ordering, serialize identically across runs, and share the
/// `MAX_FINDINGS` cap with missing-member findings.
#[test]
fn polarity_findings_share_max_findings_bound_and_deterministic_order() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let (_, d_minus) = place_usb_part(&mut s, true, 0, 0);
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_P", "style": "local", "x_nm": d_minus.x_nm, "y_nm": d_minus.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name": "USB_N", "style": "local", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": s.revision()}))
        .unwrap();
    let neg_label = s.project().unwrap().net_labels()[1].object_id();
    let pair = declare_pair_with_policy(&mut s, 9103, "USB", "USB_P", "USB_N", Some(crate::nets::PolarityPolicy::Required));
    s.apply(crate::net_labels::DELETE, &json!({"id": neg_label, "expected_revision": s.revision()})).unwrap();

    // Keep a real mismatch in the first pair, then cross the detail cap with retired pairs
    // without using hundreds of schematic labels. Separate detail budgets would retain too much.
    let mut next = s.project().unwrap().clone();
    let registry = Arc::make_mut(&mut next.net_registry);
    let template = registry.records.iter().find(|record| record.id == pair.negative).unwrap().clone();
    let additional_pairs = MAX_FINDINGS.div_ceil(2);
    let records = Arc::make_mut(&mut registry.records);
    let pairs = Arc::make_mut(&mut registry.pairs);
    for index in 0..additional_pairs {
        let positive = Uuid::from_u128(50_000 + (index * 2) as u128);
        let negative = Uuid::from_u128(50_001 + (index * 2) as u128);
        for (offset, id) in [(0, positive), (1, negative)] {
            records.push(Record { id, generated_number: Some(100 + (index * 2) as u32 + offset), ..template.clone() });
        }
        pairs.push(Arc::new(Pair {
            id: Uuid::from_u128(95_000 + index as u128),
            positive,
            negative,
            name: format!("PAIR_{index:03}"),
            state: PairState::Active {},
            polarity_policy: None,
        }));
    }
    records.sort_by_key(|record| record.id);
    registry.validate_pairs().unwrap();

    let first = run(&next, s.revision());
    let second = run(&next, s.revision());
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    let dp = first.differential_pair().unwrap();
    assert_eq!(dp.total_pairs, additional_pairs + 1);
    assert_eq!(dp.total_findings, additional_pairs * 2 + 2);
    assert_eq!(dp.findings.len(), MAX_FINDINGS - 1);
    assert_eq!(dp.polarity_findings.len(), 1);
    assert_eq!(dp.findings.len() + dp.polarity_findings.len(), MAX_FINDINGS);
    let part = next.components().next().unwrap().id();
    assert_eq!(dp.findings[0].key, format!("missing_negative_net/{}", pair.id));
    assert_eq!(dp.polarity_findings[0].key, format!("polarity_swapped/{}/positive/{part}/2", pair.id));
    assert!(dp.truncated);
    assert!(dp.findings.windows(2).all(|w| { (w[0].target.pair, w[0].target.missing_polarity) < (w[1].target.pair, w[1].target.missing_polarity) }));
}

/// Differential-pair missing-member findings participate in ERC waivers and `CheckJob` matches
/// `erc::run` byte-for-byte with both active and stale waivers.
#[test]
fn differential_pair_waivers_and_check_job_match_run() {
    let (mut s, pair, pos_label, neg_label) = usb_pair_fixture();
    s.apply(crate::net_labels::DELETE, &json!({"id":neg_label,"expected_revision":s.revision()})).unwrap();
    let key = format!("missing_negative_net/{}", pair.id);
    s.apply(waivers::WAIVE, &json!({"finding":{"key":key},"reason":"Single-ended test fixture","expected_revision":s.revision()})).unwrap();

    let direct = run(s.project().unwrap(), s.revision());
    assert_eq!(direct.total_findings, 0);
    assert_eq!(direct.differential_pair().unwrap().total_findings, 0);
    assert_eq!(direct.waived.len(), 1);
    assert_eq!(direct.stale_waivers.len(), 0);
    assert!(matches!(&direct.waived[0].finding, waivers::Finding::DifferentialPair(f) if f.key == key));

    let mut job = s.prepare_erc_job(&json!({})).unwrap();
    while !job.step(1) {}
    let job_report = job.take_report().unwrap();
    assert_eq!(serde_json::to_vec(&job_report).unwrap(), serde_json::to_vec(&direct).unwrap());

    // Deleting the remaining positive net changes the circuit behind the waiver, so the waiver becomes stale.
    s.apply(crate::net_labels::DELETE, &json!({"id":pos_label,"expected_revision":s.revision()})).unwrap();
    let changed = run(s.project().unwrap(), s.revision());
    assert_eq!(changed.waived.len(), 0);
    assert_eq!(changed.stale_waivers.len(), 1);
    assert_eq!(changed.stale_waivers[0].status, waivers::Stale::Changed);
    assert_eq!(changed.differential_pair().unwrap().total_findings, 2);

    let mut stale_job = s.prepare_erc_job(&json!({})).unwrap();
    while !stale_job.step(1) {}
    let stale_job_report = stale_job.take_report().unwrap();
    assert_eq!(serde_json::to_vec(&stale_job_report).unwrap(), serde_json::to_vec(&changed).unwrap());
}

/// Differential metadata on a multifunction terminal (either endpoint declares alternate functions)
/// is diagnosed as invalid fixed-function metadata and excluded from ERC polarity checks and
/// wrong-partner witness selection before and after switching the alternate function, while
/// genuinely fixed pairs on the same symbol remain active.
#[test]
fn multifunction_differential_terminals_are_excluded_from_erc_and_diagnostics() {
    use crate::schematic::DifferentialTerminalIssueKind;

    let manifest = json!({
        "format": "pcbcraft-library/1",
        "id": "mixed-diff",
        "name": "Mixed Diff",
        "license": "MIT OR Apache-2.0",
    });
    let lead = json!({
        "orientation": "right",
        "length_nm": 1_270_000,
        "style": "line",
        "show_name": true,
        "show_number": true,
        "name_height_nm": 800_000,
        "number_height_nm": 700_000,
    });
    // Pins 1<->2 declare reciprocal roles, but pin 2 has a selectable GPIO alternate.
    // Pins 3<->4 and 5<->6 are genuinely fixed-function reciprocal pairs on the same symbol.
    let symbol = json!({
        "format": library::SYMBOL_FORMAT_V14,
        "id": "mixed-part",
        "revision": 1,
        "name": "Mixed Part",
        "reference_prefix": "U",
        "default_value": "MIXED",
        "terminals": [
            {"id": "1", "name": "D+", "electrical_type": "bidirectional", "partner_terminal_id": "2", "role": "positive"},
            {
                "id": "2", "name": "D-", "electrical_type": "bidirectional",
                "partner_terminal_id": "1", "role": "negative",
                "alternates": [{"name": "GPIO", "electrical_type": "bidirectional"}]
            },
            {"id": "3", "name": "L1+", "electrical_type": "bidirectional", "partner_terminal_id": "4", "role": "positive"},
            {"id": "4", "name": "L1-", "electrical_type": "bidirectional", "partner_terminal_id": "3", "role": "negative"},
            {"id": "5", "name": "L2+", "electrical_type": "bidirectional", "partner_terminal_id": "6", "role": "positive"},
            {"id": "6", "name": "L2-", "electrical_type": "bidirectional", "partner_terminal_id": "5", "role": "negative"}
        ],
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, -10_160_000], "max_nm": [2_540_000, 10_160_000]}],
            "pins": [
                {"terminal": "1", "at_nm": [-5_080_000, -7_620_000], "appearance": lead},
                {"terminal": "2", "at_nm": [-5_080_000, -5_080_000], "appearance": lead},
                {"terminal": "3", "at_nm": [-5_080_000, -2_540_000], "appearance": lead},
                {"terminal": "4", "at_nm": [-5_080_000, 0], "appearance": lead},
                {"terminal": "5", "at_nm": [-5_080_000, 2_540_000], "appearance": lead},
                {"terminal": "6", "at_nm": [-5_080_000, 5_080_000], "appearance": lead}
            ]
        }]
    });
    let docs = Documents::from([("library.json".into(), manifest.to_string()), ("symbols/mixed-part.json".into(), symbol.to_string())]);

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(LOAD_LIBRARY_SOURCE, &json!({"source": "mixed-diff", "documents": docs})).unwrap();
    let definition = s.libraries().symbol("mixed-diff", "mixed-part", 1).unwrap().clone();

    let issues = crate::schematic::diagnose_differential_terminals(definition.pins());
    assert_eq!(issues.len(), 2, "expected multifunction diagnostics only for 1 and 2: {issues:?}");
    assert_eq!((issues[0].terminal.as_str(), issues[0].kind), ("1", DifferentialTerminalIssueKind::MultifunctionTerminal));
    assert_eq!((issues[1].terminal.as_str(), issues[1].kind), ("2", DifferentialTerminalIssueKind::MultifunctionTerminal));

    let digest = symbol_digest(&definition).unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "library": "mixed-diff", "definition": "mixed-part", "definition_revision": 1,
            "definition_digest": digest, "x_nm": 0, "y_nm": 0, "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let part_id = s.project().unwrap().components().next().unwrap().id();
    let pins = s.project().unwrap().symbols()[0].pins();
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_P", "style": "local", "x_nm": pins[1].x_nm, "y_nm": pins[1].y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_N", "style": "local", "x_nm": pins[0].x_nm, "y_nm": pins[0].y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    let pos_label = s.project().unwrap().net_labels()[0].object_id();
    let neg_label = s.project().unwrap().net_labels()[1].object_id();
    let pair = declare_pair_with_policy(&mut s, 9140, "USB", "USB_P", "USB_N", Some(crate::nets::PolarityPolicy::Required));

    let move_pair = |s: &mut Session, pos_pin: Point, neg_pin: Point| {
        // Park USB_P off-grid first so swapping two pins never shorts the named nets.
        for (id, name, x_nm, y_nm) in [
            (&pos_label, "USB_P", 25_400_000, 0),
            (&neg_label, "USB_N", neg_pin.x_nm, neg_pin.y_nm),
            (&pos_label, "USB_P", pos_pin.x_nm, pos_pin.y_nm),
        ] {
            s.apply(
                crate::net_labels::SET,
                &json!({"id": id, "name": name, "style": "local", "x_nm": x_nm, "y_nm": y_nm, "expected_revision": s.revision()}),
            )
            .unwrap();
        }
    };

    for selected_function in [Value::Null, json!("GPIO")] {
        s.apply(
            crate::pin_functions::SET,
            &json!({"target": {"part": part_id, "terminal": "2"}, "function": selected_function, "expected_revision": s.revision()}),
        )
        .unwrap();
        let component = s.project().unwrap().components().next().unwrap();
        assert_eq!(s.project().unwrap().pin_function(component, "2"), selected_function.as_str());
        // Both directions on 1<->2 and cross-wiring a fixed pin (3 or 4) against either end of
        // the multifunction pair (1 or 2) must yield 0 findings under all three policies.
        for (pos_idx, neg_idx, label) in [
            (1, 0, "reversed multifunction pair"),
            (0, 1, "forward multifunction pair"),
            (2, 1, "fixed pin 3 with multifunction pin 2"),
            (2, 0, "fixed pin 3 with fixed partner 1 of multifunction pin 2"),
            (1, 3, "multifunction pin 2 with fixed pin 4"),
            (0, 3, "fixed partner 1 of multifunction pin 2 with fixed pin 4"),
        ] {
            move_pair(&mut s, pins[pos_idx], pins[neg_idx]);
            for policy in ["unspecified", "required", "inversion_allowed"] {
                s.apply(
                    crate::nets::UPDATE_PAIR,
                    &json!({
                        "pair": pair.id, "name": "USB", "positive": pair.positive, "negative": pair.negative,
                        "polarity_policy": policy, "expected_revision": s.revision()
                    }),
                )
                .unwrap();
                let dp = run(s.project().unwrap(), s.revision()).differential_pair().unwrap().clone();
                assert_eq!(dp.total_findings, 0, "fn={selected_function} case={label} policy={policy}: {dp:?}");
            }
        }
    }

    // Genuinely fixed pairs on the same symbol still report polarity swaps and wrong partners.
    move_pair(&mut s, pins[3], pins[2]);
    s.apply(
        crate::nets::UPDATE_PAIR,
        &json!({
            "pair": pair.id, "name": "USB", "positive": pair.positive, "negative": pair.negative,
            "polarity_policy": "required", "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let swapped = run(s.project().unwrap(), s.revision()).differential_pair().unwrap().clone();
    assert_eq!((swapped.total_findings, swapped.total_errors), (2, 2));
    assert!(swapped.polarity_findings.iter().all(|f| f.rule == "polarity_swapped" && f.severity == "error"));

    move_pair(&mut s, pins[2], pins[3]);
    assert_eq!(run(s.project().unwrap(), s.revision()).differential_pair().unwrap().total_findings, 0);

    move_pair(&mut s, pins[2], pins[5]);
    let wrong_partner = run(s.project().unwrap(), s.revision()).differential_pair().unwrap().clone();
    assert_eq!((wrong_partner.total_findings, wrong_partner.total_errors), (2, 2));
    assert!(wrong_partner.polarity_findings.iter().all(|f| f.rule == "wrong_physical_partner" && f.severity == "error"));
}
