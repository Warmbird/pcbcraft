use super::*;
use crate::{ASSIGN_FOOTPRINT, DRAW_WIRE, PLACE_SYMBOL, PLACE_UNIT, SET_SYMBOL_FIELDS, net_labels, no_connect::CHECK, persistence::encode_documents};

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
            "reference_designators",
            "multi_unit_consistency",
            "unit_placement",
            "parameters",
        ]
    );
    assert_eq!(rules()[0].title, "No-connect and unconnected pins");
    assert_eq!(rules()[1].title, "Bus names and entries");
    assert_eq!(rules()[2].title, "Unmatched hierarchical labels");
    assert_eq!(rules()[5].title, "Pin-type and interface conflicts");
    assert_eq!(rules()[6].title, "Voltage ratings");
    assert_eq!(rules()[7].title, "Capacitor polarity");
    assert_eq!(rules()[8].title, "Nets with several names");
    assert_eq!(rules()[9].title, "Missing pull resistors");
    assert_eq!(rules()[10].title, "Duplicate and unannotated references");
    assert_eq!(rules()[11].title, "Multi-unit consistency");
    assert_eq!(rules()[12].title, "Unit placement");
    assert_eq!(rules()[13].title, "Parameter types and references");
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
    assert_eq!(report.rules[6].title, rules()[6].title);
    assert_eq!(report.rules[6].total_findings, 0);
    assert!(!report.rules[6].truncated);
    assert_eq!(report.rules[7].title, rules()[7].title);
    assert_eq!(report.rules[7].total_findings, 0);
    assert!(!report.rules[7].truncated);
    assert_eq!(report.rules[8].title, rules()[8].title);
    assert_eq!(report.rules[8].total_findings, 0);
    assert!(!report.rules[8].truncated);
    assert_eq!(report.rules[9].title, rules()[9].title);
    assert_eq!(report.rules[9].total_findings, 0);
    assert!(!report.rules[9].truncated);
    assert_eq!(report.rules[10].title, rules()[10].title);
    assert_eq!(report.rules[10].total_findings, 0);
    assert!(!report.rules[10].truncated);
    assert_eq!(report.rules[11].title, rules()[11].title);
    assert_eq!(report.rules[11].total_findings, 0);
    assert!(!report.rules[11].truncated);
    assert_eq!(report.rules[12].title, rules()[12].title);
    assert_eq!(report.rules[12].total_findings, 0);
    assert!(!report.rules[12].truncated);
    assert_eq!(report.rules[13].title, rules()[13].title);
    assert_eq!(report.rules[13].total_findings, 0);
    assert!(!report.rules[13].truncated);
    assert_eq!((report.total_findings, report.total_errors()), (2, 0), "an open pin and a dangling end are warnings");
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
    assert_eq!((check.total_findings, report.rules[0].total_findings, report.total_findings), (2, 2, 2));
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
        json!({"revision":s.revision(),"status":"stale","report_revision":after_undo,"rerun":RUN}),
        "Redo keeps the last run but no longer exposes its findings"
    );

    s.open_snapshot(before);
    assert!(s.erc_report().is_none());
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "not_run");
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
    assert_eq!(s.execute(REPORT, &json!({}))?, json!({"revision":s.revision(),"status":"stale","report_revision":second_rev,"rerun":RUN}));
    Ok(())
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

/// Even if a report from a different project UUID remained cached, `Session::erc_report` refuses
/// to surface it as stale for the current project.
#[test]
fn erc_report_ignores_cached_report_from_another_project() -> Result<(), CommandError> {
    let mut first = Session::default();
    first.execute("project.new", &json!({"name": "First"}))?;
    first.execute(RUN, &json!({}))?;
    let foreign_report = first.erc_report().unwrap().0;

    let mut second = Session::default();
    second.execute("project.new", &json!({"name": "Second"}))?;
    second.erc = Some(foreign_report);

    assert!(second.erc_report().is_none());
    assert_eq!(second.execute(REPORT, &json!({}))?, json!({"revision":second.revision(),"status":"not_run","rerun":RUN}));
    Ok(())
}

/// Keyed component lookup resolves canonical component IDs directly and rejects malformed spellings.
#[test]
fn component_by_id_resolves_canonical_ids_and_rejects_malformed_spellings() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for x in 0..3 {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x * 10_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let project = s.project().unwrap();
    let parts: Vec<_> = project.components().collect();
    assert_eq!(parts.len(), 3);
    for part in &parts {
        let found = project.component_by_id(&part.id()).expect("canonical component ID resolves");
        assert_eq!(found.id(), part.id());
        assert_eq!(found.reference(), part.reference());
    }
    for invalid in ["", "component-0", "component-01", "component-99999", "symbol-1", "component-abc"] {
        assert!(project.component_by_id(invalid).is_none(), "{invalid:?} must not resolve");
    }
}

#[test]
fn channel_references_use_effective_ids_and_occurrences_in_both_run_paths() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let project = s.snapshot().unwrap();
    let revision = s.revision();
    let sheet = project.sheet_target();
    let symbol = &project.symbols()[0];
    let mut records = project.repeat_sheet(sheet, 3).unwrap();
    s.set_erc_instances(Some(records.clone())).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.erc_report().unwrap().0.reference_designators().unwrap().total_findings, 0);
    let previous = finish(s.prepare_erc(&json!({})).unwrap().compute());
    records.component_instances[1].reference = "R1".into();
    records.component_instances[2].reference = "R?".into();
    assert!(project.instance_netlist(&records).is_err(), "ERC must not weaken netlist checks");
    let ids: Vec<_> = records.component_instances.iter().map(|part| format!("component-{}", part.id)).collect();
    let occurrences: Vec<_> = records
        .component_instances
        .iter()
        .map(|part| records.sheet_occurrences.iter().find(|row| row.circuit_use == part.circuit_use).unwrap().id)
        .collect();
    s.set_erc_instances(Some(records.clone())).unwrap();
    assert!(!previous.publish(&mut s));
    assert!(s.erc_report().is_none());
    let ran = s.execute(RUN, &json!({})).unwrap();
    let (report, _) = s.erc_report().unwrap();
    let refs = report.reference_designators().unwrap();
    assert_eq!(refs.total_findings, 2);
    assert_eq!(refs.findings[0].parts, ids[..2]);
    assert_eq!(refs.findings[0].reference, "R1");
    assert_eq!(refs.findings[1].parts, ids[2..]);
    assert_eq!(refs.findings[1].reference, "R?");
    let appearances: Vec<_> = refs.findings.iter().flat_map(|finding| &finding.appearances).collect();
    assert_eq!(appearances.len(), 3);
    for (i, appearance) in appearances.iter().enumerate() {
        assert_eq!(appearance.occurrence, Some(occurrences[i]));
        assert_eq!(appearance.part, ids[i]);
        assert_eq!(appearance.sheet, sheet);
        assert_eq!(appearance.symbol, symbol.id());
        assert_eq!(appearance.at, symbol.position);
    }
    records.component_instances.reverse();
    records.sheet_occurrences.reverse();
    s.set_erc_instances(Some(records.clone())).unwrap();
    let prepared = finish(s.prepare_erc(&json!({})).unwrap().compute());
    assert_eq!(prepared.reply(), ran);
    assert!(prepared.publish(&mut s));
    records.component_instances[0].id = records.component_instances[1].id;
    assert!(s.set_erc_instances(Some(records)).is_err());
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), ran);
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&project, &s.snapshot().unwrap()));
    s.set_erc_instances(None).unwrap();
    assert_eq!(s.execute(RUN, &json!({})).unwrap()["erc_report"], json!(run(&project, revision)));
}

/// Two R1 parts on one board produce one duplicate-reference error naming both parts and every
/// placed appearance; an R? part produces one unannotated-reference error; renaming fixes both.
#[test]
fn duplicate_and_unannotated_references_are_reported_and_renaming_fixes_both() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 25_400_000, 50_800_000] {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let sheet = s.project().unwrap().sheet_target();
    let symbols: Vec<_> = s.project().unwrap().symbols().to_vec();
    let (first_sym, second_sym, third_sym) = (&symbols[0], &symbols[1], &symbols[2]);
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":third_sym.id(),"reference":"R?","value":"R","expected_revision":s.revision()})).unwrap();
    // Native edits refuse creating duplicates directly; open a snapshot with two R1 parts
    // built from the command-created project to exercise the duplicate rule through the session.
    let mut duplicated = s.project().unwrap().clone();
    Arc::make_mut(&mut duplicated.components).get_mut(&second_sym.component).unwrap().reference = "R1".to_owned();
    s.open_snapshot(Arc::new(duplicated));

    let before = s.snapshot().unwrap();
    let inspected = s.inspect();
    let revision = s.revision();
    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(ran["status"], "current");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.inspect(), inspected, "running ERC is read-only");
    assert_eq!(serde_json::to_vec(&ran).unwrap(), serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap());
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), ran);

    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, Status::Current);
    let refs = report.reference_designators().unwrap();
    assert_eq!(refs.total_findings, 2);
    assert!(!refs.truncated);
    assert_eq!(refs.findings.len(), 2);

    let dup = &refs.findings[0];
    assert_eq!(dup.rule, references::DUPLICATE_REFERENCE);
    assert_eq!(dup.severity, "error");
    assert_eq!(dup.reference, "R1");
    assert_eq!(dup.parts, [first_sym.component_id(), second_sym.component_id()]);
    assert_eq!(dup.key, format!("duplicate_reference/R1/{},{}", first_sym.component_id(), second_sym.component_id()));
    assert_eq!(
        dup.appearances,
        [
            references::Appearance {
                part: first_sym.component_id(),
                occurrence: None,
                sheet,
                symbol: first_sym.id(),
                unit: first_sym.unit_id().to_owned(),
                at: first_sym.position,
            },
            references::Appearance {
                part: second_sym.component_id(),
                occurrence: None,
                sheet,
                symbol: second_sym.id(),
                unit: second_sym.unit_id().to_owned(),
                at: second_sym.position,
            },
        ]
    );

    let unannotated = &refs.findings[1];
    assert_eq!(unannotated.rule, references::UNANNOTATED_REFERENCE);
    assert_eq!(unannotated.severity, "error");
    assert_eq!(unannotated.reference, "R?");
    assert_eq!(unannotated.parts, [third_sym.component_id()]);
    assert_eq!(unannotated.key, format!("unannotated_reference/{}", third_sym.component_id()));
    assert_eq!(
        unannotated.appearances,
        [references::Appearance {
            part: third_sym.component_id(),
            occurrence: None,
            sheet,
            symbol: third_sym.id(),
            unit: third_sym.unit_id().to_owned(),
            at: third_sym.position,
        }]
    );

    // Renaming the second R1 to R2 clears the duplicate error; the report goes stale until rerun.
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":second_sym.id(),"reference":"R2","value":"R","expected_revision":s.revision()})).unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "stale");
    s.execute(RUN, &json!({})).unwrap();
    let after_dup_fix = s.erc_report().unwrap().0;
    let refs = after_dup_fix.reference_designators().unwrap();
    assert_eq!(refs.total_findings, 1);
    assert_eq!(refs.findings[0].rule, references::UNANNOTATED_REFERENCE);

    // Renaming R? to R3 clears the unannotated error as well.
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":third_sym.id(),"reference":"R3","value":"R","expected_revision":s.revision()})).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let clean = s.erc_report().unwrap().0;
    assert_eq!(clean.reference_designators().unwrap().total_findings, 0);
    assert!(clean.reference_designators().unwrap().findings.is_empty());

    // Undo restores R? and invalidates the clean report until rerun.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "stale");
    s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.erc_report().unwrap().0.reference_designators().unwrap().total_findings, 1);
}

