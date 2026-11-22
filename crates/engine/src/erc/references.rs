//! Duplicate and unannotated reference designator checks.
//!
//! Evaluates part instances within board scope using case-sensitive reference matching
//! (see `docs/multiboard-and-sheet-instances.md`). In the current single-board project model,
//! all project-owned part instances share one scope:
//! - `duplicate_reference`: two or more parts sharing one annotated reference produce one error
//!   naming every claimant and every placed appearance.
//! - `unannotated_reference`: a part whose reference is empty/whitespace-only or ends with `?`
//!   produces one error naming the part and every placed appearance.

use crate::{PartInstance, Project, SheetTarget, schematic::Point};
use serde::Serialize;
use std::collections::BTreeMap;

/// Rule id for two or more parts sharing one case-sensitive reference designator.
pub const DUPLICATE_REFERENCE: &str = "duplicate_reference";
/// Rule id for a part whose reference is empty or ends with `?`.
pub const UNANNOTATED_REFERENCE: &str = "unannotated_reference";
/// Maximum detailed findings retained in one report; `total_findings` is always exact.
pub const MAX_FINDINGS: usize = 256;

/// One placed schematic symbol belonging to an addressed part instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Appearance {
    pub part: String,
    pub sheet: SheetTarget,
    pub symbol: String,
    pub unit: String,
    pub at: Point,
}

/// One duplicate-reference or unannotated-reference finding.
///
/// Finding keys depend only on the rule id and stable identities, never report order:
/// - `duplicate_reference/<reference>/<part_1>,<part_2>,...`
/// - `unannotated_reference/<part>`
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub reference: String,
    pub parts: Vec<String>,
    pub appearances: Vec<Appearance>,
}

/// Snapshot-qualified reference designator check results.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

impl Report {
    /// Record one finding while capping retained detail at [`MAX_FINDINGS`].
    fn push(&mut self, rule: &'static str, key: String, reference: String, parts: Vec<String>, appearances: Vec<Appearance>) {
        self.total_findings += 1;
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(Finding { key, rule, severity: "error", reference, parts, appearances });
        }
        self.truncated = self.total_findings > self.findings.len();
    }
}

/// Return whether `reference` is unannotated: empty, whitespace-only, or ending with `?`
/// (such as `R?` or `?`).
pub fn is_unannotated(reference: &str) -> bool {
    let trimmed = reference.trim();
    trimmed.is_empty() || trimmed.ends_with('?')
}

/// Collect every placed schematic symbol grouped by owning part ordinal, ordered by sheet
/// order and ascending symbol ordinal within each sheet.
fn part_appearances(project: &Project) -> BTreeMap<u64, Vec<Appearance>> {
    let mut by_part: BTreeMap<u64, Vec<Appearance>> = BTreeMap::new();
    for sheet in project.sheets.iter() {
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let mut symbols: Vec<_> = sheet.symbols.iter().collect();
        symbols.sort_unstable_by_key(|symbol| symbol.ordinal);
        for symbol in symbols {
            by_part.entry(symbol.component).or_default().push(Appearance {
                part: symbol.component_id(),
                sheet: target,
                symbol: symbol.id(),
                unit: symbol.unit_id().to_owned(),
                at: symbol.position,
            });
        }
    }
    by_part
}

/// Evaluate duplicate and unannotated reference designators on `project`, stamped with `revision`.
///
/// Read-only: changes no project data, revision or history. Unannotated parts are reported
/// individually and excluded from duplicate grouping so two `R?` placeholders do not also
/// produce a duplicate-reference error. Two runs on one revision produce identical findings
/// in identical order.
pub fn check(project: &Project, revision: u64) -> Report {
    let by_part = part_appearances(project);
    let mut annotated_by_reference: BTreeMap<&str, Vec<&PartInstance>> = BTreeMap::new();
    let mut unannotated: Vec<&PartInstance> = Vec::new();
    for part in project.components.values() {
        let reference = part.reference();
        if is_unannotated(reference) {
            unannotated.push(part);
        } else {
            annotated_by_reference.entry(reference).or_default().push(part);
        }
    }
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };
    for (reference, parts) in annotated_by_reference {
        if parts.len() < 2 {
            continue;
        }
        let ids: Vec<String> = parts.iter().map(|part| part.id()).collect();
        let key = format!("{DUPLICATE_REFERENCE}/{reference}/{}", ids.join(","));
        let appearances = if report.findings.len() < MAX_FINDINGS {
            parts.iter().flat_map(|part| by_part.get(&part.ordinal).into_iter().flatten().cloned()).collect()
        } else {
            Vec::new()
        };
        report.push(DUPLICATE_REFERENCE, key, reference.to_owned(), ids, appearances);
    }
    for part in unannotated {
        let id = part.id();
        let key = format!("{UNANNOTATED_REFERENCE}/{id}");
        let appearances = if report.findings.len() < MAX_FINDINGS { by_part.get(&part.ordinal).cloned().unwrap_or_default() } else { Vec::new() };
        report.push(UNANNOTATED_REFERENCE, key, part.reference().to_owned(), vec![id], appearances);
    }
    report
}
