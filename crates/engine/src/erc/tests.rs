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

/// The registry has a fixed rule order, with stable ids and titles, and a run reports the rules
/// in registry order with exact per-rule and overall totals.
#[test]
fn registry_order_is_fixed_and_runs_follow_it() {
    let ids = rules().iter().map(|rule| rule.id).collect::<Vec<_>>();
    assert_eq!(ids, ["no_connect", "differential_pair"]);
    assert_eq!(rules()[0].title, "No-connect and unconnected pins");
    assert_eq!(rules()[1].title, "Differential pairs");
    let s = stub();
    let report = run(s.project().unwrap(), s.revision());
    assert_eq!(report.rules.iter().map(|run| run.rule).collect::<Vec<_>>(), ids);
    assert_eq!(report.rules[0].title, rules()[0].title);
    assert_eq!(report.rules[0].total_findings, 2);
    assert!(!report.rules[0].truncated);
    assert_eq!(report.rules[1].title, rules()[1].title);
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
    let pair = Pair { id: Uuid::from_u128(9000), positive, negative, name: "USB".into(), state: PairState::Active {} };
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
    assert_eq!(ran["erc_report"]["rules"][1]["rule"], "differential_pair");
    assert_eq!(ran["erc_report"]["rules"][1]["total_findings"], 1);

    // Restoring USB_N through Undo clears the finding on the next run.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "stale");
    s.execute(RUN, &json!({})).unwrap();
    let (restored, _) = s.erc_report().unwrap();
    assert_eq!(restored.total_findings, 0);
    assert_eq!(restored.differential_pair().unwrap().total_findings, 0);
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
/// optionally carrying explicit `differential_polarity` terminal attributes.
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
        d_plus["differential_polarity"] = json!("positive");
        d_minus["differential_polarity"] = json!("negative");
    }
    let symbol = json!({
        "format": if mark_polarity { library::SYMBOL_FORMAT_V10 } else { library::SYMBOL_FORMAT },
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
fn declare_pair(s: &mut Session, id: u128, name: &str, positive_name: &str, negative_name: &str) -> Pair {
    let project = s.project().unwrap();
    let positive = net_id_named(project, positive_name);
    let negative = net_id_named(project, negative_name);
    let pair = Pair { id: Uuid::from_u128(id), positive, negative, name: name.into(), state: PairState::Active {} };
    let mut next = project.clone();
    let pairs = Arc::make_mut(&mut Arc::make_mut(&mut next.net_registry).pairs);
    pairs.push(Arc::new(pair.clone()));
    pairs.sort_by_key(|item| item.id);
    s.change(next).unwrap();
    pair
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
    for i in 0..library::MAX_TERMINALS {
        let id = (i + 1).to_string();
        let polarity = if i <= MAX_FINDINGS { "negative" } else { "positive" };
        terminals.push(json!({"id":id, "electrical_type":"bidirectional", "differential_polarity":polarity}));
        pins.push(json!({"terminal":id, "at_nm":[-5_080_000, 1_270_000]}));
    }
    symbol["terminals"] = json!(terminals);
    symbol["units"][0]["pins"] = json!(pins);
    *file = symbol.to_string();
    s.execute(LOAD_LIBRARY_SOURCE, &json!({"source":"usb-parts", "documents":docs})).unwrap();
    let (at, _) = place_usb_part(&mut s, true, 0, 0);
    for (name, x_nm) in [("USB_P", at.x_nm), ("USB_N", 25_400_000)] {
        s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()})).unwrap();
    }
    declare_pair(&mut s, 9104, "USB", "USB_P", "USB_N");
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
}

/// Done test: USB_P wired to a D- pin of a USB part reports one polarity-swapped error naming
/// both the net and the pin/part; incremental CheckJob matches sync run byte-for-byte; swapping
/// USB_P back to D+ clears the error.
#[test]
fn usb_p_wired_to_d_minus_reports_one_polarity_error_and_swapping_back_clears_it() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let (d_plus, d_minus) = place_usb_part(&mut s, true, 0, 0);
    let component = s.project().unwrap().symbols()[0].component_id();
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_P", "style": "local", "x_nm": d_minus.x_nm, "y_nm": d_minus.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name": "USB_N", "style": "local", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": s.revision()}))
        .unwrap();
    let pos_label = s.project().unwrap().net_labels()[0].object_id();
    let pair = declare_pair(&mut s, 9100, "USB", "USB_P", "USB_N");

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

    let dp = report.differential_pair().unwrap();
    assert_eq!(dp.project, before.id());
    assert_eq!(dp.revision, revision);
    assert_eq!(dp.total_pairs, 1);
    assert_eq!(dp.total_findings, 1);
    assert!(!dp.truncated);
    assert!(dp.findings.is_empty());
    assert_eq!(dp.polarity_findings.len(), 1);
    let finding = &dp.polarity_findings[0];
    assert_eq!(finding.key, format!("polarity_swapped/{}/positive/{component}/2", pair.id));
    assert_eq!(finding.rule, "polarity_swapped");
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.target.pair, pair.id);
    assert_eq!(finding.target.pair_name, "USB");
    assert_eq!(finding.target.net, pair.positive);
    assert_eq!(finding.target.net_name, "USB_P");
    assert_eq!(finding.target.net_polarity, MemberPolarity::Positive);
    assert_eq!(finding.target.part, component);
    assert_eq!(finding.target.part_reference, "U1");
    assert_eq!(finding.target.terminal, "2");
    assert_eq!(finding.target.pin_name.as_deref(), Some("D-"));
    assert_eq!(finding.target.pin_polarity, MemberPolarity::Negative);
    assert_eq!(finding.appearances.len(), 1);
    assert_eq!(finding.appearances[0].at, d_minus);
    assert_eq!(finding.message, "Differential pair USB polarity swapped: positive net USB_P connects to negative pin 2 (D-) of U1.");
    assert_eq!(ran["erc_report"]["rules"][1]["rule"], "differential_pair");
    assert_eq!(ran["erc_report"]["rules"][1]["total_findings"], 1);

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

