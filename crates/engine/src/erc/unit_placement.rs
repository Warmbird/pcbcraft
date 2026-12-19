//! Unit placement checks for multi-unit parts.
//!
//! Evaluates multi-unit parts within board scope, grouped like the multi-unit consistency rule:
//! annotated parts by reference, each unannotated part on its own.
//! - `duplicate_unit`: one unit of a reference placed by two or more drawings produces one
//!   error naming the claimant parts and every appearance of that unit.
//! - `unplaced_unit`: a declared unit that no drawing of a placed group shows produces one
//!   warning locating the part through its placed drawings. Any of the unit's own input or
//!   bidirectional pins not already drawn on a placed unit are optionally listed in `pins`.

use super::{
    Batch,
    occurrences::{Claimant, Placed, Scope},
    references,
};
use crate::{
    Project,
    schematic::{ElectricalType, SymbolUnit},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Rule id for one unit of a reference placed more than once.
pub const DUPLICATE_UNIT: &str = "duplicate_unit";
/// Rule id for a declared unit of a placed multi-unit group that no drawing places.
pub const UNPLACED_UNIT: &str = "unplaced_unit";
/// Maximum detailed findings retained in one report; `total_findings` is always exact.
pub const MAX_FINDINGS: usize = 256;

pub use references::Appearance;

/// One unit placement finding.
///
/// Finding keys depend only on the rule id and stable identities, never report order:
/// - `duplicate_unit/<part_1>[,<part_2>,...]/<unit>`
/// - `unplaced_unit/<part_1>[,<part_2>,...]/<unit>`
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub reference: String,
    pub parts: Vec<String>,
    pub unit: String,
    /// For `unplaced_unit`: optional list of the unit's own input and bidirectional terminals
    /// not already drawn on a placed unit.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<String>,
    /// For `duplicate_unit`: every placed drawing of the unit. For `unplaced_unit`: the
    /// group's placed drawings, which locate the part.
    pub appearances: Vec<Appearance>,
}

/// Snapshot-qualified unit placement check results.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    /// How many of `total_findings` are errors, counted past the detailed list. Not serialized.
    #[serde(skip)]
    pub total_errors: usize,
    pub truncated: bool,
}

impl Report {
    /// Record one finding while capping retained detail at [`MAX_FINDINGS`].
    fn push(&mut self, finding: Finding) {
        self.total_findings += 1;
        self.total_errors += usize::from(finding.severity == "error");
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(finding);
        } else {
            self.truncated = true;
        }
    }

    /// Record a finding beyond [`MAX_FINDINGS`] without building retained detail.
    fn record_overflow(&mut self, is_error: bool) {
        self.total_findings += 1;
        self.total_errors += usize::from(is_error);
        self.truncated = true;
    }

    /// Whether a further finding's detail would still be retained.
    fn keeps_detail(&self) -> bool {
        self.findings.len() < MAX_FINDINGS
    }
}

/// Whether an unplaced pin is an input or bidirectional terminal highlighted in optional pin detail.
fn is_input_or_bidirectional(kind: ElectricalType) -> bool {
    matches!(kind, ElectricalType::Input | ElectricalType::Bidirectional)
}

