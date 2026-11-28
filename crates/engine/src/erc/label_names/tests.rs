use super::*;
use crate::{
    PLACE_RESISTOR, PLACE_SYMBOL, Session, SheetTarget,
    erc::{self, RUN},
    net_labels::ADD,
    schematic::GRID_NM as G,
    sheets::CREATE_SHEET,
};
use serde_json::{Value, json};

/// Exercise catalog validation and revision checks for every fixture edit.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// A new in-memory project with a second sheet, built through the shared command path.
fn session() -> (Session, SheetTarget, SheetTarget) {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    apply(&mut s, CREATE_SHEET, json!({"name":"Second"}));
    let sheets = s.project().unwrap().sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    (s, sheets[0], sheets[1])
}

/// Place a text label on `sheet` and return its identity.
fn label(s: &mut Session, sheet: SheetTarget, name: &str, style: &str, x: i64) -> String {
    apply(s, ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":x,"y_nm":0}));
    s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().object_id()
}

/// The names a finding lists, in order.
fn names(finding: &Finding) -> Vec<&str> {
    finding.names.iter().map(|name| name.name.as_str()).collect()
}

/// The done test: labels CLK and clk give one case-only warning; a local EN and a global EN
/// on different sheets give one local/global warning. Each lists both labels and their sheets.
#[test]
fn case_only_and_local_global_names_give_one_warning_each() {
    let (mut s, main, _) = session();
    let upper = label(&mut s, main, "CLK", "local", 0);
    let lower = label(&mut s, main, "clk", "local", 10 * G);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.total_findings, 1);
    let case = &report.findings[0];
    assert_eq!((case.rule, case.severity, case.key.as_str()), (CASE_ONLY, "warning", "case_only_names/clk"));
    assert_eq!(names(case), ["CLK", "clk"]);
    assert_eq!(case.names.iter().map(|name| name.placements[0].object.as_str()).collect::<Vec<_>>(), [upper.as_str(), lower.as_str()]);

    let (mut s, main, second) = session();
    let local = label(&mut s, main, "EN", "local", 0);
    let global = label(&mut s, second, "EN", "global", 0);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.total_findings, 1);
    let both = &report.findings[0];
    assert_eq!((both.rule, both.severity, both.key.as_str()), (LOCAL_GLOBAL, "warning", "local_global_same_name/EN"));
    assert_eq!(names(both), ["EN"]);
    let placed = both.names[0].placements.iter().map(|at| (at.source, at.sheet, at.object.as_str())).collect::<Vec<_>>();
    assert_eq!(placed, [(Source::Local, main, local.as_str()), (Source::Global, second, global.as_str())]);
    assert!(!report.truncated);
}

/// Repeated exact names, and names that differ by more than case, are not reported.
#[test]
fn matching_and_different_names_are_not_reported() {
    let (mut s, main, second) = session();
    label(&mut s, main, "CLK", "local", 0);
    label(&mut s, main, "CLK", "local", 10 * G);
    label(&mut s, second, "CLK", "local", 0);
    label(&mut s, main, "RESET", "global", 20 * G);
    label(&mut s, second, "RESET", "global", 10 * G);
    label(&mut s, main, "CLK2", "local", 30 * G);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.total_findings, 0);
    assert!(report.findings.is_empty());
}