/// Swapping both USB_P -> D- and USB_N -> D+ reports two errors in canonical polarity order;
/// swapping both back clears every finding.
#[test]
fn swapping_both_usb_pair_members_reports_both_polarity_errors_and_clears_when_restored() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let (d_plus, d_minus) = place_usb_part(&mut s, true, 0, 0);
    let component = s.project().unwrap().symbols()[0].component_id();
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
    let pair = declare_pair(&mut s, 9101, "USB", "USB_P", "USB_N");

    let report = run(s.project().unwrap(), s.revision());
    let dp = report.differential_pair().unwrap();
    assert_eq!(dp.total_findings, 2);
    assert_eq!(dp.polarity_findings.len(), 2);
    assert_eq!(dp.polarity_findings[0].key, format!("polarity_swapped/{}/positive/{component}/2", pair.id));
    assert_eq!(dp.polarity_findings[0].target.net_polarity, MemberPolarity::Positive);
    assert_eq!(dp.polarity_findings[0].target.pin_polarity, MemberPolarity::Negative);
    assert_eq!(dp.polarity_findings[1].key, format!("polarity_swapped/{}/negative/{component}/1", pair.id));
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
    assert_eq!(fixed.total_findings, 0);
    assert_eq!(fixed.differential_pair().unwrap().total_findings, 0);
}

/// Pin polarity never comes from pin names (`D+`/`D-`), and pair membership never comes from
/// net-name suffixes (`_P`/`_N`).
#[test]
fn pin_polarity_requires_explicit_attribute_and_explicit_pair_record() {
    // 1. Pins named D+ / D- without explicit differential_polarity produce no polarity finding.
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
    declare_pair(&mut unmarked, 9102, "USB", "USB_P", "USB_N");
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

/// Explicit terminal `differential_polarity` round-trips through project save/reopen, schematic
/// inspection, and symbol authoring export without altering unmarked symbols.
#[test]
fn differential_polarity_round_trips_through_project_save_and_authoring() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    place_usb_part(&mut s, true, 0, 0);
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let saved_symbol: Value = serde_json::from_slice(&docs["library/symbols/usb-parts/usb-port.r1.json"]).unwrap();
    assert_eq!(saved_symbol["format"], library::SYMBOL_FORMAT_V10);
    let reopened = decode_documents(&docs).unwrap();
    let pins = reopened.symbols()[0].unit_definition().pins();
    assert_eq!(pins[0].differential_polarity, Some(DifferentialPolarity::Positive));
    assert_eq!(pins[1].differential_polarity, Some(DifferentialPolarity::Negative));
    let inspected = reopened.inspect_schematic();
    assert_eq!(inspected["symbols"][0]["pins"][0]["differential_polarity"], "positive");
    assert_eq!(inspected["symbols"][0]["pins"][1]["differential_polarity"], "negative");

    let item = authoring::Item::from_symbol(&reopened.components().next().unwrap().definition).unwrap();
    let encoded = item.encode().unwrap();
    let mut draft: Value = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(draft["format"], "pcbcraft-library-item/13");
    draft["format"] = json!("pcbcraft-library-item/8");
    let error = authoring::Item::decode(draft.to_string().as_bytes()).unwrap_err();
    assert!(error.contains("`differential_polarity` requires pcbcraft-library-item/13"), "{error}");
    let decoded = authoring::Item::decode(&encoded).unwrap();
    let mut native = decoded.export_native().unwrap();
    assert_eq!(native["format"], library::SYMBOL_FORMAT_V10);
    let parsed = library::parse_symbol(&native.to_string()).unwrap();
    assert_eq!(parsed.pins()[0].differential_polarity, Some(DifferentialPolarity::Positive));
    assert_eq!(parsed.pins()[1].differential_polarity, Some(DifferentialPolarity::Negative));

    // The native schema permits omission, but not explicit null or an unknown enum value.
    for (invalid, expected) in [(Value::Null, "invalid type: null"), (json!("neutral"), "unknown variant `neutral`")] {
        native["terminals"][0]["differential_polarity"] = invalid;
        let error = library::parse_symbol(&native.to_string()).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
    native["terminals"][0].as_object_mut().unwrap().remove("differential_polarity");
    let unmarked = library::parse_symbol(&native.to_string()).unwrap();
    assert_eq!(unmarked.pins()[0].differential_polarity, None);
}

/// Polarity in a standalone source requires `pcbcraft-symbol/10` (versions 1-9 refuse it) even if
/// its only appearance is in an inactive unit, retains version-8 500 mm reach, and unmarked
/// editor exports retain their legacy formats without adding polarity fields.
#[test]
fn differential_polarity_requires_new_symbol_format_without_upgrading_unmarked_exports() {
    let docs = usb_library_documents(true);
    let mut source: Value = serde_json::from_str(&docs["symbols/usb-port.json"]).unwrap();
    for version in 1..=9 {
        source["format"] = json!(format!("pcbcraft-symbol/{version}"));
        let error = library::parse_symbol(&source.to_string()).unwrap_err();
        assert!(error.contains("`differential_polarity` requires pcbcraft-symbol/10"), "{error}");
    }
    source["format"] = json!(library::SYMBOL_FORMAT_V10);
    source["terminals"][0].as_object_mut().unwrap().remove("differential_polarity");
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
    assert_eq!(native["format"], library::SYMBOL_FORMAT_V10);
    assert_eq!(native["terminals"][1]["differential_polarity"], "negative");
    assert_eq!(native["units"][1]["pins"][0]["at_nm"], json!([250_000_000, 2]));

    // Each older editor mode still emits its original format and no polarity member.
    let docs = usb_library_documents(false);
    let mut unmarked: Value = serde_json::from_str(&docs["symbols/usb-port.json"]).unwrap();
    for (source_format, expected) in [
        (library::SYMBOL_FORMAT, library::SYMBOL_FORMAT_V5),
        (library::SYMBOL_FORMAT_V5, library::SYMBOL_FORMAT_V5),
        (library::SYMBOL_FORMAT_V6, library::SYMBOL_FORMAT_V6),
        (library::SYMBOL_FORMAT_V7, library::SYMBOL_FORMAT_V7),
        (library::SYMBOL_FORMAT_V8, library::SYMBOL_FORMAT_V8),
        (library::SYMBOL_FORMAT_V9, library::SYMBOL_FORMAT_V9),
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
    let component = s.project().unwrap().symbols()[0].component_id();
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "USB_P", "style": "local", "x_nm": d_minus.x_nm, "y_nm": d_minus.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name": "USB_N", "style": "local", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": s.revision()}))
        .unwrap();
    let neg_label = s.project().unwrap().net_labels()[1].object_id();
    let pair = declare_pair(&mut s, 9103, "USB", "USB_P", "USB_N");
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
    assert_eq!(dp.findings[0].key, format!("missing_negative_net/{}", pair.id));
    assert_eq!(dp.polarity_findings[0].key, format!("polarity_swapped/{}/positive/{component}/2", pair.id));
    assert!(dp.truncated);
    assert!(dp.findings.windows(2).all(|w| { (w[0].target.pair, w[0].target.missing_polarity) < (w[1].target.pair, w[1].target.missing_polarity) }));
}

