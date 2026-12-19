//! Unit placement checks for multi-unit parts.
//!
//! Evaluates multi-unit parts within board scope, grouped like the multi-unit consistency rule:
//! annotated parts by reference, each unannotated part on its own.
//! - `duplicate_unit`: one unit of a reference placed by two or more drawings produces one
//!   error naming the claimant parts and every appearance of that unit.
//! - `unplaced_unit`: a unit that no drawing of a placed group shows, and whose own terminals
//!   include an input or bidirectional pin, produces one warning naming those pins. Pins
//!   that also appear on a placed unit (shared supply pins) are already drawn and do not
//!   count, and a unit with only supply, output or passive pins left is not reported.

use super::{Batch, references};
use crate::{
    PartInstance, Project, SheetTarget,
    schematic::{ElectricalType, Point, SymbolPlacement},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Rule id for one unit of a reference placed more than once.
pub const DUPLICATE_UNIT: &str = "duplicate_unit";
/// Rule id for a unit with input or bidirectional pins that no drawing places.
pub const UNPLACED_UNIT: &str = "unplaced_unit";
/// Maximum detailed findings retained in one report; `total_findings` is always exact.
pub const MAX_FINDINGS: usize = 256;

/// One placed schematic unit referenced by a unit placement finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Appearance {
    pub part: String,
    pub sheet: SheetTarget,
    pub symbol: String,
    pub unit: String,
    pub at: Point,
}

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
    /// For `unplaced_unit`: the unit's own input and bidirectional terminals.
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

struct Placed<'a> {
    sheet: SheetTarget,
    symbol: &'a SymbolPlacement,
}

impl Placed<'_> {
    fn appearance(&self) -> Appearance {
        Appearance {
            part: self.symbol.component_id(),
            sheet: self.sheet,
            symbol: self.symbol.id(),
            unit: self.symbol.unit_id().to_owned(),
            at: self.symbol.position,
        }
    }
}

/// Collect placed symbols for multi-unit parts only, ordered by sheet order and symbol ordinal.
async fn placed_by_part<'a>(project: &'a Project, multi_unit_ordinals: &HashSet<u64>, batch: &mut Batch) -> BTreeMap<u64, Vec<Placed<'a>>> {
    let mut by_part: BTreeMap<u64, Vec<Placed<'a>>> = BTreeMap::new();
    for sheet in project.sheets.iter() {
        batch.item().await;
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let mut symbols = Vec::new();
        for symbol in sheet.symbols.iter() {
            batch.item().await;
            if multi_unit_ordinals.contains(&symbol.component) {
                symbols.push(symbol);
            }
        }
        symbols.sort_unstable_by_key(|symbol| symbol.ordinal);
        for symbol in symbols {
            batch.item().await;
            by_part.entry(symbol.component).or_default().push(Placed { sheet: target, symbol });
        }
    }
    by_part
}

/// Whether an unplaced pin of this type leaves a signal the circuit needs undriven or unread.
fn needs_placement(kind: ElectricalType) -> bool {
    matches!(kind, ElectricalType::Input | ElectricalType::Bidirectional)
}

/// Check one group of parts that share a reference (or one unannotated part).
async fn check_group(
    report: &mut Report,
    project: &Project,
    reference: &str,
    parts: &[&PartInstance],
    by_part: &BTreeMap<u64, Vec<Placed<'_>>>,
    batch: &mut Batch,
) {
    batch.item().await;
    let mut placed: Vec<(&PartInstance, &Placed<'_>)> = Vec::new();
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

    let mut by_unit: BTreeMap<&str, Vec<(&PartInstance, &Placed<'_>)>> = BTreeMap::new();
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

    // Terminals already drawn on some placed unit, such as shared supply pins.
    let mut drawn: HashSet<&str> = HashSet::new();
    for &(part, at) in &placed {
        batch.item().await;
        if let Some(unit) = part.definition.unit(at.symbol.unit_id()) {
            for pin in unit.pins() {
                drawn.insert(pin.number.as_str());
            }
        }
    }

    // The first part (in component order) whose definition declares a unit speaks for it.
    let mut declared: BTreeMap<&str, &PartInstance> = BTreeMap::new();
    for &part in parts {
        batch.item().await;
        for unit in part.definition.units() {
            declared.entry(unit.unit_id()).or_insert(part);
        }
    }

    let mut group_ids: Option<Vec<String>> = None;
    let mut group_appearances: Option<Vec<Appearance>> = None;
    for (unit_id, part) in declared {
        batch.item().await;
        if by_unit.contains_key(unit_id) {
            continue;
        }
        let Some(unit) = part.definition.unit(unit_id) else {
            continue;
        };
        if !report.keeps_detail() {
            if unit.pins().iter().any(|pin| !drawn.contains(pin.number.as_str()) && needs_placement(project.effective_pin(part, pin).1)) {
                report.record_overflow(false);
            }
            continue;
        }
        let mut seen_pins: HashSet<&str> = HashSet::new();
        let pins: Vec<String> = unit
            .pins()
            .iter()
            .filter(|pin| {
                !drawn.contains(pin.number.as_str()) && needs_placement(project.effective_pin(part, pin).1) && seen_pins.insert(pin.number.as_str())
            })
            .map(|pin| pin.number.clone())
            .collect();
        if pins.is_empty() {
            continue;
        }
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
pub(crate) async fn check(project: &Project, revision: u64, batch: &mut Batch) -> Report {
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, total_errors: 0, truncated: false };
    let mut annotated: BTreeMap<&str, Vec<&PartInstance>> = BTreeMap::new();
    let mut unannotated: Vec<&PartInstance> = Vec::new();
    let mut multi_unit_ordinals: HashSet<u64> = HashSet::new();
    for part in project.components.values() {
        batch.item().await;
        if part.definition.units.len() <= 1 {
            continue;
        }
        multi_unit_ordinals.insert(part.ordinal);
        let reference = part.reference();
        if references::is_unannotated(reference) {
            unannotated.push(part);
        } else {
            annotated.entry(reference).or_default().push(part);
        }
    }
    if multi_unit_ordinals.is_empty() {
        return report;
    }
    let by_part = placed_by_part(project, &multi_unit_ordinals, batch).await;
    for (reference, parts) in &annotated {
        check_group(&mut report, project, reference, parts, &by_part, batch).await;
    }
    for part in unannotated {
        check_group(&mut report, project, part.reference(), &[part], &by_part, batch).await;
    }
    report
}

#[cfg(test)]
#[path = "unit_placement_tests.rs"]
mod tests;
