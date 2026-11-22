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

/// The registry holds its rules in a fixed order with stable ids and titles, and a run
/// reports every rule in registry order with exact per-rule and overall totals.
#[test]
fn registry_order_is_fixed_and_runs_follow_it() {
    let ids = rules().iter().map(|rule| rule.id).collect::<Vec<_>>();
    assert_eq!(ids, ["no_connect", "reference_designators"]);
    assert_eq!(rules()[0].title, "No-connect and unconnected pins");
    assert_eq!(rules()[1].title, "Duplicate and unannotated references");
    let s = stub();
    let report = run(s.project().unwrap(), s.revision());
    assert_eq!(report.rules.iter().map(|run| run.rule).collect::<Vec<_>>(), ids);
    assert_eq!(report.rules[0].title, rules()[0].title);
    assert_eq!(report.rules[1].title, rules()[1].title);
    assert_eq!(report.rules[0].total_findings, 2);
    assert!(!report.rules[0].truncated);
    assert_eq!(report.rules[1].total_findings, 0);
    assert!(!report.rules[1].truncated);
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
