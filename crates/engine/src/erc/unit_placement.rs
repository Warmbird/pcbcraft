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
    Batch, references,
    waivers::{self, Screen},
};
use crate::{
    PartInstance, Project, SheetTarget,
    schematic::{ElectricalType, Point, SymbolPlacement, SymbolUnit},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Rule id for one unit of a reference placed more than once.
pub const DUPLICATE_UNIT: &str = "duplicate_unit";
/// Rule id for a declared unit of a placed multi-unit group that no drawing places.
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
/// - `duplicate_unit/<part_1>[,<part_2>,...]/<unit>`, or `duplicate_unit/#<fingerprint>` when
///   the plain key would exceed the waiver key limit or contain control characters
/// - `unplaced_unit/<part_1>[,<part_2>,...]/<unit>`, or `unplaced_unit/#<fingerprint>` when
///   the plain key would exceed the waiver key limit or contain control characters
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

/// Whether an unplaced pin is an input or bidirectional terminal highlighted in optional pin detail.
fn is_input_or_bidirectional(kind: ElectricalType) -> bool {
    matches!(kind, ElectricalType::Input | ElectricalType::Bidirectional)
}

/// Build a deterministic finding key that always satisfies the ERC waiver key bounds.
fn finding_key(rule: &'static str, ids: &[String], unit: &str) -> String {
    let id_bytes: usize = ids.iter().map(String::len).sum();
    let plain_len = rule.len() + 1 + id_bytes + ids.len().saturating_sub(1) + 1 + unit.len();
    if plain_len <= waivers::MAX_KEY_LEN && !unit.chars().any(char::is_control) {
        let mut key = String::with_capacity(plain_len);
        key.push_str(rule);
        key.push('/');
        for (index, id) in ids.iter().enumerate() {
            if index > 0 {
                key.push(',');
            }
            key.push_str(id);
        }
        key.push('/');
        key.push_str(unit);
        return key;
    }
    let identity: Vec<String> = ids.iter().cloned().chain(std::iter::once(unit.to_owned())).collect();
    format!("{rule}/#{}", waivers::fingerprint(&identity))
}

/// Circuit fingerprint inputs for a duplicate-unit waiver: reference, unit, claimant part IDs
/// and placed drawing identities (sheet + part + symbol), independent of on-sheet coordinates.
fn duplicate_unit_circuit(reference: &str, unit: &str, ids: &[String], claimants: &[(&PartInstance, &Placed<'_>)]) -> Vec<String> {
    let mut data = Vec::with_capacity(4 + ids.len() + claimants.len());
    data.push(reference.to_owned());
    data.push(unit.to_owned());
    data.push(ids.len().to_string());
    data.extend(ids.iter().cloned());
    data.push(claimants.len().to_string());
    data.extend(claimants.iter().map(|(part, at)| format!("{}/{}/{}", at.sheet.id(), part.id(), at.symbol.id())));
    data
}

/// Circuit fingerprint inputs for an unplaced-unit waiver: reference, unit, group part IDs,
/// placed unit IDs and the unit's own undrawn input/bidirectional pins.
fn unplaced_unit_circuit(
    reference: &str,
    unit: &str,
    ids: &[String],
    by_unit: &BTreeMap<&str, Vec<(&PartInstance, &Placed<'_>)>>,
    pins: &[String],
) -> Vec<String> {
    let mut data = Vec::with_capacity(5 + ids.len() + by_unit.len() + pins.len());
    data.push(reference.to_owned());
    data.push(unit.to_owned());
    data.push(ids.len().to_string());
    data.extend(ids.iter().cloned());
    data.push(by_unit.len().to_string());
    data.extend(by_unit.keys().map(|placed_unit| (*placed_unit).to_owned()));
    data.push(pins.len().to_string());
    data.extend(pins.iter().cloned());
    data
}

/// Check one group of parts that share a reference (or one unannotated part).
async fn check_group(
    report: &mut Report,
    project: &Project,
    reference: &str,
    parts: &[&PartInstance],
    by_part: &BTreeMap<u64, Vec<Placed<'_>>>,
    screen: &mut Screen<'_>,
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
        let listed = report.keeps_detail();
        if !listed && !screen.watches() {
            report.record_overflow(true);
            continue;
        }
        let ordinals: BTreeSet<u64> = claimants.iter().map(|(part, _)| part.ordinal).collect();
        let ids: Vec<String> = ordinals.iter().map(|ordinal| format!("component-{ordinal}")).collect();
        let key = finding_key(DUPLICATE_UNIT, &ids, unit);
        let circuit = || duplicate_unit_circuit(reference, unit, &ids, claimants);
        let build_finding = || Finding {
            key: key.clone(),
            rule: DUPLICATE_UNIT,
            severity: "error",
            reference: reference.to_owned(),
            parts: ids.clone(),
            unit: (*unit).to_owned(),
            pins: Vec::new(),
            appearances: claimants.iter().map(|(_, at)| at.appearance()).collect(),
        };
        if screen.covers(&key, None, circuit, || waivers::Finding::UnitPlacement(build_finding())) {
            continue;
        }
        if listed {
            report.push(build_finding());
        } else {
            report.record_overflow(true);
        }
    }

    // Terminals already drawn on some placed unit, such as shared supply pins. Used for
    // optional input/bidirectional pin detail on retained and waiver-screened unplaced-unit findings.
    let mut drawn: HashSet<&str> = HashSet::new();
    if report.keeps_detail() || screen.watches() {
        for &(part, at) in &placed {
            batch.item().await;
            if let Some(unit) = part.definition.unit(at.symbol.unit_id()) {
                for pin in unit.pins() {
                    drawn.insert(pin.number.as_str());
                }
            }
        }
    }

    // The first part (in component order) whose definition declares a unit speaks for it.
    let mut declared: BTreeMap<&str, (&PartInstance, &SymbolUnit)> = BTreeMap::new();
    for &part in parts {
        batch.item().await;
        for unit in part.definition.units() {
            declared.entry(unit.unit_id()).or_insert((part, unit));
        }
    }

    let mut group_ids: Option<Vec<String>> = None;
    let mut group_appearances: Option<Vec<Appearance>> = None;
    for (unit_id, (part, unit)) in declared {
        batch.item().await;
        if by_unit.contains_key(unit_id) {
            continue;
        }
        let listed = report.keeps_detail();
        if !listed && !screen.watches() {
            report.record_overflow(false);
            continue;
        }
        let ids: &[String] = group_ids.get_or_insert_with(|| parts.iter().map(|part| part.id()).collect());
        let key = finding_key(UNPLACED_UNIT, ids, unit_id);
        let unplaced_pins = || {
            let mut seen_pins: HashSet<&str> = HashSet::new();
            unit.pins()
                .iter()
                .filter(|pin| {
                    !drawn.contains(pin.number.as_str())
                        && is_input_or_bidirectional(project.effective_pin(part, pin).1)
                        && seen_pins.insert(pin.number.as_str())
                })
                .map(|pin| pin.number.clone())
                .collect::<Vec<_>>()
        };
        let circuit = || unplaced_unit_circuit(reference, unit_id, ids, &by_unit, &unplaced_pins());
        let mut build_finding = || {
            let appearances = group_appearances.get_or_insert_with(|| placed.iter().map(|(_, at)| at.appearance()).collect());
            Finding {
                key: key.clone(),
                rule: UNPLACED_UNIT,
                severity: "warning",
                reference: reference.to_owned(),
                parts: ids.to_vec(),
                unit: unit_id.to_owned(),
                pins: unplaced_pins(),
                appearances: appearances.clone(),
            }
        };
        if screen.covers(&key, None, circuit, || waivers::Finding::UnitPlacement(build_finding())) {
            continue;
        }
        if listed {
            report.push(build_finding());
        } else {
            report.record_overflow(false);
        }
    }
}

/// Evaluate unit placement on `project`, stamped with `revision`, in resumable batches.
///
/// Read-only: changes no project data, revision or history. Single-unit parts are ignored.
/// Two runs on one revision produce identical findings in identical order.
/// Findings `screen` covers are left out.
pub(crate) async fn check(project: &Project, revision: u64, screen: &mut Screen<'_>, batch: &mut Batch) -> Report {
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
        check_group(&mut report, project, reference, parts, &by_part, screen, batch).await;
    }
    for part in unannotated {
        check_group(&mut report, project, part.reference(), &[part], &by_part, screen, batch).await;
    }
    report
}

#[cfg(test)]
#[path = "unit_placement_tests.rs"]
mod tests;