/// Check one group of parts that share a reference (or one unannotated part).
async fn check_group(
    report: &mut Report,
    project: &Project,
    reference: &str,
    parts: &[Claimant<'_>],
    by_part: &BTreeMap<u64, Vec<Placed<'_>>>,
    batch: &mut Batch,
) {
    batch.item().await;
    let mut placed: Vec<(Claimant<'_>, &Placed<'_>)> = Vec::new();
    for &part in parts {
        batch.item().await;
        if let Some(entries) = by_part.get(&part.ordinal) {
            for at in entries {
                batch.item().await;
                placed.push((part, at));
            }
        }
    }
    if placed.is_empty() {
        return;
    }

    let mut by_unit: BTreeMap<&str, Vec<(Claimant<'_>, &Placed<'_>)>> = BTreeMap::new();
    for &(part, at) in &placed {
        batch.item().await;
        by_unit.entry(at.symbol.unit_id()).or_default().push((part, at));
    }
    for (unit, claimants) in &by_unit {
        batch.item().await;
        if claimants.len() < 2 {
            continue;
        }
        if !report.keeps_detail() {
            report.record_overflow(true);
            continue;
        }
        let ordinals: BTreeSet<u64> = claimants.iter().map(|(part, _)| part.ordinal).collect();
        let ids: Vec<String> = ordinals.iter().map(|ordinal| format!("component-{ordinal}")).collect();
        let appearances = claimants.iter().map(|(_, at)| at.appearance()).collect();
        report.push(Finding {
            key: format!("{DUPLICATE_UNIT}/{}/{unit}", ids.join(",")),
            rule: DUPLICATE_UNIT,
            severity: "error",
            reference: reference.to_owned(),
            parts: ids,
            unit: (*unit).to_owned(),
            pins: Vec::new(),
            appearances,
        });
    }

    // Terminals already drawn on some placed unit, such as shared supply pins. Used only for
    // optional input/bidirectional pin detail on retained unplaced-unit findings.
    let mut drawn: HashSet<&str> = HashSet::new();
    if report.keeps_detail() {
        for &(part, at) in &placed {
            batch.item().await;
            if let Some(unit) = part.source.definition.unit(at.symbol.unit_id()) {
                for pin in unit.pins() {
                    drawn.insert(pin.number.as_str());
                }
            }
        }
    }

    // The first part (in component order) whose definition declares a unit speaks for it.
    let mut declared: BTreeMap<&str, (&crate::PartInstance, &SymbolUnit)> = BTreeMap::new();
    for part in parts {
        batch.item().await;
        for unit in part.source.definition.units() {
            declared.entry(unit.unit_id()).or_insert((part.source, unit));
        }
    }

    let mut group_ids: Option<Vec<String>> = None;
    let mut group_appearances: Option<Vec<Appearance>> = None;
    for (unit_id, (part, unit)) in declared {
        batch.item().await;
        if by_unit.contains_key(unit_id) {
            continue;
        }
        if !report.keeps_detail() {
            report.record_overflow(false);
            continue;
        }
        let mut seen_pins: HashSet<&str> = HashSet::new();
        let pins: Vec<String> = unit
            .pins()
            .iter()
            .filter(|pin| {
                !drawn.contains(pin.number.as_str())
                    && is_input_or_bidirectional(project.effective_pin(part, pin).1)
                    && seen_pins.insert(pin.number.as_str())
            })
            .map(|pin| pin.number.clone())
            .collect();
        let ids = group_ids.get_or_insert_with(|| parts.iter().map(|part| part.id()).collect());
        let appearances = group_appearances.get_or_insert_with(|| placed.iter().map(|(_, at)| at.appearance()).collect());
        report.push(Finding {
            key: format!("{UNPLACED_UNIT}/{}/{unit_id}", ids.join(",")),
            rule: UNPLACED_UNIT,
            severity: "warning",
            reference: reference.to_owned(),
            parts: ids.clone(),
            unit: unit_id.to_owned(),
            pins,
            appearances: appearances.clone(),
        });
    }
}

/// Evaluate unit placement on `project`, stamped with `revision`, in resumable batches.
///
/// Read-only: changes no project data, revision or history. Single-unit parts are ignored.
/// Two runs on one revision produce identical findings in identical order.
pub(super) async fn check(project: &Project, revision: u64, scope: &Scope<'_>, batch: &mut Batch) -> Report {
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, total_errors: 0, truncated: false };
    let mut annotated = BTreeMap::new();
    let mut unannotated = Vec::new();
    let mut multi_unit_ordinals: HashSet<u64> = HashSet::new();
    for part in scope.parts(project) {
        batch.item().await;
        if part.source.definition.units.len() <= 1 {
            continue;
        }
        multi_unit_ordinals.insert(part.ordinal);
        let reference = part.reference;
        if references::is_unannotated(reference) {
            unannotated.push(part);
        } else {
            annotated.entry((reference, part.circuit)).or_insert_with(Vec::new).push(part);
        }
    }
    if multi_unit_ordinals.is_empty() {
        return report;
    }
    let by_part = scope.placements(project, |id| multi_unit_ordinals.contains(&id), batch).await;
    for ((reference, _), parts) in &annotated {
        check_group(&mut report, project, reference, parts, &by_part, batch).await;
    }
    for part in unannotated {
        check_group(&mut report, project, part.reference, &[part], &by_part, batch).await;
    }
    report
}

#[cfg(test)]
#[path = "unit_placement_tests.rs"]
mod tests;