/// Add a local net label named `name` and return its persistent net identity.
fn add_net(s: &mut Session, name: &str, x_nm: i64) -> Uuid {
    s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    net_id_named(s.project().unwrap(), name)
}

/// Done test: one net used by pairs A and B is one `net_in_multiple_pairs` error naming the net
/// and both pairs; the run is read-only and a project where each net has one pair is clean.
#[test]
fn one_net_in_pairs_a_and_b_reports_one_error() {
    let (mut s, usb, _, _) = usb_pair_fixture();
    let other = add_net(&mut s, "OTHER", 50_800_000);
    let a = Pair { id: Uuid::from_u128(9001), name: "A".into(), ..usb.clone() };
    let b = Pair { id: Uuid::from_u128(9002), positive: usb.positive, negative: other, name: "B".into(), state: PairState::Active {} };
    let mut project = s.project().unwrap().clone();
    Arc::make_mut(&mut project.net_registry).pairs = Arc::new(vec![Arc::new(a.clone()), Arc::new(b.clone())]);
    // Direct duplicate membership is rejected by the native registry. Check the rule on the
    // in-memory input; a valid-session path through a real topology edit is tested below.
    assert_eq!(project.net_registry.validate_pairs(), Err("A net may belong to at most one differential pair.".into()));
    let report = run(&project, s.revision());
    assert_eq!(report.total_findings, 1, "{report:?}");
    let dp = report.differential_pair().unwrap();
    assert_eq!((dp.total_findings, dp.truncated), (1, false));
    assert!(dp.findings.is_empty() && dp.polarity_findings.is_empty());
    let finding = &dp.shared_net_findings[0];
    assert_eq!(finding.rule, crate::erc::differential_pair::NET_IN_MULTIPLE_PAIRS);
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.key, format!("net_in_multiple_pairs/{}", usb.positive));
    assert_eq!(finding.net, usb.positive);
    assert_eq!(finding.net_name, "USB_P");
    assert_eq!(
        finding.pairs.iter().map(|m| (m.pair, m.pair_name.as_str(), m.polarity, m.member)).collect::<Vec<_>>(),
        [(a.id, "A", MemberPolarity::Positive, usb.positive), (b.id, "B", MemberPolarity::Positive, usb.positive),]
    );
    assert_eq!(finding.message, "Net USB_P belongs to more than one differential pair: A (positive) and B (positive).");
    assert_eq!(serde_json::to_value(&report).unwrap(), serde_json::to_value(run(&project, s.revision())).unwrap());

    // Each net in one pair: clean.
    let spare = add_net(&mut s, "SPARE", 76_200_000);
    let mut project = s.project().unwrap().clone();
    let b = Pair { positive: spare, ..b };
    Arc::make_mut(&mut project.net_registry).pairs = Arc::new(vec![Arc::new(a), Arc::new(b)]);
    assert_eq!(run(&project, s.revision()).differential_pair().unwrap().total_findings, 0);
}