/// Empty, whitespace-only and `?`-terminated references are unannotated; two unannotated parts
/// report individual unannotated errors rather than a spurious duplicate-reference error.
#[test]
fn unannotated_reference_boundaries_and_empty_reference() {
    for bad in ["", "   ", "?", "R?", "U1?"] {
        assert!(references::is_unannotated(bad), "{bad:?} should be unannotated");
    }
    for good in ["R1", "R?1", "U10"] {
        assert!(!references::is_unannotated(good), "{good:?} should be annotated");
    }
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for x in [0, 25_400_000, 50_800_000] {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let mut project = s.project().unwrap().clone();
    let ordinals: Vec<_> = project.components.keys().copied().collect();
    Arc::make_mut(&mut project.components).get_mut(&ordinals[0]).unwrap().reference = "R?".to_owned();
    Arc::make_mut(&mut project.components).get_mut(&ordinals[1]).unwrap().reference = "R?".to_owned();
    Arc::make_mut(&mut project.components).get_mut(&ordinals[2]).unwrap().reference = String::new();
    let report = run(&project, s.revision());
    let refs = report.reference_designators().unwrap();
    assert_eq!(refs.total_findings, 3);
    assert!(refs.findings.iter().all(|f| f.rule == references::UNANNOTATED_REFERENCE && f.severity == "error"));
    assert_eq!(refs.findings[2].reference, "");
}

/// Duplicate matching is case-sensitive per board scope, and three claimants produce one error
/// naming all three parts in ascending component order.
#[test]
fn duplicate_references_are_case_sensitive_and_group_all_claimants() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 25_400_000, 50_800_000, 76_200_000] {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let mut project = s.project().unwrap().clone();
    let ordinals: Vec<_> = project.components.keys().copied().collect();
    let parts = Arc::make_mut(&mut project.components);
    parts.get_mut(&ordinals[0]).unwrap().reference = "R1".to_owned();
    parts.get_mut(&ordinals[1]).unwrap().reference = "r1".to_owned();
    parts.get_mut(&ordinals[2]).unwrap().reference = "R1".to_owned();
    parts.get_mut(&ordinals[3]).unwrap().reference = "R1".to_owned();
    let report = run(&project, s.revision());
    let refs = report.reference_designators().unwrap();
    assert_eq!(refs.total_findings, 1);
    let dup = &refs.findings[0];
    assert_eq!(dup.rule, references::DUPLICATE_REFERENCE);
    assert_eq!(dup.reference, "R1");
    assert_eq!(dup.parts, [format!("component-{}", ordinals[0]), format!("component-{}", ordinals[2]), format!("component-{}", ordinals[3])]);
    assert_eq!(dup.appearances.len(), 3);
}

