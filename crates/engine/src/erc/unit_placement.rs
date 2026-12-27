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
    waivers::{self, Screen},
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
/// Added-channel claimants also bind to their circuit-use identity so a later expansion that
/// reuses numeric IDs does not inherit the waiver.
fn duplicate_unit_circuit(
    scope: &Scope<'_>,
    reference: &str,
    unit: &str,
    ids: &[String],
    claimants: &[(Claimant<'_>, &Placed<'_>)],
) -> Vec<String> {
    let mut data = Vec::with_capacity(5 + ids.len() + claimants.len());
    data.push(reference.to_owned());
    data.push(unit.to_owned());
    data.push(ids.len().to_string());
    data.extend(ids.iter().cloned());
    data.push(claimants.len().to_string());
    data.extend(claimants.iter().map(|(part, at)| format!("{}/{}/{}", at.sheet.id(), part.id(), at.symbol.id())));
    if let Some((circuit, _)) = claimants.first().and_then(|(part, _)| scope.added_channel(part.circuit)) {
        data.push(circuit.to_string());
    }
    data
}

/// Circuit fingerprint inputs for an unplaced-unit waiver: reference, unit, group part IDs,
/// placed unit IDs and the unit's own undrawn input/bidirectional pins.
/// Added-channel groups also bind to their circuit-use identity so a later expansion that
/// reuses numeric IDs does not inherit the waiver.
fn unplaced_unit_circuit(
    scope: &Scope<'_>,
    circuit: Option<uuid::Uuid>,
    reference: &str,
    unit: &str,
    ids: &[String],
    by_unit: &BTreeMap<&str, Vec<(Claimant<'_>, &Placed<'_>)>>,
    pins: &[String],
) -> Vec<String> {
    let mut data = Vec::with_capacity(6 + ids.len() + by_unit.len() + pins.len());
    data.push(reference.to_owned());
    data.push(unit.to_owned());
    data.push(ids.len().to_string());
    data.extend(ids.iter().cloned());
    data.push(by_unit.len().to_string());
    data.extend(by_unit.keys().map(|placed_unit| (*placed_unit).to_owned()));
    data.push(pins.len().to_string());
    data.extend(pins.iter().cloned());
    if let Some((channel, _)) = scope.added_channel(circuit) {
        data.push(channel.to_string());
    }
    data
}

/// Check one group of parts that share a reference (or one unannotated part).
#[allow(clippy::too_many_arguments)]
async fn check_group(
    report: &mut Report,
    project: &Project,
    scope: &Scope<'_>,
    reference: &str,
    parts: &[Claimant<'_>],
    by_part: &BTreeMap<u64, Vec<Placed<'_>>>,
    screen: &mut Screen<'_>,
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
        let listed = report.keeps_detail();
        if !listed && !screen.watches() {
            report.record_overflow(true);
            continue;
        }
        let ordinals: BTreeSet<u64> = claimants.iter().map(|(part, _)| part.ordinal).collect();
        let ids: Vec<String> = ordinals.iter().map(|ordinal| format!("component-{ordinal}")).collect();
        let key = finding_key(DUPLICATE_UNIT, &ids, unit);
        let circuit = || duplicate_unit_circuit(scope, reference, unit, &ids, claimants);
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
        let group_circuit = parts.first().and_then(|part| part.circuit);
        let circuit = || unplaced_unit_circuit(scope, group_circuit, reference, unit_id, ids, &by_unit, &unplaced_pins());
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
pub(super) async fn check(project: &Project, revision: u64, scope: &Scope<'_>, screen: &mut Screen<'_>, batch: &mut Batch) -> Report {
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
        check_group(&mut report, project, scope, reference, parts, &by_part, screen, batch).await;
    }
    for part in unannotated {
        check_group(&mut report, project, scope, part.reference, &[part], &by_part, screen, batch).await;
    }
    report
}

#[cfg(test)]
#[path = "unit_placement_tests.rs"]
mod tests;