/// A schematic edit merges two distinct pair members into a fresh net. ERC names the new net
/// once, preserves the two original member identities, matches incremental `CheckJob`
/// byte-for-byte, and leaves project state and history alone.
#[test]
fn a_member_merged_into_another_pairs_net_reports_the_shared_net() {
    let (mut s, usb, _, _) = usb_pair_fixture();
    let b_p = add_net(&mut s, "B_P", 50_800_000);
    let b_n = add_net(&mut s, "B_N", 76_200_000);
    let b = Pair { id: Uuid::from_u128(9100), positive: b_p, negative: b_n, name: "B".into(), state: PairState::Active {} };
    let mut project = s.project().unwrap().clone();
    let b_label = project.net_labels().iter().find(|label| label.name == "B_P").unwrap().object_id();
    Arc::make_mut(&mut Arc::make_mut(&mut project.net_registry).pairs).push(Arc::new(b.clone()));
    s.change(project).unwrap();
    assert_eq!(s.execute(RUN, &json!({})).unwrap()["erc_report"]["total_findings"], 0);

    s.apply(
        crate::net_labels::SET,
        &json!({"id":b_label,"name":"USB_P","style":"local","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let revision = s.revision();
    let registry = &before.net_registry;
    let State::Retired { reason: Retirement::Merged, successors, .. } = &registry.record(b_p).unwrap().state else {
        panic!("expected the label edit to merge both positive members");
    };
    let [merged] = successors.as_slice() else { panic!("a merge has one successor") };
    assert!(![usb.positive, b_p].contains(merged));

    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), ran);
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    let (report, _) = s.erc_report().unwrap();
    let mut job = s.prepare_erc_job(&json!({})).unwrap();
    let mut steps = 0usize;
    while !job.step(1) {
        steps += 1;
        assert!(steps < 64);
    }
    let job_report = job.take_report().unwrap();
    assert_eq!(serde_json::to_vec(&job_report).unwrap(), serde_json::to_vec(&*report).unwrap());
    let dp = report.differential_pair().unwrap();
    assert_eq!(dp.total_findings, 3, "{dp:?}");
    assert_eq!(dp.findings.len(), 2);
    assert!(dp.findings.iter().all(|finding| finding.rule == "missing_positive_net"));
    assert_eq!(dp.shared_net_findings.len(), 1);
    let finding = &dp.shared_net_findings[0];
    assert_eq!((finding.net, finding.net_name.as_str()), (*merged, "USB_P"));
    assert_eq!(finding.pairs.iter().map(|m| (m.pair, m.member)).collect::<Vec<_>>(), [(usb.id, usb.positive), (b.id, b_p)]);
    assert_eq!(ran["erc_report"]["rules"][1]["result"]["differential_pair_check"]["shared_net_findings"][0], json!(finding));

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "stale");
    assert_eq!(s.execute(RUN, &json!({})).unwrap()["erc_report"]["total_findings"], 0);
}