/// Multiple units of one part across sheets are not duplicates; when that part is unannotated or
/// duplicated by another part, the finding lists every placed appearance across all sheets.
#[test]
fn multi_unit_part_across_sheets_reports_every_placed_appearance() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-ref-fixture","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    let sheet_1 = s.project().unwrap().sheet_target();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":s.revision()})).unwrap();
    let sheet_2 = s.project().unwrap().sheets().nth(1).unwrap().target;

    s.apply(
        PLACE_SYMBOL,
        &json!({"sheet":sheet_1.id(),"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let part_1 = s.project().unwrap().components().next().unwrap().id();
    s.apply(PLACE_UNIT, &json!({"sheet":sheet_2.id(),"component":part_1,"unit":"b","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    assert_eq!(run(s.project().unwrap(), s.revision()).reference_designators().unwrap().total_findings, 0);

    let sym_1a = s.project().unwrap().for_sheet(sheet_1).unwrap().symbols()[0].id();
    s.apply(
        SET_SYMBOL_FIELDS,
        &json!({"sheet":sheet_1.id(),"symbol":sym_1a,"reference":"U?","value":"dual-amplifier","expected_revision":s.revision()}),
    )
    .unwrap();
    let unannotated = run(s.project().unwrap(), s.revision());
    let refs = unannotated.reference_designators().unwrap();
    assert_eq!(refs.total_findings, 1);
    assert_eq!(refs.findings[0].rule, references::UNANNOTATED_REFERENCE);
    assert_eq!(refs.findings[0].parts, std::slice::from_ref(&part_1));
    assert_eq!(refs.findings[0].appearances.len(), 2);
    assert_eq!(refs.findings[0].appearances[0].sheet, sheet_1);
    assert_eq!(refs.findings[0].appearances[0].unit, "a");
    assert_eq!(refs.findings[0].appearances[1].sheet, sheet_2);
    assert_eq!(refs.findings[0].appearances[1].unit, "b");

    // Place a second dual-amplifier across both sheets and give both parts U1.
    s.apply(
        SET_SYMBOL_FIELDS,
        &json!({"sheet":sheet_1.id(),"symbol":sym_1a,"reference":"U1","value":"dual-amplifier","expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({"sheet":sheet_1.id(),"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let part_2_ordinal = s.project().unwrap().components().nth(1).unwrap().ordinal;
    let part_2 = format!("component-{part_2_ordinal}");
    s.apply(PLACE_UNIT, &json!({"sheet":sheet_2.id(),"component":part_2,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()}))
        .unwrap();
    let mut duplicated = s.project().unwrap().clone();
    Arc::make_mut(&mut duplicated.components).get_mut(&part_2_ordinal).unwrap().reference = "U1".to_owned();
    let dup_report = run(&duplicated, s.revision());
    let dup = &dup_report.reference_designators().unwrap().findings[0];
    assert_eq!(dup.rule, references::DUPLICATE_REFERENCE);
    assert_eq!(dup.parts, [part_1, part_2]);
    assert_eq!(dup.appearances.len(), 4);
}

/// Detailed reference findings cap at MAX_FINDINGS while totals remain exact and truncated is set.
#[test]
fn reference_designator_report_truncates_at_max_findings_with_exact_total() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let mut project = s.project().unwrap().clone();
    let template = project.components().next().unwrap().clone();
    let parts = Arc::make_mut(&mut project.components);
    parts.clear();
    let count = references::MAX_FINDINGS + 5;
    for i in 1..=(count as u64) {
        let mut part = template.clone();
        part.ordinal = i;
        part.reference_number = i as usize;
        part.reference = "R?".to_owned();
        parts.insert(i, part);
    }
    let report = run(&project, s.revision());
    let rule_run = &report.rules[10];
    assert_eq!(rule_run.rule, REFERENCE_DESIGNATORS.id);
    assert_eq!(rule_run.total_findings, count);
    assert!(rule_run.truncated);
    let refs = report.reference_designators().unwrap();
    assert_eq!(refs.total_findings, count);
    assert_eq!(refs.findings.len(), references::MAX_FINDINGS);
    assert!(refs.truncated);
}

/// A 24-claimant duplicate group would exceed the 256-byte waiver key limit if every part ID
/// were concatenated; its bounded fingerprint key passes waiver validation, keeps all 24 part
/// IDs on the finding, and round-trips through `schematic.waive_erc_finding`.
#[test]
fn large_duplicate_reference_group_waives_with_bounded_key() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for i in 0..24i64 {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":i * 25_400_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let mut project = s.project().unwrap().clone();
    let expected_ids: Vec<String> = Arc::make_mut(&mut project.components)
        .values_mut()
        .map(|part| {
            part.reference = "R1".to_owned();
            part.id()
        })
        .collect();
    s.open_snapshot(Arc::new(project));

    let before = run(s.project().unwrap(), s.revision());
    let refs = before.reference_designators().unwrap();
    assert_eq!(refs.total_findings, 1);
    let dup = &refs.findings[0];
    assert_eq!(dup.rule, references::DUPLICATE_REFERENCE);
    assert_eq!(dup.reference, "R1");
    assert_eq!(dup.parts, expected_ids);
    assert!(dup.key.starts_with("duplicate_reference/#"));
    assert!(dup.key.len() <= waivers::MAX_KEY_LEN);
    assert!(waivers::valid_finding(&json!({"key":dup.key})));
    assert_eq!(dup.key, run(s.project().unwrap(), s.revision()).reference_designators().unwrap().findings[0].key);

    s.apply(waivers::WAIVE, &json!({"finding":{"key":dup.key},"reason":"Intentional parallel group","expected_revision":s.revision()})).unwrap();

    let after = run(s.project().unwrap(), s.revision());
    let after_refs = after.reference_designators().unwrap();
    assert_eq!(after_refs.total_findings, 0);
    assert!(after_refs.findings.is_empty());
    assert!(after.stale_waivers.is_empty());
    assert_eq!(after.waived.len(), 1);
    let waived = &after.waived[0];
    assert_eq!(waived.id.key, dup.key);
    assert_eq!(waived.reason, "Intentional parallel group");
    let waivers::Finding::ReferenceDesignators(ref waived_finding) = waived.finding else { panic!("expected reference designators finding") };
    assert_eq!(waived_finding.key, dup.key);
    assert_eq!(waived_finding.reference, "R1");
    assert_eq!(waived_finding.parts, expected_ids);
    assert_eq!(waived_finding.appearances.len(), 24);
}

/// Reopen a snapshot with its lazy `named_graph` cache cleared, matching a freshly opened file.
fn cold_session(session: &Session) -> Session {
    let mut project = (*session.snapshot().unwrap()).clone();
    project.named_graph = Arc::default();
    let mut cold = Session::default();
    cold.open_snapshot(Arc::new(project));
    cold
}

/// Build a tiled multi-sheet schematic with wires and net labels using ordinary clipboard paste
/// doubling so cold named-graph tests exercise realistic density without slow per-item setup.
/// With `distinct_nets`, every label gets its own name, so each labeled wire is its own net.
fn scaled_labeled_project(sheets: usize, tiles_per_sheet: usize, with_wires_and_labels: bool, distinct_nets: bool) -> Session {
    use crate::{
        clipboard,
        net_labels::{Label, Style},
        schematic::{GRID_NM, Point},
    };
    let mut tile_session = Session::default();
    tile_session.apply("project.new", &json!({})).unwrap();
    tile_session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":tile_session.revision()})).unwrap();
    if with_wires_and_labels {
        let pin = tile_session.project().unwrap().symbols()[0].terminals()[0];
        let at = tile_session.project().unwrap().symbols()[0].pins()[0];
        let far = Point { x_nm: at.x_nm + 4 * GRID_NM, y_nm: at.y_nm };
        tile_session.apply(crate::DRAW_WIRE, &json!({"from":pin.inspect(),"to":far,"bends":[],"expected_revision":tile_session.revision()})).unwrap();
    }
    let copy_all = |session: &mut Session| {
        let project = session.project().unwrap();
        let symbols: Vec<_> = project.symbols().iter().map(|s| s.id()).collect();
        let wires: Vec<_> = project.wires().iter().map(|w| w.id()).collect();
        session
            .execute(clipboard::COPY, &json!({"items":{"symbols":symbols,"wires":wires},"expected_revision":session.revision()}))
            .unwrap()["clipboard"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // 16 x 16 = 256 symbols per tile.
    for axis in 0..2 {
        for size in [1, 2, 4, 8] {
            let text = copy_all(&mut tile_session);
            let step = size * 12 * GRID_NM;
            let (x, y) = if axis == 0 { (step, 0) } else { (0, step) };
            tile_session.apply(clipboard::PASTE, &json!({"text":text,"x_nm":x,"y_nm":y,"expected_revision":tile_session.revision()})).unwrap();
        }
    }
    let tile = copy_all(&mut tile_session);
    let extent = 16 * 12 * GRID_NM;

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    for index in 1..sheets {
        session.apply(crate::sheets::CREATE_SHEET, &json!({"name":format!("Sheet {}", index + 1),"expected_revision":session.revision()})).unwrap();
    }
    let targets: Vec<_> = session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    for &sheet in &targets {
        for tile_idx in 0..tiles_per_sheet {
            let x = (tile_idx as i64 % 2) * extent;
            let y = (tile_idx as i64 / 2) * extent;
            session
                .apply(clipboard::PASTE, &json!({"sheet":sheet.id(),"text":tile,"x_nm":x,"y_nm":y,"expected_revision":session.revision()}))
                .unwrap();
        }
    }
    let mut project = (*session.snapshot().unwrap()).clone();
    if with_wires_and_labels {
        let mut high = project.highest_id();
        let mut labels_per_sheet = Vec::with_capacity(targets.len());
        for (sheet_idx, sheet) in targets.iter().enumerate() {
            let positions: Vec<_> = project
                .for_sheet(*sheet)
                .unwrap()
                .symbols()
                .iter()
                .map(|sym| {
                    let at = sym.pins()[0];
                    Point { x_nm: at.x_nm + 2 * GRID_NM, y_nm: at.y_nm }
                })
                .collect();
            let labels: Vec<_> = positions
                .into_iter()
                .enumerate()
                .map(|(k, at)| {
                    high += 1;
                    let name = if distinct_nets { format!("S{sheet_idx}N{k}") } else { "NETSIG".to_owned() };
                    Label { id: high, name, style: Style::Local, shape: None, at, rotation: 0, text: None }
                })
                .collect();
            labels_per_sheet.push(labels);
        }
        for (sheet, labels) in Arc::make_mut(&mut project.sheets).iter_mut().zip(labels_per_sheet) {
            sheet.net_labels = Arc::new(labels);
            sheet.connectivity = Arc::default();
        }
        project.numeric_id_high_water = Some(high);
        project.validate_net_labels().unwrap();
    }
    project.named_graph = Arc::default();
    let mut cold = Session::default();
    cold.open_snapshot(Arc::new(project));
    cold
}

fn add_port(s: &mut Session, name: &str, at: crate::schematic::Point) {
    let sheet = s.project().unwrap().sheet_target();
    s.apply(
        crate::hierarchy::ADD_LABEL,
        &json!({"sheet":sheet.id(),"name":name,"direction":"input","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()}),
    )
    .unwrap();
}

/// A component pin bridges coincident ports, but bare ports do not bridge one another.
#[test]
fn cold_hierarchical_labels_contact_pins_without_wires() {
    use crate::schematic::{Point, WireEndpoint};

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols()[0].clone();
    let pins = symbol.pins();
    let bare = Point { x_nm: 25_400_000, y_nm: 0 };
    for (name, at) in [("A", pins[0]), ("B", pins[1]), ("C", pins[1]), ("D", bare), ("E", bare)] {
        add_port(&mut s, name, at);
    }
    let cold = cold_session(&s);
    let project = cold.snapshot().unwrap();
    assert!(project.wires().is_empty());
    let prepared = finish(cold.prepare_erc(&json!({})).unwrap().compute());
    assert_eq!(prepared.report.no_connect().unwrap().total_findings, 0);
    let sync = run(&project, cold.revision());
    assert_eq!(serde_json::to_vec(&prepared.report).unwrap(), serde_json::to_vec(&sync).unwrap());

    let batched = finish(project.build_topology_batched(None, &mut Batch::default()));
    let direct = project.build_net_topology(None);
    for graph in [&batched, &direct] {
        let port_net = |name: &str| {
            let label = project.hierarchical_labels().iter().find(|label| label.name == name).unwrap();
            graph.net_index_for_endpoint(WireEndpoint::Label(label.id)).unwrap()
        };
        assert_eq!(graph.net_index_for(symbol.terminals()[0]), Some(port_net("A")));
        assert_eq!(graph.net_index_for(symbol.terminals()[1]), Some(port_net("B")));
        assert_eq!(port_net("B"), port_net("C"));
        assert_ne!(port_net("D"), port_net("E"));
        assert_eq!(graph.nets.len(), 4);
    }
}

/// A full sheet of coincident markers needs one contact star, not a clique.
#[test]
fn cold_coincident_labels_match_sync_topology_in_linear_batches() {
    use crate::schematic::WireEndpoint;
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    for i in 0..256 {
        session
            .apply(crate::net_labels::ADD, &json!({"name":format!("N{i}"),"style":"local","x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
            .unwrap();
    }
    let cold = cold_session(&session);
    let project = cold.snapshot().unwrap();
    let mut batch = Batch::default();
    let mut future = std::pin::pin!(project.build_topology_batched(None, &mut batch));
    let mut cx = Context::from_waker(Waker::noop());
    let mut polls = 0;
    let graph = loop {
        polls += 1;
        // Allow 32 batched items per label plus the sheet pause and final poll.
        assert!(polls <= 2 + 32 * 256 / 64, "coincident contacts must not expand pairwise");
        if let Poll::Ready(graph) = future.as_mut().poll(&mut cx) {
            break graph;
        }
    };
    assert!(polls > 2);
    assert!(project.named_graph.get().is_none());
    let sync = project.build_net_topology(None);
    assert_eq!(graph.nets.len(), 1);
    for label in project.net_labels() {
        let end = WireEndpoint::NetLabel(label.id);
        assert_eq!(graph.net_index_for_endpoint(end), Some(0));
        assert_eq!(graph.net_index_for_endpoint(end), sync.net_index_for_endpoint(end));
    }
}

/// Cold named-graph preparation builds in resumable batches, cancels without touching the
/// project's cached graph, and matches synchronous `build_named_graph` on collinear, corner,
/// endpoint, interior and multi-sheet labels.
#[test]
fn cold_named_graph_builds_in_cancellable_batches_and_matches_sync_graph() {
    use crate::schematic::{GRID_NM, Point};
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };

    // 1. Geometry edge cases: wire start, corner, interior horizontal, interior vertical, collinear.
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":s.revision()})).unwrap();
    let main = s.project().unwrap().sheets().next().unwrap().target;
    let second = s.project().unwrap().sheets().nth(1).unwrap().target;
    for (sheet, x) in [(main, 0), (main, 20 * GRID_NM), (second, 0)] {
        s.apply(PLACE_SYMBOL, &json!({"sheet":sheet.id(),"definition":"resistor","x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let p_main = s.project().unwrap().for_sheet(main).unwrap();
    let sym_a = &p_main.symbols()[0];
    let pin_a0 = sym_a.terminals()[0];
    let at_a0 = sym_a.pins()[0];
    let bend = Point { x_nm: at_a0.x_nm + 4 * GRID_NM, y_nm: at_a0.y_nm };
    let end = Point { x_nm: bend.x_nm, y_nm: bend.y_nm + 4 * GRID_NM };
    s.apply(crate::DRAW_WIRE, &json!({"sheet":main.id(),"from":pin_a0.inspect(),"to":end,"bends":[bend],"expected_revision":s.revision()})).unwrap();
    // Place labels on: wire start (at_a0), horizontal interior, corner (bend), vertical interior.
    let horiz_mid = Point { x_nm: at_a0.x_nm + 2 * GRID_NM, y_nm: at_a0.y_nm };
    let vert_mid = Point { x_nm: bend.x_nm, y_nm: bend.y_nm + 2 * GRID_NM };
    for (name, pt, style) in
        [("START_NET", at_a0, "local"), ("MID_H", horiz_mid, "local"), ("CORNER_NET", bend, "local"), ("MID_V", vert_mid, "global")]
    {
        s.apply(
            crate::net_labels::ADD,
            &json!({"sheet":main.id(),"name":name,"style":style,"x_nm":pt.x_nm,"y_nm":pt.y_nm,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    // Second symbol on Sheet 2 connects via matching global label on a wire midpoint.
    let p_second = s.project().unwrap().for_sheet(second).unwrap();
    let pin_b0 = p_second.symbols()[0].terminals()[0];
    let at_b0 = p_second.symbols()[0].pins()[0];
    let end_b = Point { x_nm: at_b0.x_nm + 4 * GRID_NM, y_nm: at_b0.y_nm };
    s.apply(crate::DRAW_WIRE, &json!({"sheet":second.id(),"from":pin_b0.inspect(),"to":end_b,"bends":[],"expected_revision":s.revision()})).unwrap();
    let mid_b = Point { x_nm: at_b0.x_nm + 2 * GRID_NM, y_nm: at_b0.y_nm };
    s.apply(
        crate::net_labels::ADD,
        &json!({"sheet":second.id(),"name":"MID_V","style":"global","x_nm":mid_b.x_nm,"y_nm":mid_b.y_nm,"expected_revision":s.revision()}),
    )
    .unwrap();

    let s = cold_session(&s);
    let edge_snapshot = s.snapshot().unwrap();
    assert!(edge_snapshot.named_graph.get().is_none(), "edge snapshot must start cold");
    let batched_edge = finish(s.prepare_erc(&json!({})).unwrap().compute());
    assert!(edge_snapshot.named_graph.get().is_none(), "batched ERC must keep cold cache uninitialized");
    let sync_edge = run(&edge_snapshot, s.revision());
    assert_eq!(serde_json::to_value(&batched_edge.report).unwrap(), serde_json::to_value(&sync_edge).unwrap());

    // A bus entry on a later sheet forces bus analysis to consult connectivity too. It must
    // reuse the run's topology, not initialize the editor's cache through a sheet view.
    let mut large = scaled_labeled_project(4, 1, true, false);
    let sheet = large.project().unwrap().sheets().last().unwrap().target;
    large
        .apply(
            crate::buses::PLACE_ENTRY,
            &json!({"sheet":sheet.id(),"x_nm":0,"y_nm":0,"direction":"down_right","expected_revision":large.revision()}),
        )
        .unwrap();
    let large = cold_session(&large);
    let snapshot = large.snapshot().unwrap();
    assert_eq!(snapshot.components().count(), 1024);
    assert!(snapshot.named_graph.get().is_none(), "scaled snapshot must start cold");

    // Mid-graph cancellation leaves the project's cache untouched.
    let cancel_input = large.prepare_erc(&json!({})).unwrap();
    {
        let mut fut = std::pin::pin!(cancel_input.compute());
        let mut cx = Context::from_waker(Waker::noop());
        for step in 0..3 {
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending), "cold graph must yield at poll {step}");
        }
    }
    assert!(snapshot.named_graph.get().is_none(), "cancelled cold graph must not populate cache");

    // Full cold batched run yields many times and matches synchronous `run` byte-for-byte.
    let full_input = large.prepare_erc(&json!({})).unwrap();
    let mut fut = std::pin::pin!(full_input.compute());
    let mut cx = Context::from_waker(Waker::noop());
    let mut polls = 0usize;
    let prepared = loop {
        polls += 1;
        if let Poll::Ready(prepared) = fut.as_mut().poll(&mut cx) {
            break prepared;
        }
    };
    assert!(polls > 10, "expected many resumable batches on cold 1,024-label graph, got {polls}");
    let bus = prepared.report.bus().unwrap();
    assert_eq!(bus.findings[0].rule, "bus_entry_off_bus");
    assert_eq!(bus.findings[0].sheet, sheet);
    assert!(snapshot.named_graph.get().is_none(), "independent cold ERC must not populate cache");
    let sync = run(&snapshot, large.revision());
    assert_eq!(serde_json::to_value(&prepared.report).unwrap(), serde_json::to_value(&sync).unwrap());
    assert!(snapshot.named_graph.get().is_some());
    let warm = finish(large.prepare_erc(&json!({})).unwrap().compute());
    assert_eq!(serde_json::to_value(&warm.report).unwrap(), serde_json::to_value(&sync).unwrap());
}

/// Compare cold and warm batched ERC across 1,024 labeled symbols (one shared name and
/// 1,024 separate nets) and 4,096 symbols, checking yields and identical reports.
#[test]
fn erc_large_schematic_scale_timings() {
    let measure = |session: &Session| {
        let input = session.prepare_erc(&json!({})).unwrap();
        let mut fut = std::pin::pin!(input.compute());
        let mut cx = Context::from_waker(Waker::noop());
        let mut batches = 0;
        loop {
            batches += 1;
            if let Poll::Ready(prepared) = fut.as_mut().poll(&mut cx) {
                return (prepared, batches);
            }
        }
    };

    let labeled = scaled_labeled_project(4, 1, true, false);
    assert_eq!(labeled.project().unwrap().components().count(), 1024);
    assert!(labeled.project().unwrap().named_graph.get().is_none());
    let (cold_1k, cold_1k_batches) = measure(&labeled);
    assert!(cold_1k_batches > 10);
    // Warm the project's named_graph cache and measure warm batched ERC.
    let _ = labeled.project().unwrap().borrowed_electrical_connectivity();
    let (warm_1k, warm_1k_batches) = measure(&labeled);
    assert!(warm_1k_batches > 10);
    assert_eq!(serde_json::to_value(&cold_1k.report).unwrap(), serde_json::to_value(&warm_1k.report).unwrap());

    // 1,024 labels on 1,024 separate nets: each label is its own named net on its own wire.
    let distinct = scaled_labeled_project(4, 1, true, true);
    assert_eq!(distinct.project().unwrap().components().count(), 1024);
    assert!(distinct.project().unwrap().named_graph.get().is_none());
    let project = distinct.project().unwrap();
    let mut names = std::collections::BTreeSet::new();
    for sheet in project.sheets() {
        names.extend(project.for_sheet(sheet.target).unwrap().net_labels().iter().map(|label| label.name.clone()));
    }
    assert_eq!(names.len(), 1024, "every label must carry its own net name");
    let (cold_distinct, cold_distinct_batches) = measure(&distinct);
    assert!(cold_distinct_batches > 10);
    let _ = distinct.project().unwrap().borrowed_electrical_connectivity();
    let (warm_distinct, _) = measure(&distinct);
    assert_eq!(serde_json::to_value(&cold_distinct.report).unwrap(), serde_json::to_value(&warm_distinct.report).unwrap());

    let large = scaled_labeled_project(4, 4, false, false);
    assert_eq!(large.project().unwrap().components().count(), 4096);
    assert!(large.project().unwrap().named_graph.get().is_none());
    let (cold_4k, cold_4k_batches) = measure(&large);
    assert!(cold_4k_batches > 10);
    let _ = large.project().unwrap().borrowed_electrical_connectivity();
    let (warm_4k, warm_4k_batches) = measure(&large);
    assert!(warm_4k_batches > 10);
    assert_eq!(serde_json::to_value(&cold_4k.report).unwrap(), serde_json::to_value(&warm_4k.report).unwrap());
}

/// Build a schema-valid two-unit symbol whose shared power pins are numbered 7 and 14.
fn dual_gate_symbol_json() -> String {
    let mut symbol: Value = serde_json::from_str(include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json")).unwrap();
    symbol["id"] = json!("dual-gate");
    symbol["name"] = json!("Illustrative dual logic gate");
    symbol["default_value"] = json!("74HC00");
    for terminal in symbol["terminals"].as_array_mut().unwrap() {
        match terminal["id"].as_str() {
            Some("3") => {
                terminal["id"] = json!("14");
                terminal["name"] = json!("VCC");
            }
            Some("4") => {
                terminal["id"] = json!("7");
                terminal["name"] = json!("GND");
            }
            _ => {}
        }
    }
    for unit in symbol["units"].as_array_mut().unwrap() {
        for pin in unit["pins"].as_array_mut().unwrap() {
            match pin["terminal"].as_str() {
                Some("3") => pin["terminal"] = json!("14"),
                Some("4") => pin["terminal"] = json!("7"),
                _ => {}
            }
        }
    }
    symbol.to_string()
}

/// Attach a net label at one exact terminal coordinate through the shared net-label command.
fn label_terminal(s: &mut Session, sheet: crate::SheetTarget, pin: crate::schematic::Terminal, name: &str, style: &str) {
    let at = s.project().unwrap().for_sheet(sheet).unwrap().terminal_position(pin).unwrap();
    s.apply(net_labels::ADD, &json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()}))
        .unwrap();
}

/// Find the terminal with the given pin number on a placed symbol.
fn pin_by_number(symbol: &crate::schematic::SymbolPlacement, number: &str) -> crate::schematic::Terminal {
    symbol.terminals().into_iter().find(|terminal| terminal.number() == number).unwrap()
}

#[test]
fn multi_unit_part_mismatch_with_equal_values_and_no_footprints() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-identities","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-gate.json":dual_gate_symbol_json(),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    for (id, x) in [("dual-gate", 0), ("dual-amplifier", 50_800_000)] {
        let definition = s.libraries.symbol("parts-demo", id, 1).unwrap();
        let digest = crate::library::sources::symbol_digest(&definition).unwrap();
        s.apply(PLACE_SYMBOL, &json!({"library":"parts-demo","definition":id,"definition_revision":1,"definition_digest":digest,"x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let mut project = s.project().unwrap().clone();
    for part in Arc::make_mut(&mut project.components).values_mut() {
        part.reference = "U1".into();
        part.value = "same".into();
    }
    let report = run(&project, s.revision());
    let check = report.multi_unit_consistency().unwrap();
    assert_eq!(check.total_findings, 1);
    let finding = &check.findings[0];
    assert_eq!(finding.rule, multi_unit::UNIT_PART_MISMATCH);
    assert_eq!(finding.part_labels, ["parts-demo/dual-amplifier@1", "parts-demo/dual-gate@1"]);
    assert_eq!(finding.appearances.len(), 2);
    assert_eq!(finding.parts, project.components().map(|part| part.id()).collect::<Vec<_>>());
}

/// Units A/B of U1 with values 74HC00 and 74HC02 produce a value mismatch error naming both
/// units; shared pin 7 connected to two different nets produces a conflict error naming both nets.
#[test]
fn multi_unit_value_mismatch_and_shared_pin_net_conflict() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-multi-unit","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-gate.json":dual_gate_symbol_json(),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-gate", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    let sheet = s.project().unwrap().sheet_target();

    // Place unit A as U1 (74HC00) and unit B as a second part instance (74HC02) sharing U1.
    s.apply(
        PLACE_SYMBOL,
        &json!({"sheet":sheet.id(),"library":"parts-demo","definition":"dual-gate","definition_revision":1,"definition_digest":digest,"unit":"a","x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({"sheet":sheet.id(),"library":"parts-demo","definition":"dual-gate","definition_revision":1,"definition_digest":digest,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let symbols = s.project().unwrap().symbols().to_vec();
    let (sym_a, sym_b) = (&symbols[0], &symbols[1]);
    s.apply(SET_SYMBOL_FIELDS, &json!({"sheet":sheet.id(),"symbol":sym_a.id(),"reference":"U1","value":"74HC00","expected_revision":s.revision()}))
        .unwrap();
    s.apply(SET_SYMBOL_FIELDS, &json!({"sheet":sheet.id(),"symbol":sym_b.id(),"reference":"U2","value":"74HC02","expected_revision":s.revision()}))
        .unwrap();
    label_terminal(&mut s, sheet, pin_by_number(sym_a, "7"), "GND", "global");
    label_terminal(&mut s, sheet, pin_by_number(sym_b, "7"), "VCC", "global");

    // Assign both parts reference U1 to exercise units A/B of U1 disagreeing on value and pin 7 net.
    let mut split = s.project().unwrap().clone();
    Arc::make_mut(&mut split.components).get_mut(&sym_b.component).unwrap().reference = "U1".to_owned();
    s.open_snapshot(Arc::new(split));

    let before = s.snapshot().unwrap();
    let inspected = s.inspect();
    let revision = s.revision();
    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(ran["status"], "current");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.inspect(), inspected, "running ERC is read-only");
    assert_eq!(serde_json::to_vec(&ran).unwrap(), serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap());

    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, Status::Current);
    let mu = report.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 2);
    assert!(!mu.truncated);

    let val = &mu.findings[0];
    assert_eq!(val.rule, multi_unit::UNIT_VALUE_MISMATCH);
    assert_eq!(val.severity, "error");
    assert_eq!(val.reference, "U1");
    assert_eq!(val.parts, [sym_a.component_id(), sym_b.component_id()]);
    assert_eq!(val.units, ["a", "b"]);
    assert_eq!(val.values, ["74HC00", "74HC02"]);
    assert_eq!(val.key, format!("unit_value_mismatch/U1/{},{}", sym_a.component_id(), sym_b.component_id()));
    assert_eq!(val.appearances.len(), 2);

    let pin_conflict = &mu.findings[1];
    assert_eq!(pin_conflict.rule, multi_unit::SHARED_PIN_NET_CONFLICT);
    assert_eq!(pin_conflict.severity, "error");
    assert_eq!(pin_conflict.reference, "U1");
    assert_eq!(pin_conflict.parts, [sym_a.component_id(), sym_b.component_id()]);
    assert_eq!(pin_conflict.units, ["a", "b"]);
    assert_eq!(pin_conflict.terminal.as_deref(), Some("7"));
    assert_eq!(pin_conflict.nets, ["GND", "VCC"]);
    assert_eq!(pin_conflict.key, format!("shared_pin_net_conflict/{},{}/7", sym_a.component_id(), sym_b.component_id()));
    assert_eq!(pin_conflict.appearances.len(), 2);
}

/// Units of one multi-unit reference with different assigned footprints (or one assigned and
/// one unassigned) produce a footprint mismatch error naming both units and footprints.
#[test]
fn multi_unit_footprint_mismatch_reports_both_footprints_and_clears_when_aligned() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let fp_narrow = include_str!("../../../../examples/native-parts/footprints/illustrative-six-pad.json");
    let fp_wide = fp_narrow.replace("\"illustrative-six-pad\"", "\"illustrative-six-pad-wide\"");
    s.execute(
        "library.load_source",
        &json!({"source":"erc-fp-mismatch","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
            "footprints/narrow.json":fp_narrow,
            "footprints/wide.json":fp_wide,
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();

    s.apply(
        PLACE_SYMBOL,
        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"unit":"a","x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let symbols = s.project().unwrap().symbols().to_vec();
    let (part_a, part_b) = (symbols[0].component_id(), symbols[1].component_id());
    let mapping = json!({"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6"});
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({"component":part_a,"library":"parts-demo","definition":"illustrative-six-pad","definition_revision":1,"mapping":mapping,"expected_revision":s.revision()}),
    )
    .unwrap();

    // One assigned and one unassigned: mismatch naming the footprint and (none).
    let mut split = s.project().unwrap().clone();
    Arc::make_mut(&mut split.components).get_mut(&symbols[1].component).unwrap().reference = "U1".to_owned();
    let one_assigned = run(&split, s.revision());
    let mu = one_assigned.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 1);
    assert_eq!(mu.findings[0].rule, multi_unit::UNIT_FOOTPRINT_MISMATCH);
    assert_eq!(mu.findings[0].units, ["a", "b"]);
    assert_eq!(mu.findings[0].footprints, ["(none)", "parts-demo/illustrative-six-pad@1"]);

    // Assign a different footprint to the second part: mismatch naming both footprints.
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({"component":part_b,"library":"parts-demo","definition":"illustrative-six-pad-wide","definition_revision":1,"mapping":mapping,"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut both_diff = s.project().unwrap().clone();
    Arc::make_mut(&mut both_diff.components).get_mut(&symbols[1].component).unwrap().reference = "U1".to_owned();
    let diff_report = run(&both_diff, s.revision());
    let finding = &diff_report.multi_unit_consistency().unwrap().findings[0];
    assert_eq!(finding.rule, multi_unit::UNIT_FOOTPRINT_MISMATCH);
    assert_eq!(finding.footprints, ["parts-demo/illustrative-six-pad-wide@1", "parts-demo/illustrative-six-pad@1"]);

    // Align both parts to the same footprint: mismatch clears.
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({"component":part_b,"library":"parts-demo","definition":"illustrative-six-pad","definition_revision":1,"mapping":mapping,"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut aligned = s.project().unwrap().clone();
    Arc::make_mut(&mut aligned.components).get_mut(&symbols[1].component).unwrap().reference = "U1".to_owned();
    assert_eq!(run(&aligned, s.revision()).multi_unit_consistency().unwrap().total_findings, 0);
}

/// On a single multi-unit part instance, leaving a shared pin unconnected on the second unit or
/// wiring both units to the same global net produces no conflict; wiring them to two different
/// named or unnamed nets produces one shared_pin_net_conflict naming both nets.
#[test]
fn shared_pin_same_net_or_unconnected_on_second_unit_has_no_conflict() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-shared-pin","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    let sheet_1 = s.project().unwrap().sheet_target();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":s.revision()})).unwrap();
    let sheet_2 = s.project().unwrap().sheets().nth(1).unwrap().target;

    s.apply(
        PLACE_SYMBOL,
        &json!({"sheet":sheet_1.id(),"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let part_id = s.project().unwrap().components().next().unwrap().id();
    s.apply(PLACE_UNIT, &json!({"sheet":sheet_2.id(),"component":part_id,"unit":"b","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();

    let sym_a = s.project().unwrap().for_sheet(sheet_1).unwrap().symbols()[0].clone();
    let sym_b = s.project().unwrap().for_sheet(sheet_2).unwrap().symbols()[0].clone();

    // Only unit A pin 3 connected -> no conflict.
    label_terminal(&mut s, sheet_1, pin_by_number(&sym_a, "3"), "VCC", "global");
    assert_eq!(run(s.project().unwrap(), s.revision()).multi_unit_consistency().unwrap().total_findings, 0);

    // Both unit A and unit B pin 3 connected to the same global net VCC -> no conflict.
    label_terminal(&mut s, sheet_2, pin_by_number(&sym_b, "3"), "VCC", "global");
    assert_eq!(run(s.project().unwrap(), s.revision()).multi_unit_consistency().unwrap().total_findings, 0);

    // Unit A pin 4 on GND and unit B pin 4 on +5V -> shared_pin_net_conflict naming both nets.
    label_terminal(&mut s, sheet_1, pin_by_number(&sym_a, "4"), "GND", "global");
    label_terminal(&mut s, sheet_2, pin_by_number(&sym_b, "4"), "+5V", "global");
    let report = run(s.project().unwrap(), s.revision());
    let mu = report.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 1);
    let finding = &mu.findings[0];
    assert_eq!(finding.rule, multi_unit::SHARED_PIN_NET_CONFLICT);
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.reference, "U1");
    assert_eq!(finding.parts, std::slice::from_ref(&part_id));
    assert_eq!(finding.units, ["a", "b"]);
    assert_eq!(finding.terminal.as_deref(), Some("4"));
    assert_eq!(finding.nets, ["+5V", "GND"]);
    assert_eq!(finding.key, format!("shared_pin_net_conflict/{part_id}/4"));
    assert_eq!(finding.appearances.len(), 2);
    assert_eq!(finding.appearances[0].sheet, sheet_1);
    assert_eq!(finding.appearances[1].sheet, sheet_2);
}

/// Single-unit duplicate references and unrelated unannotated multi-unit parts do not trigger
/// multi-unit value/footprint mismatches, while an unannotated multi-unit part still flags a
/// shared pin wired to two distinct unnamed nets.
#[test]
fn single_unit_duplicates_and_unannotated_parts_do_not_false_flag_multi_unit() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for (x, val) in [(0, "10k"), (25_400_000, "20k")] {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let sym = s.project().unwrap().symbols().last().unwrap().id();
        let reference = s.project().unwrap().components().last().unwrap().reference().to_owned();
        s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":sym,"reference":reference,"value":val,"expected_revision":s.revision()})).unwrap();
    }
    let mut dup_resistors = s.project().unwrap().clone();
    let ordinals: Vec<_> = dup_resistors.components.keys().copied().collect();
    Arc::make_mut(&mut dup_resistors.components).get_mut(&ordinals[1]).unwrap().reference = "R1".to_owned();
    let res_report = run(&dup_resistors, s.revision());
    assert_eq!(res_report.reference_designators().unwrap().total_findings, 1);
    assert_eq!(res_report.multi_unit_consistency().unwrap().total_findings, 0);

    // Two unannotated multi-unit parts with different values must not be grouped together,
    // while one unannotated multi-unit part with pin 3 wired to two separate unnamed nets must flag.
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-unannotated-mu","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let part_1 = s.project().unwrap().components().next().unwrap().id();
    s.apply(PLACE_UNIT, &json!({"component":part_1,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":101_600_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    // Place two resistors and wire unit A pin 3 to R1 pin 1, unit B pin 3 to R2 pin 1 (unnamed nets).
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":-25_400_000,"expected_revision":s.revision()})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":50_800_000,"y_nm":-25_400_000,"expected_revision":s.revision()})).unwrap();
    let symbols = s.project().unwrap().symbols().to_vec();
    let (u1a, u1b, u2a, r1, r2) = (&symbols[0], &symbols[1], &symbols[2], &symbols[3], &symbols[4]);
    for (unit, resistor) in [(u1a, r1), (u1b, r2)] {
        let from = pin_by_number(unit, "3");
        let to = pin_by_number(resistor, "1");
        let project = s.project().unwrap();
        let from_at = project.terminal_position(from).unwrap();
        let to_at = project.terminal_position(to).unwrap();
        // The pins are diagonally offset; route vertically first to keep the two nets separate.
        let bends =
            if from_at.x_nm != to_at.x_nm && from_at.y_nm != to_at.y_nm { vec![json!({"x_nm":from_at.x_nm,"y_nm":to_at.y_nm})] } else { Vec::new() };
        s.apply(DRAW_WIRE, &json!({"from":from.inspect(),"to":to.inspect(),"bends":bends,"expected_revision":s.revision()})).unwrap();
    }
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":u1a.id(),"reference":"U?","value":"74HC00","expected_revision":s.revision()})).unwrap();
    let part_2 = s.project().unwrap().component(u2a).unwrap();
    let part_2_ordinal = part_2.ordinal;
    let reference = part_2.reference().to_owned();
    s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":u2a.id(),"reference":reference,"value":"74HC02","expected_revision":s.revision()})).unwrap();

    // The editor rejects duplicate references; model two same-prefix placeholders in the fixture.
    let mut unannotated = s.project().unwrap().clone();
    Arc::make_mut(&mut unannotated.components).get_mut(&part_2_ordinal).unwrap().reference = "U?".to_owned();
    let report = run(&unannotated, s.revision());
    let mu = report.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 1, "only the shared-pin conflict on the first U? should fire");
    assert_eq!(mu.findings[0].rule, multi_unit::SHARED_PIN_NET_CONFLICT);
    assert_eq!(mu.findings[0].parts, std::slice::from_ref(&part_1));
    assert_eq!(mu.findings[0].terminal.as_deref(), Some("3"));
    assert_eq!(mu.findings[0].nets.len(), 2);
    assert_ne!(mu.findings[0].nets[0], mu.findings[0].nets[1]);
}

/// Detailed multi-unit findings cap at MAX_FINDINGS while totals remain exact and truncated is set.
#[test]
fn multi_unit_consistency_report_truncates_at_max_findings_with_exact_total() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-mu-cap","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut project = s.project().unwrap().clone();
    let template = project.components().next().unwrap().clone();
    let parts = Arc::make_mut(&mut project.components);
    parts.clear();
    let count = multi_unit::MAX_FINDINGS + 5;
    for i in 1..=(count as u64) {
        let mut first = template.clone();
        first.ordinal = i * 2 - 1;
        first.reference_number = i as usize;
        first.reference = format!("U{i}");
        first.value = "74HC00".to_owned();
        parts.insert(first.ordinal, first);

        let mut second = template.clone();
        second.ordinal = i * 2;
        second.reference_number = i as usize;
        second.reference = format!("U{i}");
        second.value = "74HC02".to_owned();
        parts.insert(second.ordinal, second);
    }
    let report = run(&project, s.revision());
    let rule_run = &report.rules[11];
    assert_eq!(rule_run.rule, MULTI_UNIT_CONSISTENCY.id);
    assert_eq!(rule_run.total_findings, count);
    assert!(rule_run.truncated);
    let mu = report.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, count);
    assert_eq!(mu.findings.len(), multi_unit::MAX_FINDINGS);
    assert!(mu.truncated);
}

/// Edge cases: empty vs non-empty values on unplaced multi-unit parts, same-name local labels on
/// different sheets (distinct nets), and a bare format-7 stacked contact on unit B (no false conflict).
#[test]
fn multi_unit_edge_cases_empty_value_unplaced_local_labels_and_stacked_contact() {
    // 1. Same-name local labels on separate sheets are distinct nets -> shared_pin_net_conflict.
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-mu-local","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    let sheet_1 = s.project().unwrap().sheet_target();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":s.revision()})).unwrap();
    let sheet_2 = s.project().unwrap().sheets().nth(1).unwrap().target;
    s.apply(
        PLACE_SYMBOL,
        &json!({"sheet":sheet_1.id(),"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let part_id = s.project().unwrap().components().next().unwrap().id();
    s.apply(PLACE_UNIT, &json!({"sheet":sheet_2.id(),"component":part_id,"unit":"b","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let sym_a = s.project().unwrap().for_sheet(sheet_1).unwrap().symbols()[0].clone();
    let sym_b = s.project().unwrap().for_sheet(sheet_2).unwrap().symbols()[0].clone();
    label_terminal(&mut s, sheet_1, pin_by_number(&sym_a, "3"), "SIG", "local");
    label_terminal(&mut s, sheet_2, pin_by_number(&sym_b, "3"), "SIG", "local");
    let local_report = run(s.project().unwrap(), s.revision());
    let local_mu = local_report.multi_unit_consistency().unwrap();
    assert_eq!(local_mu.total_findings, 1);
    assert_eq!(local_mu.findings[0].rule, multi_unit::SHARED_PIN_NET_CONFLICT);
    assert_eq!(local_mu.findings[0].nets.len(), 2);
    assert_ne!(local_mu.findings[0].nets[0], local_mu.findings[0].nets[1]);

    // 2. Unplaced multi-unit parts sharing U1 with empty vs non-empty value -> mismatch with empty appearances.
    let mut unplaced = s.project().unwrap().clone();
    for sheet in Arc::make_mut(&mut unplaced.sheets) {
        Arc::make_mut(&mut sheet.symbols).clear();
    }
    let mut second = unplaced.components.values().next().unwrap().clone();
    second.ordinal = 99;
    second.reference = "U1".to_owned();
    second.value = String::new();
    let parts = Arc::make_mut(&mut unplaced.components);
    parts.values_mut().next().unwrap().value = "74HC00".to_owned();
    parts.insert(second.ordinal, second);
    let empty_val = run(&unplaced, s.revision());
    let empty_mu = empty_val.multi_unit_consistency().unwrap();
    assert_eq!(empty_mu.total_findings, 1);
    assert_eq!(empty_mu.findings[0].rule, multi_unit::UNIT_VALUE_MISMATCH);
    assert_eq!(empty_mu.findings[0].values, ["", "74HC00"]);
    assert!(empty_mu.findings[0].units.is_empty());
    assert!(empty_mu.findings[0].appearances.is_empty());

    // 3. A format-7 stacked internal contact on unit B with no external wire or label does not
    // false-flag against unit A's wired shared pin; labeling unit B's stacked pin does flag.
    let stacked_fixture = r#"(kicad_sch (version 20231120)
        (lib_symbols
          (symbol "L:DualStack" (property "Reference" "U")
            (symbol "DualStack_1_1"
              (pin passive line (at 5.08 0 180) (length 2.54) (number "1"))
              (pin power_in line (at 0 0 0) (length 2.54) (number "3")))
            (symbol "DualStack_2_1"
              (pin passive line (at 5.08 0 180) (length 2.54) (number "2"))
              (pin power_in line (at 0 0 0) (length 2.54) (number "3"))
              (pin passive line (at 0 0 0) (length 2.54) (number "8")))))
        (symbol (lib_id "L:DualStack") (at 0 0 0) (unit 1) (property "Reference" "U1") (property "Value" "Dual"))
        (symbol (lib_id "L:DualStack") (at 25.4 0 0) (unit 2) (property "Reference" "U1") (property "Value" "Dual"))
        (label "VCC" (at 0 0 0)))"#;
    let bare = crate::kicad_import::import(stacked_fixture, "Bare stacked").unwrap().project;
    assert_eq!(bare.symbols()[0].definition.format(), crate::library::SYMBOL_FORMAT_V7);
    assert_eq!(run(&bare, 0).multi_unit_consistency().unwrap().total_findings, 0);
    let mut stacked_session = Session::default();
    stacked_session.open_snapshot(bare);
    let stacked_sheet = stacked_session.project().unwrap().sheet_target();
    let unit_b = stacked_session.project().unwrap().symbols()[1].clone();
    label_terminal(&mut stacked_session, stacked_sheet, pin_by_number(&unit_b, "3"), "GND", "local");
    let conflicted = run(stacked_session.project().unwrap(), stacked_session.revision());
    let mu = conflicted.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 1);
    assert_eq!(mu.findings[0].rule, multi_unit::SHARED_PIN_NET_CONFLICT);
    assert_eq!(mu.findings[0].terminal.as_deref(), Some("3"));
    assert_eq!(mu.findings[0].nets, ["GND", "VCC"]);
}

/// Snapshot-batched ERC yields across multi-unit work, can be cancelled without mutating session
/// state, and produces a report byte-identical to synchronous `erc::run`.
#[test]
fn multi_unit_batched_compute_yields_and_matches_sync_run() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-mu-batch","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut project = s.project().unwrap().clone();
    let template = project.components().next().unwrap().clone();
    let parts = Arc::make_mut(&mut project.components);
    parts.clear();
    for i in 1..=96u64 {
        let mut first = template.clone();
        first.ordinal = i * 2 - 1;
        first.reference_number = i as usize;
        first.reference = format!("U{i}");
        first.value = "74HC00".to_owned();
        parts.insert(first.ordinal, first);

        let mut second = template.clone();
        second.ordinal = i * 2;
        second.reference_number = i as usize;
        second.reference = format!("U{i}");
        second.value = "74HC02".to_owned();
        parts.insert(second.ordinal, second);
    }
    s.open_snapshot(Arc::new(project));
    let before = s.snapshot().unwrap();
    let revision = s.revision();

    // Poll once and drop: cancellation leaves the session untouched with no report published.
    let cancelled = s.prepare_erc(&json!({})).unwrap();
    {
        let mut future = std::pin::pin!(cancelled.compute());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(future.as_mut().poll(&mut cx), Poll::Pending), "batched ERC must yield");
    }
    assert!(s.erc_report().is_none());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    // Complete through batched compute and verify exact parity with synchronous `erc::run`.
    let input = s.prepare_erc(&json!({})).unwrap();
    let prepared = finish(input.compute());
    let sync_report = run(&before, revision);
    assert_eq!(serde_json::to_vec(&prepared.report).unwrap(), serde_json::to_vec(&sync_report).unwrap());
    assert_eq!(prepared.reply()["erc_report"], serde_json::to_value(&sync_report).unwrap());
    assert!(prepared.publish(&mut s));
    assert_eq!(s.erc_report().unwrap().0.multi_unit_consistency().unwrap().total_findings, 96);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
}

fn dual_amplifier_on_one_sheet() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-mu-cold-pin","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    let sheet = s.project().unwrap().sheet_target();
    s.apply(
        PLACE_SYMBOL,
        &json!({"sheet":sheet.id(),"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let part_id = s.project().unwrap().components().next().unwrap().id();
    s.apply(PLACE_UNIT, &json!({"sheet":sheet.id(),"component":part_id,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()}))
        .unwrap();
    s
}

/// The independent shared-pin graph must see port contacts even when no wires are drawn.
#[test]
fn cold_hierarchical_labels_expose_shared_pin_conflicts() {
    let mut s = dual_amplifier_on_one_sheet();
    let symbols = s.project().unwrap().symbols().to_vec();
    for (symbol, name) in symbols.iter().zip(["VCC", "GND"]) {
        let at = s.project().unwrap().terminal_position(pin_by_number(symbol, "3")).unwrap();
        add_port(&mut s, name, at);
    }
    let cold = cold_session(&s);
    let project = cold.snapshot().unwrap();
    assert!(project.wires().is_empty());
    let prepared = finish(cold.prepare_erc(&json!({})).unwrap().compute());
    let sync = run(&project, cold.revision());
    assert_eq!(serde_json::to_vec(&prepared.report).unwrap(), serde_json::to_vec(&sync).unwrap());
    let mu = prepared.report.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 1);
    let finding = &mu.findings[0];
    assert_eq!(finding.rule, multi_unit::SHARED_PIN_NET_CONFLICT);
    assert_eq!(finding.terminal.as_deref(), Some("3"));
    assert_eq!(finding.nets, ["GND", "VCC"]);
    assert_eq!(finding.parts, [symbols[0].component_id()]);
    assert_eq!(finding.appearances.len(), 2);
}

/// Cold multi-unit shared-pin analysis builds its unaliased connectivity graph in cancellable
/// batches without populating the snapshot's cached `named_graph`, matching synchronous `run`.
#[test]
fn multi_unit_shared_pin_cold_unaliased_graph_batches_without_touching_cache() {
    let mut s = dual_amplifier_on_one_sheet();
    let sheet = s.project().unwrap().sheet_target();
    let symbols = s.project().unwrap().symbols().to_vec();
    label_terminal(&mut s, sheet, pin_by_number(&symbols[0], "3"), "VCC", "global");
    label_terminal(&mut s, sheet, pin_by_number(&symbols[1], "3"), "GND", "global");

    let cold = cold_session(&s);
    let snapshot = cold.snapshot().unwrap();
    assert!(snapshot.named_graph.get().is_none(), "fixture must start cold");

    let mut fut = std::pin::pin!(cold.prepare_erc(&json!({})).unwrap().compute());
    let mut cx = Context::from_waker(Waker::noop());
    let mut polls = 0usize;
    let prepared = loop {
        polls += 1;
        if let Poll::Ready(prepared) = fut.as_mut().poll(&mut cx) {
            break prepared;
        }
    };
    assert!(polls >= 4, "expected batched yields across rules and unaliased graph, got {polls}");
    assert!(snapshot.named_graph.get().is_none(), "cold independent ERC must not populate named_graph");
    let sync = run(&snapshot, cold.revision());
    assert_eq!(serde_json::to_vec(&prepared.report).unwrap(), serde_json::to_vec(&sync).unwrap());
    let mu = prepared.report.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 1);
    assert_eq!(mu.findings[0].rule, multi_unit::SHARED_PIN_NET_CONFLICT);
    assert_eq!(mu.findings[0].nets, ["GND", "VCC"]);
}

/// At real scale (1,024+ labeled symbols/nets plus a multi-unit part), cold unaliased ERC yields
/// across graph construction, skips whole-project display-name assignment when no shared-pin
/// conflict exists, lazily batches display-name assignment when a conflict occurs, honours
/// mid-run cancellation without touching `named_graph`, and matches synchronous `erc::run`.
#[test]
fn multi_unit_scaled_cold_unaliased_graph_batches_and_skips_display_when_clean() {
    let mut s = scaled_labeled_project(4, 1, true, true);
    s.execute(
        "library.load_source",
        &json!({"source":"erc-mu-scaled","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"MultiUnit","expected_revision":s.revision()})).unwrap();
    let mu_sheet = s.project().unwrap().sheets().last().unwrap().target;
    s.apply(
        PLACE_SYMBOL,
        &json!({"sheet":mu_sheet.id(),"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let part_id = s.project().unwrap().for_sheet(mu_sheet).unwrap().symbols()[0].component_id();
    s.apply(PLACE_UNIT, &json!({"sheet":mu_sheet.id(),"component":part_id,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()}))
        .unwrap();
    let mu_symbols = s.project().unwrap().for_sheet(mu_sheet).unwrap().symbols().to_vec();
    label_terminal(&mut s, mu_sheet, pin_by_number(&mu_symbols[0], "3"), "VCC", "global");
    label_terminal(&mut s, mu_sheet, pin_by_number(&mu_symbols[1], "3"), "VCC", "global");

    let run_counted = |session: &Session| -> (Prepared, usize) {
        let mut fut = std::pin::pin!(session.prepare_erc(&json!({})).unwrap().compute());
        let mut cx = Context::from_waker(Waker::noop());
        let mut polls = 0usize;
        let prepared = loop {
            polls += 1;
            if let Poll::Ready(prepared) = fut.as_mut().poll(&mut cx) {
                break prepared;
            }
        };
        (prepared, polls)
    };

    // 1. Clean multi-unit part (shared pin 3 on same net): yields across cold unaliased graph
    // construction, skips display::assign_batched completely, cancels cleanly, and matches sync.
    let clean = cold_session(&s);
    let clean_snap = clean.snapshot().unwrap();
    assert_eq!(clean_snap.components().count(), 1025);
    assert!(clean_snap.named_graph.get().is_none(), "scaled clean fixture must start cold");
    {
        let mut fut = std::pin::pin!(clean.prepare_erc(&json!({})).unwrap().compute());
        let mut cx = Context::from_waker(Waker::noop());
        for step in 0..10 {
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending), "clean scaled ERC must yield at poll {step}");
        }
    }
    assert!(clean.erc_report().is_none());
    assert!(clean_snap.named_graph.get().is_none(), "cancelled clean ERC must leave named_graph cold");

    let (clean_prepared, clean_polls) = run_counted(&clean);
    assert!(clean_polls > 20, "expected many resumable batches on 1,025-component clean schematic, got {clean_polls}");
    assert!(clean_snap.named_graph.get().is_none(), "cold clean ERC must leave named_graph untouched");
    assert_eq!(clean_prepared.report.multi_unit_consistency().unwrap().total_findings, 0);
    assert_eq!(serde_json::to_vec(&clean_prepared.report).unwrap(), serde_json::to_vec(&run(&clean_snap, clean.revision())).unwrap());

    // 2. Conflicted multi-unit part (shared pin 3 on VCC vs GND): lazily triggers batched
    // display::assign_batched across the 1,026+ nets, adding many cooperative yields and
    // supporting cancellation right inside display-name assignment without touching named_graph.
    let label_b = s.project().unwrap().for_sheet(mu_sheet).unwrap().net_labels()[1].clone();
    s.apply(
        net_labels::SET,
        &json!({
            "sheet": mu_sheet.id(),
            "id": label_b.object_id(),
            "name": "GND",
            "style": "global",
            "x_nm": label_b.at.x_nm,
            "y_nm": label_b.at.y_nm,
            "rotation": label_b.rotation,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let conflicted = cold_session(&s);
    let conflicted_snap = conflicted.snapshot().unwrap();
    assert!(conflicted_snap.named_graph.get().is_none(), "scaled conflicted fixture must start cold");

    let (conflicted_prepared, conflicted_polls) = run_counted(&conflicted);
    assert!(
        conflicted_polls >= clean_polls + 50,
        "expected lazy batched display-name assignment to add >=50 polls over clean run (clean={clean_polls}, conflicted={conflicted_polls})"
    );
    assert!(conflicted_snap.named_graph.get().is_none(), "cold conflicted ERC must leave named_graph untouched");
    let mu = conflicted_prepared.report.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 1);
    assert_eq!(mu.findings[0].rule, multi_unit::SHARED_PIN_NET_CONFLICT);
    assert_eq!(mu.findings[0].terminal.as_deref(), Some("3"));
    assert_eq!(mu.findings[0].nets, ["GND", "VCC"]);

    // Mid-run cancellation during the lazy batched display-name pass leaves session and cache untouched.
    {
        let mut fut = std::pin::pin!(conflicted.prepare_erc(&json!({})).unwrap().compute());
        let mut cx = Context::from_waker(Waker::noop());
        for step in 0..(clean_polls + 10) {
            assert!(
                matches!(fut.as_mut().poll(&mut cx), Poll::Pending),
                "conflicted scaled ERC must remain cancellable inside lazy display naming at poll {step}"
            );
        }
    }
    assert!(conflicted.erc_report().is_none());
    assert!(conflicted_snap.named_graph.get().is_none(), "cancelled conflicted ERC must leave named_graph cold");
    assert_eq!(serde_json::to_vec(&conflicted_prepared.report).unwrap(), serde_json::to_vec(&run(&conflicted_snap, conflicted.revision())).unwrap());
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
    assert_eq!(first.total_errors(), 0);
    assert_eq!(first.rules.len(), rules().len());
    assert_eq!(first.rules[0].rule, "no_connect");
    assert_eq!(first.rules[0].total_findings, 4096);
    assert!(first.rules[0].truncated);
    let check = first.no_connect().unwrap();
    assert_eq!(check.findings.len(), 256);
    assert!(check.wire_findings.is_empty());
}

/// Multi-unit consistency findings honor the ERC waiver contract: reported keys are accepted by
/// `waive_erc_finding`, excluded on rerun, and staled (`changed` or `not_found`) when the
/// underlying mismatch or conflicting net changes.
#[test]
fn multi_unit_consistency_waivers_accept_rerun_and_stale_on_relevant_change() {
    use crate::{PLACE_UNIT, net_labels};

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-mu-waive","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();

    s.apply(
        PLACE_SYMBOL,
        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let part_id = s.project().unwrap().components().next().unwrap().id();
    s.apply(PLACE_UNIT, &json!({"component":part_id,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let (pin_a, pin_b) = {
        let project = s.project().unwrap();
        let symbols = project.symbols();
        let a = symbols[0].terminals().into_iter().find(|t| t.number() == "3").unwrap();
        let b = symbols[1].terminals().into_iter().find(|t| t.number() == "3").unwrap();
        (project.terminal_position(a).unwrap(), project.terminal_position(b).unwrap())
    };
    s.apply(net_labels::ADD, &json!({"name":"VCC","style":"global","x_nm":pin_a.x_nm,"y_nm":pin_a.y_nm,"expected_revision":s.revision()})).unwrap();
    s.apply(net_labels::ADD, &json!({"name":"GND","style":"global","x_nm":pin_b.x_nm,"y_nm":pin_b.y_nm,"expected_revision":s.revision()})).unwrap();

    // Add a second claimant with a different symbol and value sharing U1, unconnected to pin 3.
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":101_600_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let other_ordinal = s.project().unwrap().symbols()[2].component;
    let other_id = s.project().unwrap().symbols()[2].component_id();
    let mut project = (*s.snapshot().unwrap()).clone();
    {
        let other = Arc::make_mut(&mut project.components).get_mut(&other_ordinal).unwrap();
        other.reference = "U1".to_owned();
        other.value = "10k".to_owned();
    }
    s.open_snapshot(Arc::new(project));

    let before = run(s.project().unwrap(), s.revision());
    let mu = before.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 3);
    let part_finding = mu.findings.iter().find(|f| f.rule == multi_unit::UNIT_PART_MISMATCH).unwrap().clone();
    let value_finding = mu.findings.iter().find(|f| f.rule == multi_unit::UNIT_VALUE_MISMATCH).unwrap().clone();
    let pin_finding = mu.findings.iter().find(|f| f.rule == multi_unit::SHARED_PIN_NET_CONFLICT).unwrap().clone();
    // Uninvolved resistor must not appear in the shared-pin conflict parts or key.
    assert_eq!(pin_finding.parts, [part_id.as_str()]);
    assert_eq!(pin_finding.key, format!("{}/{part_id}/3", multi_unit::SHARED_PIN_NET_CONFLICT));
    assert!(!pin_finding.key.contains(&other_id));

    for (key, reason) in
        [(&part_finding.key, "Mixed symbol accepted"), (&value_finding.key, "Value difference accepted"), (&pin_finding.key, "Split rail accepted")]
    {
        s.apply(waivers::WAIVE, &json!({"finding":{"key":key},"reason":reason,"expected_revision":s.revision()})).unwrap();
    }

    let after = run(s.project().unwrap(), s.revision());
    let after_mu = after.multi_unit_consistency().unwrap();
    assert_eq!(after_mu.total_findings, 0);
    assert!(after_mu.findings.is_empty());
    assert!(after.stale_waivers.is_empty());
    assert_eq!(after.waived.len(), 3);
    assert!(after.waived.iter().any(|w| matches!(&w.finding, waivers::Finding::MultiUnitConsistency(f) if f.key == pin_finding.key)));

    // Relevant change to the shared-pin conflict (rename GND -> VSS) stales only the pin waiver as Changed.
    let gnd_label = s.project().unwrap().net_labels().iter().find(|label| label.name == "GND").unwrap().clone();
    s.apply(
        net_labels::SET,
        &json!({
            "id": gnd_label.object_id(),
            "name": "VSS",
            "style": "global",
            "x_nm": gnd_label.at.x_nm,
            "y_nm": gnd_label.at.y_nm,
            "rotation": gnd_label.rotation,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let after_pin_change = run(s.project().unwrap(), s.revision());
    let mu_after_pin = after_pin_change.multi_unit_consistency().unwrap();
    assert_eq!(mu_after_pin.total_findings, 1);
    assert_eq!(mu_after_pin.findings[0].key, pin_finding.key);
    assert_eq!(after_pin_change.waived.len(), 2);
    assert_eq!(after_pin_change.stale_waivers.len(), 1);
    assert_eq!(after_pin_change.stale_waivers[0].waiver.finding.key, pin_finding.key);
    assert_eq!(after_pin_change.stale_waivers[0].status, waivers::Stale::Changed);

    // Relevant change to the value mismatch (10k -> 22k) stales the value waiver as Changed.
    let mut project = (*s.snapshot().unwrap()).clone();
    Arc::make_mut(&mut project.components).get_mut(&other_ordinal).unwrap().value = "22k".to_owned();
    s.open_snapshot(Arc::new(project));
    let after_val_change = run(s.project().unwrap(), s.revision());
    let val_stale = after_val_change.stale_waivers.iter().find(|w| w.waiver.finding.key == value_finding.key).unwrap();
    assert_eq!(val_stale.status, waivers::Stale::Changed);

    // Resolving the value mismatch (aligning both values) turns the value waiver into NotFound.
    let expected_val = s.project().unwrap().components().next().unwrap().value().to_owned();
    let mut project = (*s.snapshot().unwrap()).clone();
    Arc::make_mut(&mut project.components).get_mut(&other_ordinal).unwrap().value = expected_val;
    s.open_snapshot(Arc::new(project));
    let after_val_fixed = run(s.project().unwrap(), s.revision());
    let val_stale = after_val_fixed.stale_waivers.iter().find(|w| w.waiver.finding.key == value_finding.key).unwrap();
    assert_eq!(val_stale.status, waivers::Stale::NotFound);
}

/// Multi-unit finding keys with many claimants fall back to a bounded fingerprint key that
/// satisfies waiver validation and is accepted by `waive_erc_finding`.
#[test]
fn multi_unit_consistency_long_keys_stay_within_waiver_bounds() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-mu-long-key","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();

    s.apply(
        PLACE_SYMBOL,
        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    for i in 1..24i64 {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":i * 12_700_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let mut project = (*s.snapshot().unwrap()).clone();
    for component in Arc::make_mut(&mut project.components).values_mut() {
        component.reference = "U1".to_owned();
    }
    s.open_snapshot(Arc::new(project));

    let before = run(s.project().unwrap(), s.revision());
    let mu = before.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 2);
    for finding in &mu.findings {
        assert!(finding.key.starts_with(&format!("{}/#", finding.rule)), "unexpected key {}", finding.key);
        assert!(finding.key.len() <= waivers::MAX_KEY_LEN);
        assert!(waivers::valid_finding(&json!({"key":finding.key})));
        s.apply(waivers::WAIVE, &json!({"finding":{"key":finding.key},"reason":"Bounded long key accepted","expected_revision":s.revision()}))
            .unwrap();
    }
    let after = run(s.project().unwrap(), s.revision());
    assert_eq!(after.multi_unit_consistency().unwrap().total_findings, 0);
    assert_eq!(after.waived.len(), 2);
}

/// Cold `Input::compute` must run display-name assignment in resumable batches rather than inside
/// one poll, and dropping the future mid-naming must leave `named_graph` unpopulated.
#[test]
fn cold_compute_yields_during_display_naming_and_cancels() {
    let cold = cold_session(&scaled_labeled_project(4, 1, true, true));
    let snapshot = cold.snapshot().unwrap();
    assert_eq!(snapshot.components().count(), 1024);
    assert!(snapshot.named_graph.get().is_none(), "fixture must start cold");

    let mut cx = Context::from_waker(Waker::noop());
    let mut topo_batch = Batch::default();
    let mut topo_fut = std::pin::pin!(snapshot.build_topology_batched(None, &mut topo_batch));
    let mut topo_polls = 0usize;
    let graph = loop {
        topo_polls += 1;
        if let Poll::Ready(graph) = topo_fut.as_mut().poll(&mut cx) {
            break graph;
        }
    };
    assert!(graph.nets.len() >= 1024, "expected >=1,024 distinct nets, got {}", graph.nets.len());

    let run_counted = |session: &Session| -> (Prepared, usize) {
        let mut fut = std::pin::pin!(session.prepare_erc(&json!({})).unwrap().compute());
        let mut cx = Context::from_waker(Waker::noop());
        let mut polls = 0usize;
        let prepared = loop {
            polls += 1;
            if let Poll::Ready(prepared) = fut.as_mut().poll(&mut cx) {
                break prepared;
            }
        };
        (prepared, polls)
    };

    let (cold_prepared, cold_polls) = run_counted(&cold);
    assert!(snapshot.named_graph.get().is_none(), "cold compute must not populate shared named_graph");

    // Drop the future past topology construction (inside display naming) and confirm no cache write.
    {
        let mut fut = std::pin::pin!(cold.prepare_erc(&json!({})).unwrap().compute());
        for step in 0..(topo_polls + 10) {
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending), "cold compute must remain cancellable inside display naming at poll {step}");
        }
    }
    assert!(cold.erc_report().is_none());
    assert!(snapshot.named_graph.get().is_none(), "cancelled cold naming must leave named_graph empty");

    // Warm the cache via synchronous `run`, then compare poll counts: cold minus (topo + warm)
    // isolates the batched display-naming pass.
    let sync = run(&snapshot, cold.revision());
    assert!(snapshot.named_graph.get().is_some());
    assert_eq!(serde_json::to_vec(&cold_prepared.report).unwrap(), serde_json::to_vec(&sync).unwrap());
    let (warm_prepared, warm_polls) = run_counted(&cold);
    assert_eq!(serde_json::to_vec(&warm_prepared.report).unwrap(), serde_json::to_vec(&sync).unwrap());
    assert!(
        cold_polls >= topo_polls + warm_polls + 50,
        "expected cold display naming to add >=50 batched polls (cold={cold_polls}, topo={topo_polls}, warm={warm_polls})"
    );
}

#[test]
fn named_channel_shared_pin_conflict_reports_local_suffixes_keeps_global_and_scopes_waivers() {
    use crate::instances::{ChannelLabel, ChannelNaming, DesignatorScheme};

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-ch-mu","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();

    s.apply(
        PLACE_SYMBOL,
        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let part_id = s.project().unwrap().components().next().unwrap().id();
    s.apply(PLACE_UNIT, &json!({"component":part_id,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let (pin3_a, pin3_b, pin4_a, pin4_b) = {
        let project = s.project().unwrap();
        let symbols = project.symbols();
        let at = |sym: usize, num: &str| {
            let terminal = symbols[sym].terminals().into_iter().find(|t| t.number() == num).unwrap();
            project.terminal_position(terminal).unwrap()
        };
        (at(0, "3"), at(1, "3"), at(0, "4"), at(1, "4"))
    };
    s.apply(net_labels::ADD, &json!({"name":"LEFT","style":"local","x_nm":pin3_a.x_nm,"y_nm":pin3_a.y_nm,"expected_revision":s.revision()})).unwrap();
    s.apply(net_labels::ADD, &json!({"name":"RIGHT","style":"local","x_nm":pin3_b.x_nm,"y_nm":pin3_b.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    s.apply(net_labels::ADD, &json!({"name":"VCC","style":"global","x_nm":pin4_a.x_nm,"y_nm":pin4_a.y_nm,"expected_revision":s.revision()})).unwrap();
    s.apply(net_labels::ADD, &json!({"name":"BIAS","style":"local","x_nm":pin4_b.x_nm,"y_nm":pin4_b.y_nm,"expected_revision":s.revision()})).unwrap();

    let project = s.snapshot().unwrap();
    let sheet = project.sheet_target();
    let alpha = ChannelNaming { designators: DesignatorScheme::Suffix, label: ChannelLabel::Alpha, separator: "_".into() };
    let records = project.repeat_sheet_named(sheet, 2, Some(alpha.clone())).unwrap();
    let ch1_part = format!("component-{}", records.component_instances[0].id);
    let ch2_part = format!("component-{}", records.component_instances[1].id);
    let ch1_occ = records.sheet_occurrences.iter().find(|o| o.circuit_use == records.component_instances[0].circuit_use).unwrap().id;
    let ch2_occ = records.sheet_occurrences.iter().find(|o| o.circuit_use == records.component_instances[1].circuit_use).unwrap().id;

    s.set_erc_instances(Some(records.clone())).unwrap();
    let sync = s.execute(RUN, &json!({})).unwrap();
    let prepared = finish(s.prepare_erc(&json!({})).unwrap().compute());
    assert_eq!(prepared.reply(), sync, "sync and prepared ERC replies must match on named channels");

    let (report, _) = s.erc_report().unwrap();
    let mu = report.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, 4);
    let find =
        |part: &str, terminal: &str| mu.findings.iter().find(|f| f.parts.as_slice() == [part] && f.terminal.as_deref() == Some(terminal)).unwrap();
    let ch1_pin3 = find(&ch1_part, "3");
    let ch1_pin4 = find(&ch1_part, "4");
    let ch2_pin3 = find(&ch2_part, "3");
    let ch2_pin4 = find(&ch2_part, "4");
    assert_eq!(ch1_pin3.nets, ["LEFT", "RIGHT"]);
    assert_eq!(ch1_pin4.nets, ["BIAS", "VCC"]);
    assert_eq!(ch2_pin3.nets, ["LEFT_B", "RIGHT_B"]);
    assert_eq!(ch2_pin4.nets, ["BIAS_B", "VCC"]);
    assert!(ch1_pin3.appearances.iter().all(|at| at.occurrence == Some(ch1_occ)));
    assert!(ch2_pin3.appearances.iter().all(|at| at.occurrence == Some(ch2_occ)));

    // Waive channel 2's pin-3 conflict: probe uses active scope and retains channels across the waiver edit.
    let ch2_pin3_key = ch2_pin3.key.clone();
    s.apply(waivers::WAIVE, &json!({"finding":{"key":ch2_pin3_key},"reason":"Intentional channel-2 split","expected_revision":s.revision()}))
        .unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (after_waive, _) = s.erc_report().unwrap();
    let after_waive_mu = after_waive.multi_unit_consistency().unwrap();
    assert_eq!(after_waive_mu.total_findings, 3);
    assert!(
        after_waive_mu.findings.iter().any(|f| f.parts.as_slice() == [ch1_part.as_str()] && f.terminal.as_deref() == Some("3")),
        "waiving channel 2 must not hide channel 1"
    );
    assert_eq!(after_waive.waived.len(), 1);
    assert!(after_waive.stale_waivers.is_empty());
    let waivers::Finding::MultiUnitConsistency(ref waived_finding) = after_waive.waived[0].finding else {
        panic!("expected waived multi-unit finding");
    };
    assert_eq!(waived_finding.nets, ["LEFT_B", "RIGHT_B"]);

    // Renaming local nets on the same channel IDs stales the waiver as Changed.
    let numeric = ChannelNaming { designators: DesignatorScheme::Suffix, label: ChannelLabel::Numeric, separator: "_".into() };
    let renamed = s.project().unwrap().rename_channels(&records, Some(numeric)).unwrap().records;
    s.set_erc_instances(Some(renamed)).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (after_rename, _) = s.erc_report().unwrap();
    let after_rename_mu = after_rename.multi_unit_consistency().unwrap();
    assert_eq!(after_rename_mu.total_findings, 4);
    assert!(after_rename.waived.is_empty());
    assert_eq!(after_rename.stale_waivers.len(), 1);
    assert_eq!(after_rename.stale_waivers[0].status, waivers::Stale::Changed);
    assert!(after_rename_mu.findings.iter().any(|f| f.parts.as_slice() == [ch2_part.as_str()] && f.nets == ["LEFT_2", "RIGHT_2"]));

    // A fresh expansion that reuses the same numeric component IDs must NOT inherit the waiver.
    let fresh = s.project().unwrap().repeat_sheet_named(sheet, 2, Some(alpha)).unwrap();
    assert_eq!(fresh.component_instances[1].id, records.component_instances[1].id);
    assert_ne!(fresh.component_instances[1].circuit_use, records.component_instances[1].circuit_use);
    s.set_erc_instances(Some(fresh)).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (after_fresh, _) = s.erc_report().unwrap();
    assert_eq!(after_fresh.multi_unit_consistency().unwrap().total_findings, 4);
    assert!(after_fresh.waived.is_empty());
    assert_eq!(after_fresh.stale_waivers.len(), 1);
    assert_eq!(after_fresh.stale_waivers[0].status, waivers::Stale::Changed);

    // Restoring original records and removing the waiver retains the active channels and restores all 4 findings.
    s.set_erc_instances(Some(records)).unwrap();
    s.apply(waivers::REMOVE, &json!({"finding":{"key":ch2_pin3_key},"expected_revision":s.revision()})).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (after_remove, _) = s.erc_report().unwrap();
    assert_eq!(after_remove.multi_unit_consistency().unwrap().total_findings, 4);
    assert!(after_remove.waived.is_empty());
    assert!(after_remove.stale_waivers.is_empty());

    // An unrelated project edit invalidates the channel expansion back to native scope.
    s.apply("project.rename", &json!({"name":"Edited"})).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (native, _) = s.erc_report().unwrap();
    assert_eq!(native.multi_unit_consistency().unwrap().total_findings, 2);
    assert!(native.multi_unit_consistency().unwrap().findings.iter().all(|f| f.appearances.iter().all(|at| at.occurrence.is_none())));
}

#[test]
fn channel_reference_waivers_probe_retain_scope_and_reject_reused_numeric_ids() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let project = s.snapshot().unwrap();
    let sheet = project.sheet_target();

    let make_records = |project: &Project| {
        let mut records = project.repeat_sheet(sheet, 4).unwrap();
        records.component_instances[1].reference = "R?".into();
        records.component_instances[2].reference = "R?".into();
        records.component_instances[3].reference = "R1".into();
        records
    };
    let records = make_records(&project);
    let ch2_part = format!("component-{}", records.component_instances[1].id);
    let ch3_part = format!("component-{}", records.component_instances[2].id);
    let ch4_part = format!("component-{}", records.component_instances[3].id);

    s.set_erc_instances(Some(records.clone())).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (before, _) = s.erc_report().unwrap();
    let refs = before.reference_designators().unwrap();
    assert_eq!(refs.total_findings, 3);
    let dup_key = refs.findings.iter().find(|f| f.rule == references::DUPLICATE_REFERENCE).unwrap().key.clone();
    let ch2_key = refs.findings.iter().find(|f| f.parts.as_slice() == [ch2_part.as_str()]).unwrap().key.clone();
    let ch3_key = refs.findings.iter().find(|f| f.parts.as_slice() == [ch3_part.as_str()]).unwrap().key.clone();
    assert!(dup_key.contains(&ch4_part));

    // Waive channel 2's R? and the channel-1/channel-4 duplicate R1; channel 3 stays active.
    s.apply(waivers::WAIVE, &json!({"finding":{"key":ch2_key},"reason":"Channel 2 spare","expected_revision":s.revision()})).unwrap();
    s.apply(waivers::WAIVE, &json!({"finding":{"key":dup_key},"reason":"Shared channel reference","expected_revision":s.revision()})).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (after_waive, _) = s.erc_report().unwrap();
    let after_refs = after_waive.reference_designators().unwrap();
    assert_eq!(after_refs.total_findings, 1);
    assert_eq!(after_refs.findings[0].key, ch3_key);
    assert_eq!(after_waive.waived.len(), 2);
    assert!(after_waive.stale_waivers.is_empty());

    // A fresh expansion reusing the same numeric IDs must not inherit either waiver.
    let fresh = make_records(s.project().unwrap());
    assert_eq!(fresh.component_instances[1].id, records.component_instances[1].id);
    assert_ne!(fresh.component_instances[1].circuit_use, records.component_instances[1].circuit_use);
    s.set_erc_instances(Some(fresh)).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (after_fresh, _) = s.erc_report().unwrap();
    assert_eq!(after_fresh.reference_designators().unwrap().total_findings, 3);
    assert!(after_fresh.waived.is_empty());
    assert_eq!(after_fresh.stale_waivers.len(), 2);
    assert!(after_fresh.stale_waivers.iter().all(|stale| stale.status == waivers::Stale::Changed));

    // Removing the waivers retains the active channel scope and restores all 3 findings.
    s.set_erc_instances(Some(records)).unwrap();
    s.apply(waivers::REMOVE, &json!({"finding":{"key":ch2_key},"expected_revision":s.revision()})).unwrap();
    s.apply(waivers::REMOVE, &json!({"finding":{"key":dup_key},"expected_revision":s.revision()})).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (after_remove, _) = s.erc_report().unwrap();
    assert_eq!(after_remove.reference_designators().unwrap().total_findings, 3);
    assert!(after_remove.waived.is_empty());

    // Unrelated edits drop the channel expansion back to native scope.
    s.apply("project.rename", &json!({"name":"Native again"})).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.erc_report().unwrap().0.reference_designators().unwrap().total_findings, 0);
}