/// Three spellings of one name are one case-only finding listing all three, and a power
/// symbol's Value takes part: GND and a label gnd are reported, the power placement named.
#[test]
fn every_spelling_and_power_names_join_one_case_only_finding() {
    let (mut s, main, _) = session();
    for (index, name) in ["Clk", "clk", "CLK"].into_iter().enumerate() {
        label(&mut s, main, name, "local", i64::try_from(index).unwrap() * 10 * G);
    }
    apply(&mut s, PLACE_RESISTOR, json!({"sheet":main.id(),"x_nm":0,"y_nm":20 * G}));
    let pin = s.project().unwrap().for_sheet(main).unwrap().symbols().last().unwrap().terminals()[0];
    let at = s.project().unwrap().for_sheet(main).unwrap().terminal_position(pin).unwrap();
    let definition = s.libraries().latest_symbol("power", "gnd").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"sheet":main.id(),"library":"power","definition":"gnd","definition_revision":definition.revision(),"definition_digest":digest,"x_nm":at.x_nm,"y_nm":at.y_nm}),
    );
    label(&mut s, main, "gnd", "local", 40 * G);
    label(&mut s, main, "GND", "local", 50 * G);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.findings.iter().map(|finding| finding.key.as_str()).collect::<Vec<_>>(), ["case_only_names/clk", "case_only_names/gnd"]);
    assert_eq!(names(&report.findings[0]), ["CLK", "Clk", "clk"]);
    assert_eq!(report.findings[0].total_names, 3);
    let gnd = &report.findings[1];
    assert_eq!(names(gnd), ["GND", "gnd"]);
    let power = &gnd.names[0].placements[1];
    assert_eq!(gnd.names[0].placements[0].source, Source::Local);
    assert_eq!(power.source, Source::Power);
    assert_eq!(power.at, at);
}

/// One local/global finding per name, however many sheets use it: two local EN labels on
/// two sheets and one global EN give one finding listing all three placements.
#[test]
fn one_local_global_finding_per_name_across_sheets() {
    let (mut s, main, second) = session();
    label(&mut s, main, "EN", "local", 0);
    label(&mut s, second, "EN", "local", 0);
    label(&mut s, second, "EN", "global", 10 * G);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.total_findings, 1);
    let placements = &report.findings[0].names[0];
    assert_eq!(placements.total_placements, 3);
    let sources = placements.placements.iter().map(|at| at.source).collect::<Vec<_>>();
    assert_eq!(sources, [Source::Local, Source::Local, Source::Global]);
}

/// The report retains sixteen placements at the boundary, then reports a precise omitted count.
#[test]
fn erc_reports_the_placement_limit_and_preserves_total() {
    let (mut s, main, second) = session();
    label(&mut s, second, "EN", "global", 0);
    for x in 0..15 {
        label(&mut s, main, "EN", "local", x * 10 * G);
    }
    for total in [16, 17] {
        if total == 17 {
            label(&mut s, main, "EN", "local", 150 * G);
        }
        let ran = s.execute(RUN, &json!({})).unwrap();
        let report = &ran["erc_report"]["rules"][2]["result"]["label_names"];
        assert_eq!(report["truncated"], total > 16);
        assert_eq!(report["total_findings"], 1);
        let usage = &report["findings"][0]["names"][0];
        assert_eq!(usage["total_placements"], total);
        assert_eq!(usage["placements"].as_array().unwrap().len(), 16);
    }
}

/// The ERC run carries the rule third, with the same findings as the direct check, and a run
/// edits nothing: the revision and every net's names stay as they were.
#[test]
fn the_erc_run_reports_label_names_without_editing() {
    let (mut s, main, second) = session();
    label(&mut s, main, "CLK", "local", 0);
    label(&mut s, second, "clk", "global", 0);
    let revision = s.revision();
    let nets = |s: &Session| {
        let graph = s.project().unwrap().connectivity();
        (0..graph.nets.len()).map(|index| graph.net_names(index).to_vec()).collect::<Vec<_>>()
    };
    let before = nets(&s);
    let ran = s.execute(RUN, &json!({})).unwrap();
    let rules = ran["erc_report"]["rules"].as_array().unwrap();
    assert_eq!(rules[2]["rule"], erc::LABEL_NAMES.id);
    assert_eq!(rules[2]["title"], "Label name conflicts");
    assert_eq!(rules[2]["total_findings"], 1);
    assert_eq!(rules[2]["result"]["label_names"], serde_json::to_value(s.project().unwrap().check_label_names()).unwrap());
    assert_eq!(rules[2]["result"]["label_names"]["findings"][0]["rule"], CASE_ONLY);
    assert_eq!(s.erc_report().unwrap().0.label_names().unwrap().total_findings, 1);
    assert_eq!(s.revision(), revision);
    assert_eq!(nets(&s), before);
}
