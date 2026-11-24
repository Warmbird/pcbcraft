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

/// The registry holds its rules in a fixed order with stable ids and titles, and a run
/// reports every rule in registry order with exact per-rule and overall totals.
#[test]
fn registry_order_is_fixed_and_runs_follow_it() {
    let ids = rules().iter().map(|rule| rule.id).collect::<Vec<_>>();
    assert_eq!(ids, ["no_connect", "reference_designators", "multi_unit_consistency", "unit_placement", "parameters"]);
    assert_eq!(rules()[0].title, "No-connect and unconnected pins");
    assert_eq!(rules()[1].title, "Duplicate and unannotated references");
    assert_eq!(rules()[2].title, "Multi-unit consistency");
    assert_eq!(rules()[3].title, "Unit placement");
    assert_eq!(rules()[4].title, "Parameter types and references");
    let s = stub();
    let report = run(s.project().unwrap(), s.revision());
    assert_eq!(report.rules.iter().map(|run| run.rule).collect::<Vec<_>>(), ids);
    assert_eq!(report.rules[0].title, rules()[0].title);
    assert_eq!(report.rules[1].title, rules()[1].title);
    assert_eq!(report.rules[2].title, rules()[2].title);
    assert_eq!(report.rules[3].title, rules()[3].title);
    assert_eq!(report.rules[4].title, rules()[4].title);
    assert_eq!(report.rules[0].total_findings, 2);
    assert!(!report.rules[0].truncated);
    assert_eq!(report.rules[1].total_findings, 0);
    assert!(!report.rules[1].truncated);
    assert_eq!(report.rules[2].total_findings, 0);
    assert!(!report.rules[2].truncated);
    assert_eq!(report.rules[3].total_findings, 0);
    assert!(!report.rules[3].truncated);
    assert_eq!(report.rules[4].total_findings, 0);
    assert!(!report.rules[4].truncated);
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
}

/// Closing drops the kept report; a new project starts with no ERC run.
#[test]
fn close_project_discards_erc_report_before_new_project() {
    let mut s = stub();
    s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.erc_report().unwrap().1, Status::Current);

    s.close_project();
    assert!(s.erc.is_none(), "close must drop the stored report, not just hide it");

    s.apply("project.new", &json!({})).unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));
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
    let rule_run = &report.rules[1];
    assert_eq!(rule_run.rule, REFERENCE_DESIGNATORS.id);
    assert_eq!(rule_run.total_findings, count);
    assert!(rule_run.truncated);
    let refs = report.reference_designators().unwrap();
    assert_eq!(refs.total_findings, count);
    assert_eq!(refs.findings.len(), references::MAX_FINDINGS);
    assert!(refs.truncated);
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
    let rule_run = &report.rules[2];
    assert_eq!(rule_run.rule, MULTI_UNIT_CONSISTENCY.id);
    assert_eq!(rule_run.total_findings, count);
    assert!(rule_run.truncated);
    let mu = report.multi_unit_consistency().unwrap();
    assert_eq!(mu.total_findings, count);
    assert_eq!(mu.findings.len(), multi_unit::MAX_FINDINGS);
    assert!(mu.truncated);
}
