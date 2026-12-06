//! Duplicate child sheet name ERC rule.
//!
//! Child sheets of one parent sheet must have distinct names, compared without case like the
//! project's own sheet-name rule. Each name that two or more children of one parent share is
//! one `duplicate_child_sheet_name` error naming the parent's path, the name and every child
//! sheet (with its sheet symbol on the parent) that uses it. Children of different parents are
//! never compared with each other.
//!
//! Sheet commands already keep names unique across the project, so this state arises only in
//! snapshots built another way (for example an imported or hand-edited document set). The check
//! is strictly read-only.

use crate::{Project, SheetTarget, erc::boundary_direction::sheet_paths, schematic::Point};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// Two or more child sheets of one parent share a name.
pub const DUPLICATE_CHILD_SHEET_NAME: &str = "duplicate_child_sheet_name";
/// Maximum detailed findings retained in one report; `total_findings` is always exact.
pub const MAX_FINDINGS: usize = 256;

/// One child sheet that uses a shared name, and the sheet symbol that places it on the parent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Child {
    pub sheet: SheetTarget,
    /// The child sheet's authored name.
    pub name: String,
    pub sheet_symbol: String,
    /// The sheet symbol's position on the parent sheet.
    pub at: Point,
}

/// One name shared by two or more children of one parent.
///
/// The key is `duplicate_child_sheet_name/<parent sheet>/<lower-case name>`, independent of
/// report order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    /// The shared name as the first child (in sheet-symbol order) spells it.
    pub name: String,
    pub parent: SheetTarget,
    /// `Parent/...` path of the parent sheet.
    pub parent_path: String,
    /// Every child using the name, in the parent's sheet-symbol order.
    pub children: Vec<Child>,
}

/// Snapshot-qualified duplicate child sheet name results.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

/// Evaluate child sheet names on `project`, stamped with `revision`.
///
/// Read-only. Parents are visited in sheet order and shared names in lower-case name order, so
/// two runs on one revision produce identical findings in identical order.
pub fn check(project: &Project, revision: u64) -> Report {
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };
    let names: BTreeMap<Uuid, &str> = project.sheets.iter().map(|sheet| (sheet.sheet_id, sheet.sheet_name.as_str())).collect();
    let mut paths: Option<BTreeMap<Uuid, Arc<str>>> = None;
    for parent in project.sheets.iter() {
        let parent_target = SheetTarget { project: project.id(), sheet: parent.sheet_id };
        let mut by_name: BTreeMap<String, Vec<Child>> = BTreeMap::new();
        for block in parent.subsheets.iter() {
            let Some(&name) = names.get(&block.child) else {
                continue;
            };
            by_name.entry(name.to_lowercase()).or_default().push(Child {
                sheet: SheetTarget { project: project.id(), sheet: block.child },
                name: name.to_owned(),
                sheet_symbol: format!("sheet-symbol-{}", block.id),
                at: block.at,
            });
        }
        for (folded, children) in by_name {
            if children.len() < 2 {
                continue;
            }
            report.total_findings += 1;
            if report.findings.len() >= MAX_FINDINGS {
                continue;
            }
            let paths = paths.get_or_insert_with(|| sheet_paths(project));
            report.findings.push(Finding {
                key: format!("{DUPLICATE_CHILD_SHEET_NAME}/{}/{folded}", parent.sheet_id),
                rule: DUPLICATE_CHILD_SHEET_NAME,
                severity: "error",
                name: children.first().map(|child| child.name.clone()).unwrap_or_default(),
                parent: parent_target,
                parent_path: paths.get(&parent.sheet_id).map(ToString::to_string).unwrap_or_else(|| parent.sheet_name.clone()),
                children,
            });
        }
    }
    report.truncated = report.total_findings > report.findings.len();
    report
}

/// Return a copy of `project` with `target` renamed to `name`, bypassing command-level sheet-name
/// uniqueness so cross-crate GUI and MCP tests can exercise this rule end to end.
#[doc(hidden)]
pub fn with_sheet_name_for_test(project: &Project, target: SheetTarget, name: &str) -> Option<Arc<Project>> {
    let mut project = project.clone();
    let sheet = Arc::make_mut(&mut project.sheets).iter_mut().find(|sheet| sheet.sheet_id == target.id())?;
    sheet.sheet_name = name.to_owned();
    Some(Arc::new(project))
}

#[cfg(test)]
mod tests;
