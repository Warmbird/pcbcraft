use super::*;
use crate::{DRAW_WIRE, PLACE_SYMBOL, PLACE_UNIT, SET_SYMBOL_FIELDS, no_connect::CHECK, persistence::encode_documents};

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
        ["no_connect", "bus", "hierarchy_pairing", "undriven_input", "multiply_driven", "pin_conflict", "voltage_rating", "reference_designators"]
    );
    assert_eq!(rules()[0].title, "No-connect and unconnected pins");
    assert_eq!(rules()[1].title, "Bus names and entries");
    assert_eq!(rules()[2].title, "Unmatched hierarchical labels");
    assert_eq!(rules()[5].title, "Pin-type and interface conflicts");
    assert_eq!(rules()[6].title, "Voltage ratings");
    assert_eq!(rules()[7].title, "Duplicate and unannotated references");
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
                sheet,
                symbol: first_sym.id(),
                unit: first_sym.unit_id().to_owned(),
                at: first_sym.position,
            },
            references::Appearance {
                part: second_sym.component_id(),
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
    let rule_run = &report.rules[7];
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

/// Measure cold and warm batched ERC timings across 1,024 labeled symbols (one shared name and
/// 1,024 separate nets) and 4,096 symbols, printing total time and the longest single batch.
#[test]
fn erc_large_schematic_scale_timings() {
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
        time::Instant,
    };

    let measure = |label: &str, session: &Session| {
        let input = session.prepare_erc(&json!({})).unwrap();
        let mut fut = std::pin::pin!(input.compute());
        let mut cx = Context::from_waker(Waker::noop());
        let mut batches_us = Vec::new();
        let start = Instant::now();
        let prepared = loop {
            let t0 = Instant::now();
            let poll = fut.as_mut().poll(&mut cx);
            batches_us.push(t0.elapsed().as_micros());
            if let Poll::Ready(prepared) = poll {
                break prepared;
            }
        };
        let total_ms = start.elapsed().as_secs_f64() * 1000.0;
        let max_batch_ms = batches_us.iter().copied().max().unwrap_or(0) as f64 / 1000.0;
        batches_us.sort_unstable();
        let p95_idx = ((batches_us.len().saturating_sub(1)) * 95) / 100;
        let p95_batch_ms = batches_us.get(p95_idx).copied().unwrap_or(0) as f64 / 1000.0;
        eprintln!(
            "M6_ERC_BENCH case={label} total_ms={total_ms:.3} batches={} max_batch_ms={max_batch_ms:.3} p95_batch_ms={p95_batch_ms:.3} findings={}",
            batches_us.len(),
            prepared.report.total_findings,
        );
        (prepared, batches_us.len())
    };

    let labeled = scaled_labeled_project(4, 1, true, false);
    assert_eq!(labeled.project().unwrap().components().count(), 1024);
    assert!(labeled.project().unwrap().named_graph.get().is_none());
    let (cold_1k, cold_1k_batches) = measure("1024_labeled_4sheets_cold", &labeled);
    assert!(cold_1k_batches > 10);
    // Warm the project's named_graph cache and measure warm batched ERC.
    let _ = labeled.project().unwrap().borrowed_electrical_connectivity();
    let (warm_1k, warm_1k_batches) = measure("1024_labeled_4sheets_warm", &labeled);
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
    let (cold_distinct, cold_distinct_batches) = measure("1024_labels_1024_nets_4sheets_cold", &distinct);
    assert!(cold_distinct_batches > 10);
    let _ = distinct.project().unwrap().borrowed_electrical_connectivity();
    let (warm_distinct, _) = measure("1024_labels_1024_nets_4sheets_warm", &distinct);
    assert_eq!(serde_json::to_value(&cold_distinct.report).unwrap(), serde_json::to_value(&warm_distinct.report).unwrap());

    let large = scaled_labeled_project(4, 4, false, false);
    assert_eq!(large.project().unwrap().components().count(), 4096);
    assert!(large.project().unwrap().named_graph.get().is_none());
    let (cold_4k, cold_4k_batches) = measure("4096_symbols_4sheets_cold", &large);
    assert!(cold_4k_batches > 10);
    let _ = large.project().unwrap().borrowed_electrical_connectivity();
    let (warm_4k, warm_4k_batches) = measure("4096_symbols_4sheets_warm", &large);
    assert!(warm_4k_batches > 10);
    assert_eq!(serde_json::to_value(&cold_4k.report).unwrap(), serde_json::to_value(&warm_4k.report).unwrap());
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
