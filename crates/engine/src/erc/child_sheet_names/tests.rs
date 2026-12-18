use super::*;
use crate::{
    Session, erc,
    hierarchy::{CREATE_CHILD, SheetSymbol},
    sheets::SchematicSheet,
};
use serde_json::{Value, json};
use std::sync::Arc;

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Create a child sheet `name` under `parent` and return its address.
fn child(s: &mut Session, parent: SheetTarget, name: &str, x_nm: i64) -> SheetTarget {
    apply(s, CREATE_CHILD, json!({"sheet": parent.id(), "name": name, "x_nm": x_nm, "y_nm": 0}));
    s.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target
}

/// A copy of the project with sheet `target` renamed to `name`, bypassing the command's
/// project-wide uniqueness check, as an imported or hand-edited document set could.
fn renamed(project: &Project, target: SheetTarget, name: &str) -> Project {
    let mut project = project.clone();
    let sheet = Arc::make_mut(&mut project.sheets).iter_mut().find(|sheet| sheet.sheet_id == target.id()).unwrap();
    sheet.sheet_name = name.to_owned();
    project
}

/// Done test: two children named POWER under Main are one error naming the parent path, the
/// name and both children with their sheet symbols. A child of another parent that also takes
/// the name is not compared with them, and the run is read-only and repeatable.
#[test]
fn two_children_named_power_under_one_parent_are_one_error() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let power = child(&mut s, main, "POWER", 50_800_000);
    let second = child(&mut s, main, "POWER2", 101_600_000);
    let io = child(&mut s, power, "IO", 50_800_000);
    assert_eq!(check(s.project().unwrap(), s.revision()).total_findings, 0, "names from commands are unique");

    let project = renamed(s.project().unwrap(), second, "POWER");
    let project = renamed(&project, io, "power");
    let bytes = crate::persistence::encode_documents(Arc::new(project.clone())).ok();
    let report = erc::run(&project, s.revision());
    assert_eq!(crate::persistence::encode_documents(Arc::new(project.clone())).ok(), bytes, "running ERC is read-only");
    let run = report.rules.iter().find(|run| run.rule == erc::CHILD_SHEET_NAMES.id).unwrap();
    assert_eq!((run.total_findings, run.truncated), (1, false));
    assert_eq!(report.total_errors(), 1);
    let names = report.child_sheet_names().unwrap();
    assert_eq!(names.total_findings, 1, "{names:?}");
    let finding = &names.findings[0];
    assert_eq!(finding.rule, DUPLICATE_CHILD_SHEET_NAME);
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.name, "POWER");
    assert_eq!(finding.parent, main);
    assert_eq!(finding.parent_path, "Main");
    assert_eq!(finding.key, format!("duplicate_child_sheet_name/{}/power", main.id()));
    assert_eq!(finding.children.iter().map(|child| child.sheet).collect::<Vec<_>>(), [power, second]);
    let blocks = project.for_sheet(main).unwrap().sheet_symbols().to_vec();
    assert_eq!(
        finding.children.iter().map(|child| (child.sheet_symbol.clone(), child.at)).collect::<Vec<_>>(),
        blocks.iter().map(|block| (format!("sheet-symbol-{}", block.id), block.at)).collect::<Vec<_>>()
    );
    assert_eq!(serde_json::to_vec(&report).unwrap(), serde_json::to_vec(&erc::run(&project, s.revision())).unwrap());
}

/// Names are compared without case, like the project's sheet-name rule, and the finding keeps
/// the first child's spelling; distinct names under one parent are clean.
#[test]
fn child_names_differing_only_in_case_are_duplicates() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    child(&mut s, main, "Power", 50_800_000);
    let other = child(&mut s, main, "Analog", 101_600_000);
    assert_eq!(check(s.project().unwrap(), s.revision()).total_findings, 0);
    let project = renamed(s.project().unwrap(), other, "POWER");
    let report = check(&project, s.revision());
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.findings[0].name, "Power");
    assert_eq!(report.findings[0].children.iter().map(|child| child.name.as_str()).collect::<Vec<_>>(), ["Power", "POWER"]);
}

