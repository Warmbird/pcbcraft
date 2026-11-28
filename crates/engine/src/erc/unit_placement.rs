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

use crate::{
    PartInstance, Project, SheetTarget,
    erc::references,
    schematic::{ElectricalType, Point, SymbolPlacement},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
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
    pub truncated: bool,
}

impl Report {
    /// Record one finding while capping retained detail at [`MAX_FINDINGS`].
    fn push(&mut self, finding: Finding) {
        self.total_findings += 1;
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(finding);
        }
        self.truncated = self.total_findings > self.findings.len();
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

/// Every placed drawing grouped by owning part, in sheet order and symbol order within a sheet.
fn placed_by_part(project: &Project) -> BTreeMap<u64, Vec<Placed<'_>>> {
    let mut by_part: BTreeMap<u64, Vec<Placed<'_>>> = BTreeMap::new();
    for sheet in project.sheets.iter() {
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let mut symbols: Vec<_> = sheet.symbols.iter().collect();
        symbols.sort_unstable_by_key(|symbol| symbol.ordinal);
        for symbol in symbols {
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
fn check_group(report: &mut Report, project: &Project, reference: &str, parts: &[&PartInstance], by_part: &BTreeMap<u64, Vec<Placed<'_>>>) {
    let placed: Vec<(&PartInstance, &Placed<'_>)> =
        parts.iter().flat_map(|part| by_part.get(&part.ordinal).into_iter().flatten().map(move |at| (*part, at))).collect();
    if placed.is_empty() {
        return;
    }
    let mut by_unit: BTreeMap<&str, Vec<(&PartInstance, &Placed<'_>)>> = BTreeMap::new();
    for &(part, at) in &placed {
        by_unit.entry(at.symbol.unit_id()).or_default().push((part, at));
    }
    for (unit, claimants) in &by_unit {
        if claimants.len() < 2 {
            continue;
        }
        let ordinals: BTreeSet<u64> = claimants.iter().map(|(part, _)| part.ordinal).collect();
        let ids: Vec<String> = ordinals.iter().map(|ordinal| format!("component-{ordinal}")).collect();
        let appearances = if report.keeps_detail() { claimants.iter().map(|(_, at)| at.appearance()).collect() } else { Vec::new() };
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
    let drawn: BTreeSet<&str> = placed
        .iter()
        .filter_map(|(part, at)| part.definition.unit(at.symbol.unit_id()))
        .flat_map(|unit| unit.pins().iter().map(|pin| pin.number.as_str()))
        .collect();
    // The first part (in component order) whose definition declares a unit speaks for it.
    let mut declared: BTreeMap<&str, &PartInstance> = BTreeMap::new();
    for part in parts {
        for unit in part.definition.units() {
            declared.entry(unit.unit_id()).or_insert(*part);
        }
    }
    let ids: Vec<String> = parts.iter().map(|part| part.id()).collect();
    for (unit_id, part) in declared {
        if by_unit.contains_key(unit_id) {
            continue;
        }
        let Some(unit) = part.definition.unit(unit_id) else {
            continue;
        };
        let pins: Vec<String> = unit
            .pins()
            .iter()
            .filter(|pin| !drawn.contains(pin.number.as_str()) && needs_placement(project.effective_pin(part, pin).1))
            .map(|pin| pin.number.clone())
            .collect();
        if pins.is_empty() {
            continue;
        }
        let appearances = if report.keeps_detail() { placed.iter().map(|(_, at)| at.appearance()).collect() } else { Vec::new() };
        report.push(Finding {
            key: format!("{UNPLACED_UNIT}/{}/{unit_id}", ids.join(",")),
            rule: UNPLACED_UNIT,
            severity: "warning",
            reference: reference.to_owned(),
            parts: ids.clone(),
            unit: unit_id.to_owned(),
            pins,
            appearances,
        });
    }
}

/// Evaluate unit placement on `project`, stamped with `revision`.
///
/// Read-only: changes no project data, revision or history. Single-unit parts are ignored.
/// Two runs on one revision produce identical findings in identical order.
pub fn check(project: &Project, revision: u64) -> Report {
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };
    let mut annotated: BTreeMap<&str, Vec<&PartInstance>> = BTreeMap::new();
    let mut unannotated: Vec<&PartInstance> = Vec::new();
    for part in project.components.values() {
        if part.definition.units.len() <= 1 {
            continue;
        }
        let reference = part.reference();
        if references::is_unannotated(reference) {
            unannotated.push(part);
        } else {
            annotated.entry(reference).or_default().push(part);
        }
    }
    if annotated.is_empty() && unannotated.is_empty() {
        return report;
    }
    let by_part = placed_by_part(project);
    for (reference, parts) in &annotated {
        check_group(&mut report, project, reference, parts, &by_part);
    }
    for part in unannotated {
        check_group(&mut report, project, part.reference(), &[part], &by_part);
    }
    report
}

#[cfg(test)]
#[path = "unit_placement_tests.rs"]
mod tests;