/// Edge cases for `net_in_multiple_pairs`:
/// - merging positive and negative of ONE pair does not emit a shared-net error;
/// - a multi-hop merge chain across three pairs (with one pair contributing both members)
///   reports one finding in canonical `(pair, polarity)` order;
/// - deleting the merged net clears the shared-net finding;
/// - cycles terminate cleanly without findings, and `Retirement::Resolution` follows its unique successor.
#[test]
fn shared_net_edge_cases_single_pair_multihop_removed_resolution_and_cycle() {
    // 1. Merging both members of just ONE pair must not produce a shared-net error.
    {
        let (mut s, _, _, neg_label) = usb_pair_fixture();
        s.apply(
            crate::net_labels::SET,
            &json!({"id":neg_label,"name":"USB_P","style":"local","x_nm":25_400_000,"y_nm":0,"expected_revision":s.revision()}),
        )
        .unwrap();
        let report = run(s.project().unwrap(), s.revision());
        let dp = report.differential_pair().unwrap();
        assert!(dp.shared_net_findings.is_empty(), "{dp:?}");
        assert_eq!(dp.findings.len(), 2);
        assert_eq!(dp.total_findings, 2);
    }

    // 2. Multi-hop merge chain + 3 distinct pairs (USB contributes both + and -).
    let (mut s, usb, _, usb_neg_label) = usb_pair_fixture();
    let b_p = add_net(&mut s, "B_P", 50_800_000);
    let b_n = add_net(&mut s, "B_N", 76_200_000);
    let c_p = add_net(&mut s, "C_P", 101_600_000);
    let c_n = add_net(&mut s, "C_N", 127_000_000);
    let b = Pair { id: Uuid::from_u128(9100), positive: b_p, negative: b_n, name: "B".into(), state: PairState::Active {} };
    let c = Pair { id: Uuid::from_u128(9200), positive: c_p, negative: c_n, name: "C".into(), state: PairState::Active {} };
    let mut project = s.project().unwrap().clone();
    let label_id = |name: &str| project.net_labels().iter().find(|label| label.name == name).unwrap().object_id();
    let b_p_label = label_id("B_P");
    let c_n_label = label_id("C_N");
    Arc::make_mut(&mut Arc::make_mut(&mut project.net_registry).pairs).extend([Arc::new(b.clone()), Arc::new(c.clone())]);
    s.change(project).unwrap();

    // Hop 1: B_P -> USB_P (merges USB_P + B_P -> M1).
    s.apply(
        crate::net_labels::SET,
        &json!({"id":b_p_label,"name":"USB_P","style":"local","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    // Hop 2: USB_N -> USB_P (merges M1 + USB_N -> M2; USB now contributes both + and -).
    s.apply(
        crate::net_labels::SET,
        &json!({"id":usb_neg_label,"name":"USB_P","style":"local","x_nm":25_400_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    // Hop 3: C_N -> USB_P (merges M2 + C_N -> M3).
    s.apply(
        crate::net_labels::SET,
        &json!({"id":c_n_label,"name":"USB_P","style":"local","x_nm":127_000_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();

    let live_usb_p = net_id_named(s.project().unwrap(), "USB_P");
    let dp = run(s.project().unwrap(), s.revision()).differential_pair().unwrap().clone();
    assert_eq!(dp.shared_net_findings.len(), 1, "{dp:?}");
    let finding = &dp.shared_net_findings[0];
    assert_eq!((finding.net, finding.net_name.as_str()), (live_usb_p, "USB_P"));
    assert_eq!(
        finding.pairs.iter().map(|m| (m.pair, m.pair_name.as_str(), m.polarity, m.member)).collect::<Vec<_>>(),
        [
            (usb.id, "USB", MemberPolarity::Positive, usb.positive),
            (usb.id, "USB", MemberPolarity::Negative, usb.negative),
            (b.id, "B", MemberPolarity::Positive, b_p),
            (c.id, "C", MemberPolarity::Negative, c_n),
        ]
    );
    assert_eq!(
        finding.message,
        "Net USB_P belongs to more than one differential pair: USB (positive), USB (negative), B (positive) and C (negative)."
    );

    // 3. Removing every label of the merged net retires it: no shared-net error for a dead net.
    let usb_p_labels: Vec<_> =
        s.project().unwrap().net_labels().iter().filter(|label| label.name == "USB_P").map(|label| label.object_id()).collect();
    for id in usb_p_labels {
        s.apply(crate::net_labels::DELETE, &json!({"id":id,"expected_revision":s.revision()})).unwrap();
    }
    let after_delete = run(s.project().unwrap(), s.revision());
    assert!(after_delete.differential_pair().unwrap().shared_net_findings.is_empty());

    // 4. Synthetic merge cycle terminates cleanly; Retirement::Resolution follows its unique successor.
    let (mut s2, pair_a, _, _) = usb_pair_fixture();
    let extra = add_net(&mut s2, "EXTRA", 50_800_000);
    let spare2 = add_net(&mut s2, "SPARE2", 76_200_000);
    let mut cyclic = s2.project().unwrap().clone();
    let template = cyclic.net_registry.record(pair_a.positive).unwrap().clone();
    let snapshot = crate::board::update::capture_source(&cyclic).unwrap();
    let cyc_x = Uuid::from_u128(99_001);
    let cyc_y = Uuid::from_u128(99_002);
    let res_branch = Uuid::from_u128(99_003);
    let reg = Arc::make_mut(&mut cyclic.net_registry);
    let records = Arc::make_mut(&mut reg.records);
    records.push(Record {
        id: cyc_x,
        state: State::Retired { snapshot: snapshot.clone(), reason: Retirement::Merged, successors: vec![cyc_y] },
        ..template.clone()
    });
    records.push(Record {
        id: cyc_y,
        state: State::Retired { snapshot: snapshot.clone(), reason: Retirement::Merged, successors: vec![cyc_x] },
        ..template.clone()
    });
    records.push(Record {
        id: res_branch,
        state: State::Retired { snapshot, reason: Retirement::Resolution, successors: vec![pair_a.positive] },
        ..template
    });
    records.sort_by_key(|record| record.id);
    let pair_cyc1 = Pair { id: Uuid::from_u128(9301), positive: cyc_x, negative: extra, name: "CYC1".into(), state: PairState::Active {} };
    let pair_cyc2 = Pair { id: Uuid::from_u128(9302), positive: cyc_y, negative: spare2, name: "CYC2".into(), state: PairState::Active {} };
    let pair_res = Pair { id: Uuid::from_u128(9303), positive: res_branch, negative: extra, name: "RES".into(), state: PairState::Active {} };
    Arc::make_mut(&mut cyclic.net_registry).pairs = Arc::new(vec![Arc::new(pair_cyc1), Arc::new(pair_cyc2)]);
    let cyc_dp = run(&cyclic, s2.revision()).differential_pair().unwrap().clone();
    assert!(cyc_dp.shared_net_findings.is_empty(), "{cyc_dp:?}");

    // Resolution continuation: pair_res.positive (retired_resolution -> pair_a.positive) shares pair_a.positive with pair_a.
    Arc::make_mut(&mut cyclic.net_registry).pairs = Arc::new(vec![Arc::new(pair_a.clone()), Arc::new(pair_res)]);
    let res_dp = run(&cyclic, s2.revision()).differential_pair().unwrap().clone();
    assert_eq!(res_dp.shared_net_findings.len(), 1, "{res_dp:?}");
    assert_eq!(res_dp.shared_net_findings[0].net, pair_a.positive);
    assert_eq!(
        res_dp.shared_net_findings[0].pairs.iter().map(|m| (m.pair_name.as_str(), m.member)).collect::<Vec<_>>(),
        [("USB", pair_a.positive), ("RES", res_branch)]
    );
}

/// Shared-net findings share the `MAX_FINDINGS` cap with missing-member findings, sort
/// canonically by net UUID, match incremental `CheckJob` byte-for-byte, and serialize to
/// identical bytes across runs.
#[test]
fn shared_net_findings_share_max_findings_bound_and_deterministic_order() {
    let (mut s, usb, _, neg_label) = usb_pair_fixture();
    let sh0 = add_net(&mut s, "SH_0", 50_800_000);
    let sh1 = add_net(&mut s, "SH_1", 76_200_000);
    let sh2 = add_net(&mut s, "SH_2", 101_600_000);
    let sh3 = add_net(&mut s, "SH_3", 127_000_000);
    // Retire usb.negative so we have a valid retired template record.
    s.apply(crate::net_labels::DELETE, &json!({"id":neg_label,"expected_revision":s.revision()})).unwrap();

    let mut next = s.project().unwrap().clone();
    let registry = Arc::make_mut(&mut next.net_registry);
    let retired_template = registry.record(usb.negative).unwrap().clone();
    let records = Arc::make_mut(&mut registry.records);
    let pairs = Arc::make_mut(&mut registry.pairs);
    pairs.clear();

    // 127 pairs with 2 retired members each => 254 missing-member findings.
    let retired_pair_count = (MAX_FINDINGS - 2) / 2;
    for index in 0..retired_pair_count {
        let positive = Uuid::from_u128(60_000 + (index * 2) as u128);
        let negative = Uuid::from_u128(60_001 + (index * 2) as u128);
        for (offset, id) in [(0, positive), (1, negative)] {
            records.push(Record { id, generated_number: Some(200 + (index * 2) as u32 + offset), ..retired_template.clone() });
        }
        pairs.push(Arc::new(Pair {
            id: Uuid::from_u128(80_000 + index as u128),
            positive,
            negative,
            name: format!("RET_{index:03}"),
            state: PairState::Active {},
        }));
    }
    // 4 shared positive nets plus shared negative `usb.positive` across 8 active pairs => 5 shared-net
    // findings; total = 254 + 5 = 259, so only 2 shared-net findings fit in the shared MAX_FINDINGS = 256 cap.
    let shared_nets = [sh0, sh1, sh2, sh3];
    for (index, &net) in shared_nets.iter().enumerate() {
        for dup in 0..2 {
            pairs.push(Arc::new(Pair {
                id: Uuid::from_u128(90_000 + (index * 2 + dup) as u128),
                positive: net,
                negative: usb.positive,
                name: format!("SH_{index}_{dup}"),
                state: PairState::Active {},
            }));
        }
    }
    records.sort_by_key(|record| record.id);
    pairs.sort_by_key(|pair| pair.id);

    let first = run(&next, s.revision());
    let second = run(&next, s.revision());
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    let dp = first.differential_pair().unwrap();
    assert_eq!(dp.findings.len(), MAX_FINDINGS - 2);
    assert_eq!(dp.shared_net_findings.len(), 2);
    assert_eq!(dp.findings.len() + dp.polarity_findings.len() + dp.shared_net_findings.len(), MAX_FINDINGS);
    assert_eq!(dp.total_findings, (MAX_FINDINGS - 2) + 5);
    assert!(dp.truncated);
    let mut expected_nets = [usb.positive, sh0, sh1, sh2, sh3];
    expected_nets.sort();
    assert_eq!(dp.shared_net_findings.iter().map(|f| f.net).collect::<Vec<_>>(), expected_nets[..2]);

    let mut job_session = Session::default();
    job_session.open_snapshot(Arc::new(next));
    let mut job = job_session.prepare_erc_job(&json!({})).unwrap();
    let mut steps = 0usize;
    while !job.step(32) {
        steps += 1;
        assert!(steps < 64);
    }
    let job_report = job.take_report().unwrap();
    let expected_job = run(job_session.project().unwrap(), job_session.revision());
    assert_eq!(serde_json::to_vec(&job_report).unwrap(), serde_json::to_vec(&expected_job).unwrap());
}

/// Full native-limit scale proof for shared-net merge chains: 2,048 pairs / 4,096 records where a
/// 2,047-hop merge chain converges onto one active net walks each node once (memoized O(P log R),
/// never O(P^2)), avoids linear interface scans, and matches bounded `CheckJob` stepping.
#[test]
fn shared_net_full_registry_merge_chain_and_check_job_avoid_nested_scans() {
    let (base, pair, _, _) = usb_pair_fixture();
    let mut full = base.project().unwrap().clone();
    let snapshot = crate::board::update::capture_source(&full).unwrap();
    let active_template = full.net_registry.record(pair.positive).unwrap().clone();
    let retired_template = full.net_registry.record(pair.negative).unwrap().clone();
    let registry = Arc::make_mut(&mut full.net_registry);
    let records = Arc::make_mut(&mut registry.records);
    records.clear();
    let mut pairs = Vec::with_capacity(crate::nets::MAX_PAIRS);
    for index in 0..crate::nets::MAX_PAIRS {
        let positive = Uuid::from_u128(300_000 + (index * 2) as u128);
        let negative = Uuid::from_u128(300_001 + (index * 2) as u128);
        let pos_state = if index == 0 {
            State::Active {}
        } else {
            let prev = Uuid::from_u128(300_000 + ((index - 1) * 2) as u128);
            State::Retired { snapshot: snapshot.clone(), reason: Retirement::Merged, successors: vec![prev] }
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
            id: Uuid::from_u128(400_000 + index as u128),
            positive,
            negative,
            name: format!("CHAIN_{index:04}"),
            state: PairState::Active {},
        }));
    }
    records.sort_by_key(|r| r.id);
    registry.pairs = Arc::new(pairs);
    full.net_registry.validate_pairs().unwrap();

    crate::schematic::wiring::reset_linear_interface_visits();
    crate::nets::reset_record_lookup_comparisons();
    let started = std::time::Instant::now();
    let sync_report = run(&full, 9);
    eprintln!("ERC_TIMING shared_chain_2048_pairs_4096_records_ms={:.3}", started.elapsed().as_secs_f64() * 1e3);
    assert_eq!(crate::schematic::wiring::linear_interface_visits(), 0);
    let comparisons = crate::nets::record_lookup_comparisons();
    // Memoized chain walk + binary search: <= ~6,145 lookups * 13 comparisons (~80k), vs >25M unmemoized.
    assert!(comparisons > 0 && comparisons <= 100_000, "expected memoized O(P log R) lookups, got {comparisons}");
    let dp = sync_report.differential_pair().unwrap();
    assert_eq!(dp.total_pairs, crate::nets::MAX_PAIRS);
    // 2,047 retired positives + 2,048 retired negatives + 1 shared-net finding = 4,096.
    assert_eq!(dp.total_findings, crate::nets::MAX_PAIRS * 2);
    assert_eq!(dp.findings.len(), MAX_FINDINGS);
    assert!(dp.truncated);

    // Bounded CheckJob stepping matches `erc::run` byte-for-byte with zero linear interface scans.
    let mut job_session = Session::default();
    job_session.open_snapshot(Arc::new(full));
    crate::schematic::wiring::reset_linear_interface_visits();
    let mut job = job_session.prepare_erc_job(&json!({})).unwrap();
    let mut steps = 0usize;
    let mut longest = std::time::Duration::ZERO;
    loop {
        let step_start = std::time::Instant::now();
        let finished = job.step(64);
        longest = longest.max(step_start.elapsed());
        if finished {
            break;
        }
        steps += 1;
        assert!(steps < 256);
    }
    eprintln!("ERC_TIMING shared_chain_job_longest_step_ms={:.3} steps={steps}", longest.as_secs_f64() * 1e3);
    assert_eq!(crate::schematic::wiring::linear_interface_visits(), 0);
    let job_report = job.take_report().unwrap();
    let expected = run(job_session.project().unwrap(), job_session.revision());
    assert_eq!(serde_json::to_vec(&job_report).unwrap(), serde_json::to_vec(&expected).unwrap());
}

/// Cold longest-chain-first regression test: when canonical pair-ID order visits the head of a
/// full-registry continuation chain FIRST (cache cold), each `CheckJob::step(1)` call still does
/// bounded work (at most 2 binary searches over `MAX_RECORDS = 4,096` => `<= 26` comparisons,
/// yielding on every continuation hop and cache-backfill write), preserves memoized O(P log R)
/// total lookups, and matches synchronous `erc::run` byte-for-byte.
#[test]
fn shared_net_cold_reverse_chain_bounds_work_per_step_unit() {
    // 1. Reverse-ordered 2,048-pair / 4,096-record chain: pair 0 starts cold 2,047 hops away.
    {
        let (base, pair, _, _) = usb_pair_fixture();
        let mut full = base.project().unwrap().clone();
        let snapshot = crate::board::update::capture_source(&full).unwrap();
        let active_template = full.net_registry.record(pair.positive).unwrap().clone();
        let retired_template = full.net_registry.record(pair.negative).unwrap().clone();
        let registry = Arc::make_mut(&mut full.net_registry);
        let records = Arc::make_mut(&mut registry.records);
        records.clear();
        let mut pairs = Vec::with_capacity(crate::nets::MAX_PAIRS);
        for index in 0..crate::nets::MAX_PAIRS {
            let positive = Uuid::from_u128(310_000 + (index * 2) as u128);
            let negative = Uuid::from_u128(310_001 + (index * 2) as u128);
            let pos_state = if index == 0 {
                State::Active {}
            } else {
                let prev = Uuid::from_u128(310_000 + ((index - 1) * 2) as u128);
                State::Retired { snapshot: snapshot.clone(), reason: Retirement::Merged, successors: vec![prev] }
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
            // Assign pair IDs in reverse so the 2,047-hop cold head is visited first.
            pairs.push(Arc::new(Pair {
                id: Uuid::from_u128(410_000 + (crate::nets::MAX_PAIRS - 1 - index) as u128),
                positive,
                negative,
                name: format!("REV_{index:04}"),
                state: PairState::Active {},
            }));
        }
        records.sort_by_key(|r| r.id);
        pairs.sort_by_key(|p| p.id);
        registry.pairs = Arc::new(pairs);
        full.net_registry.validate_pairs().unwrap();

        let mut job_session = Session::default();
        job_session.open_snapshot(Arc::new(full));
        crate::schematic::wiring::reset_linear_interface_visits();
        let mut job = job_session.prepare_erc_job(&json!({})).unwrap();
        let mut phase2_steps = 0usize;
        let mut max_step_comparisons = 0usize;
        let mut total_phase2_comparisons = 0usize;
        loop {
            let in_phase2 = job.progress().stage == "Checking differential pairs";
            crate::nets::reset_record_lookup_comparisons();
            let finished = job.step(1);
            let comparisons = crate::nets::record_lookup_comparisons();
            if in_phase2 {
                phase2_steps += 1;
                max_step_comparisons = max_step_comparisons.max(comparisons);
                total_phase2_comparisons += comparisons;
                assert!(comparisons <= 26, "step {phase2_steps} exceeded 2 binary searches over 4,096 records: {comparisons}");
            }
            if finished {
                break;
            }
            assert!(phase2_steps < 16_384, "job did not terminate within bounded phase-2 steps");
        }
        assert_eq!(crate::schematic::wiring::linear_interface_visits(), 0);
        // Walking 2,047 hops + backfilling 2,048 cached entries across individual step(1) calls.
        assert!(phase2_steps >= 2 * crate::nets::MAX_PAIRS, "expected cold walk + backfill to yield per step, got {phase2_steps}");
        assert!(max_step_comparisons > 0 && max_step_comparisons <= 26, "unexpected max comparisons: {max_step_comparisons}");
        assert!(total_phase2_comparisons > 0 && total_phase2_comparisons <= 100_000, "expected memoized O(P log R), got {total_phase2_comparisons}");
        let job_report = job.take_report().unwrap();
        let expected = run(job_session.project().unwrap(), job_session.revision());
        assert_eq!(serde_json::to_vec(&job_report).unwrap(), serde_json::to_vec(&expected).unwrap());
        let dp = job_report.differential_pair().unwrap();
        assert_eq!(dp.total_pairs, crate::nets::MAX_PAIRS);
        assert_eq!(dp.total_findings, crate::nets::MAX_PAIRS * 2);
    }

    // 2. Full-MAX_RECORDS (4,093-hop) cold chain between 2 pairs so the shared-net finding is
    //    retained (not truncated) and verified in canonical `(pair, polarity)` order.
    {
        let (mut s, usb, _, _) = usb_pair_fixture();
        let b_n = add_net(&mut s, "B_N", 50_800_000);
        let mut full = s.project().unwrap().clone();
        let snapshot = crate::board::update::capture_source(&full).unwrap();
        let retired_template = full.net_registry.record(usb.positive).unwrap().clone();
        let chain_hops = crate::nets::MAX_RECORDS - full.net_registry.records.len();
        let registry = Arc::make_mut(&mut full.net_registry);
        let records = Arc::make_mut(&mut registry.records);
        let mut prev = usb.positive;
        for hop in 0..chain_hops {
            let id = Uuid::from_u128(500_000 + hop as u128);
            records.push(Record {
                id,
                generated_number: Some(100 + hop as u32),
                state: State::Retired { snapshot: snapshot.clone(), reason: Retirement::Merged, successors: vec![prev] },
                ..retired_template.clone()
            });
            prev = id;
        }
        let head = prev;
        records.sort_by_key(|r| r.id);
        assert_eq!(records.len(), crate::nets::MAX_RECORDS);
        let pair_a = Pair { id: Uuid::from_u128(9001), positive: head, negative: usb.negative, name: "A".into(), state: PairState::Active {} };
        let pair_b = Pair { id: Uuid::from_u128(9002), positive: usb.positive, negative: b_n, name: "B".into(), state: PairState::Active {} };
        registry.pairs = Arc::new(vec![Arc::new(pair_a.clone()), Arc::new(pair_b.clone())]);
        full.net_registry.validate_pairs().unwrap();

        let mut job_session = Session::default();
        job_session.open_snapshot(Arc::new(full));
        let mut job = job_session.prepare_erc_job(&json!({})).unwrap();
        let mut phase2_steps = 0usize;
        let mut max_step_comparisons = 0usize;
        loop {
            let in_phase2 = job.progress().stage == "Checking differential pairs";
            crate::nets::reset_record_lookup_comparisons();
            let finished = job.step(1);
            let comparisons = crate::nets::record_lookup_comparisons();
            if in_phase2 {
                phase2_steps += 1;
                max_step_comparisons = max_step_comparisons.max(comparisons);
                assert!(comparisons <= 26, "step {phase2_steps} exceeded 2 binary searches over 4,096 records: {comparisons}");
            }
            if finished {
                break;
            }
            assert!(phase2_steps < 16_384, "job did not terminate within bounded phase-2 steps");
        }
        assert!(phase2_steps >= 2 * chain_hops, "expected 4,093-hop walk + backfill to yield per step, got {phase2_steps}");
        assert!(max_step_comparisons > 0 && max_step_comparisons <= 26);
        let job_report = job.take_report().unwrap();
        let expected = run(job_session.project().unwrap(), job_session.revision());
        assert_eq!(serde_json::to_vec(&job_report).unwrap(), serde_json::to_vec(&expected).unwrap());
        let dp = job_report.differential_pair().unwrap();
        assert_eq!(dp.findings.len(), 1);
        assert_eq!(dp.shared_net_findings.len(), 1);
        let shared = &dp.shared_net_findings[0];
        assert_eq!((shared.net, shared.net_name.as_str()), (usb.positive, "USB_P"));
        assert_eq!(
            shared.pairs.iter().map(|m| (m.pair, m.pair_name.as_str(), m.polarity, m.member)).collect::<Vec<_>>(),
            [(pair_a.id, "A", MemberPolarity::Positive, head), (pair_b.id, "B", MemberPolarity::Positive, usb.positive)]
        );
    }
}

/// Regression test: when pair A's retired `positive` (`RetiredMerged` or `RetiredResolution`)
/// continues to pair A's own active `negative` while pair B also uses that net, canonical
/// `(pair.id, polarity)` order (`A (positive), A (negative) and B (positive)`) is preserved in
/// both `SharedNetFinding.pairs` and `SharedNetFinding.message` for sync and incremental ERC.
#[test]
fn shared_net_retired_positive_continuing_to_own_active_negative_preserves_canonical_order() {
    for reason in [Retirement::Merged, Retirement::Resolution] {
        let (mut s, usb, _, _) = usb_pair_fixture();
        let b_n = add_net(&mut s, "B_N", 50_800_000);
        let mut project = s.project().unwrap().clone();
        let snapshot = crate::board::update::capture_source(&project).unwrap();
        let template = project.net_registry.record(usb.positive).unwrap().clone();
        let a_pos = Uuid::from_u128(99_101);
        let b_pos = Uuid::from_u128(99_102);
        let registry = Arc::make_mut(&mut project.net_registry);
        let records = Arc::make_mut(&mut registry.records);
        for (index, id) in [(0u32, a_pos), (1u32, b_pos)] {
            records.push(Record {
                id,
                generated_number: Some(100 + index),
                state: State::Retired { snapshot: snapshot.clone(), reason, successors: vec![usb.negative] },
                ..template.clone()
            });
        }
        records.sort_by_key(|record| record.id);
        let pair_a = Pair { id: Uuid::from_u128(9401), positive: a_pos, negative: usb.negative, name: "A".into(), state: PairState::Active {} };
        let pair_b = Pair { id: Uuid::from_u128(9402), positive: b_pos, negative: b_n, name: "B".into(), state: PairState::Active {} };
        registry.pairs = Arc::new(vec![Arc::new(pair_a.clone()), Arc::new(pair_b.clone())]);
        project.net_registry.validate_pairs().unwrap();

        let mut job_session = Session::default();
        job_session.open_snapshot(Arc::new(project));
        let mut job = job_session.prepare_erc_job(&json!({})).unwrap();
        let mut steps = 0usize;
        while !job.step(1) {
            steps += 1;
            assert!(steps < 64);
        }
        let job_report = job.take_report().unwrap();
        let sync_report = run(job_session.project().unwrap(), job_session.revision());
        assert_eq!(serde_json::to_vec(&job_report).unwrap(), serde_json::to_vec(&sync_report).unwrap());

        let dp = sync_report.differential_pair().unwrap();
        assert_eq!(dp.findings.len(), 2);
        assert_eq!(dp.shared_net_findings.len(), 1, "{dp:?}");
        let finding = &dp.shared_net_findings[0];
        assert_eq!((finding.net, finding.net_name.as_str()), (usb.negative, "USB_N"));
        assert_eq!(
            finding.pairs.iter().map(|m| (m.pair, m.pair_name.as_str(), m.polarity, m.member)).collect::<Vec<_>>(),
            [
                (pair_a.id, "A", MemberPolarity::Positive, a_pos),
                (pair_a.id, "A", MemberPolarity::Negative, usb.negative),
                (pair_b.id, "B", MemberPolarity::Positive, b_pos),
            ]
        );
        assert_eq!(finding.message, "Net USB_N belongs to more than one differential pair: A (positive), A (negative) and B (positive).");
    }
}