/// Nested parents report their full `Parent/Child` path, three duplicate children under one
/// parent produce a single finding in sheet-symbol order, and another parent's child with the
/// same name is not included.
#[test]
fn nested_parent_path_and_three_duplicate_children_keep_sheet_symbol_order() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let sub = child(&mut s, main, "Sub", 50_800_000);
    let main_power = child(&mut s, main, "MainPower", 101_600_000);
    let first = child(&mut s, sub, "PowerA", 25_400_000);
    let second = child(&mut s, sub, "PowerB", 76_200_000);
    let distinct = child(&mut s, sub, "Clock", 127_000_000);
    let third = child(&mut s, sub, "PowerC", 177_800_000);

    let project = renamed(s.project().unwrap(), main_power, "POWER");
    let project = renamed(&project, first, "Power");
    let project = renamed(&project, second, "POWER");
    let project = renamed(&project, third, "power");

    let report = check(&project, s.revision());
    assert_eq!((report.total_findings, report.truncated, report.findings.len()), (1, false, 1));
    let finding = &report.findings[0];
    assert_eq!(finding.parent, sub);
    assert_eq!(finding.parent_path, "Main/Sub");
    assert_eq!(finding.name, "Power");
    assert_eq!(finding.key, format!("{DUPLICATE_CHILD_SHEET_NAME}/{}/power", sub.id()));
    assert_eq!(finding.children.iter().map(|child| child.sheet).collect::<Vec<_>>(), [first, second, third]);
    assert_eq!(finding.children.iter().map(|child| child.name.as_str()).collect::<Vec<_>>(), ["Power", "POWER", "power"]);
    assert!(finding.children.iter().all(|child| child.sheet != distinct && child.sheet != main_power));
    let expected_blocks: Vec<_> = project
        .for_sheet(sub)
        .unwrap()
        .sheet_symbols()
        .iter()
        .filter(|block| block.child != distinct.id())
        .map(|block| (format!("sheet-symbol-{}", block.id), block.at))
        .collect();
    assert_eq!(finding.children.iter().map(|child| (child.sheet_symbol.clone(), child.at)).collect::<Vec<_>>(), expected_blocks);
}

/// Detailed findings stop at `MAX_FINDINGS`, while `total_findings` stays exact and `truncated`
/// is set. Retained findings follow deterministic lower-case name order.
#[test]
fn report_truncates_at_max_findings_with_exact_total() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let mut project = s.project().unwrap().clone();
    let total_groups = MAX_FINDINGS + 5;
    let mut next_block_id = project.highest_id() + 1;
    let mut added_blocks = Vec::with_capacity(total_groups * 2);
    {
        let sheets = Arc::make_mut(&mut project.sheets);
        for group in 0..total_groups {
            let name = format!("Dup-{group:03}");
            for copy in 0..2usize {
                let child_id = Uuid::from_u128(10_000 + (group * 2 + copy) as u128);
                sheets.push(SchematicSheet::empty(child_id, name.clone()));
                added_blocks.push(SheetSymbol {
                    id: next_block_id,
                    child: child_id,
                    at: Point { x_nm: (group as i64) * 2_540_000, y_nm: (copy as i64) * 2_540_000 },
                    size: None,
                });
                next_block_id += 1;
            }
        }
        Arc::make_mut(&mut sheets[0].subsheets).extend(added_blocks);
    }

    let report = check(&project, s.revision());
    assert_eq!(report.total_findings, total_groups);
    assert_eq!(report.findings.len(), MAX_FINDINGS);
    assert!(report.truncated);
    assert_eq!(report.findings[0].name, "Dup-000");
    assert_eq!(report.findings[0].key, format!("{DUPLICATE_CHILD_SHEET_NAME}/{}/dup-000", main.id()));
    assert_eq!(report.findings[MAX_FINDINGS - 1].name, format!("Dup-{:03}", MAX_FINDINGS - 1));
    assert_eq!(report.findings[MAX_FINDINGS - 1].key, format!("{DUPLICATE_CHILD_SHEET_NAME}/{}/dup-{:03}", main.id(), MAX_FINDINGS - 1));
}

/// A malformed cyclic sheet hierarchy terminates without repeating path segments.
#[test]
fn cyclic_sheet_hierarchy_terminates_without_repeating_path_segments() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let a = child(&mut s, main, "A", 25_400_000);
    let b = child(&mut s, a, "B", 25_400_000);
    let x1 = child(&mut s, a, "X1", 76_200_000);
    let x2 = child(&mut s, a, "X2", 127_000_000);

    let mut project = renamed(s.project().unwrap(), x1, "DUP");
    project = renamed(&project, x2, "DUP");
    let next_id = project.highest_id() + 1;
    let sheet_b = Arc::make_mut(&mut project.sheets).iter_mut().find(|sheet| sheet.sheet_id == b.id()).unwrap();
    Arc::make_mut(&mut sheet_b.subsheets).push(SheetSymbol { id: next_id, child: a.id(), at: Point { x_nm: 0, y_nm: 0 }, size: None });

    let report = check(&project, s.revision());
    assert_eq!((report.total_findings, report.truncated), (1, false));
    let finding = &report.findings[0];
    assert_eq!(finding.parent, a);
    assert_eq!(finding.parent_path, "B/A");
    assert_eq!(finding.parent_path.split('/').count(), 2);
}
