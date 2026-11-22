//! Multi-unit consistency checks.
//!
//! Evaluates multi-unit parts within board scope:
//! - `unit_value_mismatch`: units sharing one annotated multi-unit reference with different values
//!   produce one error naming the units, values, parts, and placed appearances.
//! - `unit_footprint_mismatch`: units sharing one annotated multi-unit reference with different
//!   footprint assignments produce one error naming the units, footprints, parts, and appearances.
//! - `shared_pin_net_conflict`: a logical pin number drawn on two or more placed units of a
//!   multi-unit part (or across multi-unit parts sharing one annotated reference) connected to
//!   two or more distinct nets produces one error naming the terminal and every conflicting net.
//!   Leaving the duplicate drawing of a shared pin unconnected on another unit is not a conflict.

use crate::{
    PartInstance, Project, SheetTarget,
    erc::references,
    schematic::{Connectivity, Point, SymbolPlacement},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Rule id for units of one multi-unit reference disagreeing on value.
pub const UNIT_VALUE_MISMATCH: &str = "unit_value_mismatch";
/// Rule id for units of one multi-unit reference disagreeing on assigned footprint.
pub const UNIT_FOOTPRINT_MISMATCH: &str = "unit_footprint_mismatch";
/// Rule id for a shared pin number drawn across units and connected to different nets.
pub const SHARED_PIN_NET_CONFLICT: &str = "shared_pin_net_conflict";
/// Maximum detailed findings retained in one report; `total_findings` is always exact.
pub const MAX_FINDINGS: usize = 256;

/// One placed schematic unit or pin appearance referenced by a multi-unit finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Appearance {
    pub part: String,
    pub sheet: SheetTarget,
    pub symbol: String,
    pub unit: String,
    pub at: Point,
}

/// One multi-unit consistency finding.
///
/// Finding keys depend only on the rule id and stable identities, never report order:
/// - `unit_value_mismatch/<reference>/<part_1>,<part_2>,...`
/// - `unit_footprint_mismatch/<reference>/<part_1>,<part_2>,...`
/// - `shared_pin_net_conflict/<part_1>[,<part_2>,...]/<terminal>`
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub reference: String,
    pub parts: Vec<String>,
    pub units: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footprints: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nets: Vec<String>,
    pub appearances: Vec<Appearance>,
}

/// Snapshot-qualified multi-unit consistency check results.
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
}

struct PlacedSymbol<'a> {
    sheet: SheetTarget,
    symbol: &'a SymbolPlacement,
}

/// Collect every placed schematic symbol grouped by owning part ordinal, ordered by sheet
/// order and ascending symbol ordinal within each sheet.
fn placed_symbols_by_part(project: &Project) -> BTreeMap<u64, Vec<PlacedSymbol<'_>>> {
    let mut by_part: BTreeMap<u64, Vec<PlacedSymbol<'_>>> = BTreeMap::new();
    for sheet in project.sheets.iter() {
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let mut symbols: Vec<_> = sheet.symbols.iter().collect();
        symbols.sort_unstable_by_key(|symbol| symbol.ordinal);
        for symbol in symbols {
            by_part.entry(symbol.component).or_default().push(PlacedSymbol { sheet: target, symbol });
        }
    }
    by_part
}

/// Resolve a canonical, human-readable footprint identity for a part instance, if any.
fn footprint_label(project: &Project, part: &PartInstance) -> Option<String> {
    if let Some(assignment) = project.package_assignments().get(&part.ordinal) {
        return Some(format!("{}/{}@{}", assignment.library, assignment.definition, assignment.definition_revision));
    }
    if let Some(footprint) = project.board.footprints().iter().find(|footprint| footprint.component == part.ordinal) {
        return Some(match &footprint.library {
            Some(library) => format!("{library}/{}@{}", footprint.definition, footprint.definition_revision),
            None => footprint.definition.clone(),
        });
    }
    part.part
        .as_ref()
        .and_then(|selection| selection.package.as_ref().and_then(|id| selection.resolved.definition.packages.get(id)))
        .map(|package| format!("{}/{}@{}", package.footprint.library, package.footprint.id, package.footprint.revision))
}

fn distinct_units(symbols: &[&PlacedSymbol<'_>]) -> Vec<String> {
    symbols.iter().map(|placed| placed.symbol.unit_id().to_owned()).collect::<BTreeSet<_>>().into_iter().collect()
}

fn symbol_appearances(symbols: &[&PlacedSymbol<'_>]) -> Vec<Appearance> {
    symbols
        .iter()
        .map(|placed| Appearance {
            part: placed.symbol.component_id(),
            sheet: placed.sheet,
            symbol: placed.symbol.id(),
            unit: placed.symbol.unit_id().to_owned(),
            at: placed.symbol.position,
        })
        .collect()
}

/// Resolve distinct display names for conflicting unaliased nets in deterministic order.
fn resolved_net_names(net_indices: &BTreeSet<usize>, graph: &Connectivity) -> Vec<String> {
    let base_names: Vec<(usize, String)> = net_indices
        .iter()
        .map(|&index| {
            let name = graph.borrowed_net_name(index).map(str::to_owned).unwrap_or_else(|| format!("net-{}", index + 1));
            (index, name)
        })
        .collect();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, name) in &base_names {
        *counts.entry(name.as_str()).or_default() += 1;
    }
    let mut resolved: Vec<String> = base_names
        .iter()
        .map(|(index, name)| if counts.get(name.as_str()).copied().unwrap_or(0) > 1 { format!("{name} (#{})", index + 1) } else { name.clone() })
        .collect();
    resolved.sort();
    resolved
}

/// Report any logical terminal number drawn on multiple units of one part group that connects
/// to two or more distinct nets in the unaliased connectivity graph.
fn check_shared_pins(report: &mut Report, reference: &str, part_ids: &[String], symbols: &[&PlacedSymbol<'_>], graph: &Connectivity) {
    if symbols.len() < 2 {
        return;
    }
    let mut by_terminal: BTreeMap<String, Vec<(usize, Appearance)>> = BTreeMap::new();
    for placed in symbols {
        for (terminal, at) in placed.symbol.terminals().into_iter().zip(placed.symbol.pins()) {
            let Some(net_index) = graph.net_index_for(terminal) else {
                continue;
            };
            by_terminal.entry(terminal.number().to_owned()).or_default().push((
                net_index,
                Appearance {
                    part: placed.symbol.component_id(),
                    sheet: placed.sheet,
                    symbol: placed.symbol.id(),
                    unit: placed.symbol.unit_id().to_owned(),
                    at,
                },
            ));
        }
    }
    for (terminal, entries) in by_terminal {
        let net_indices: BTreeSet<usize> = entries.iter().map(|(net_index, _)| *net_index).collect();
        if net_indices.len() < 2 {
            continue;
        }
        let nets = resolved_net_names(&net_indices, graph);
        let units: Vec<String> = entries.iter().map(|(_, appearance)| appearance.unit.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        let key = format!("{SHARED_PIN_NET_CONFLICT}/{}/{terminal}", part_ids.join(","));
        let appearances =
            if report.findings.len() < MAX_FINDINGS { entries.into_iter().map(|(_, appearance)| appearance).collect() } else { Vec::new() };
        report.push(Finding {
            key,
            rule: SHARED_PIN_NET_CONFLICT,
            severity: "error",
            reference: reference.to_owned(),
            parts: part_ids.to_vec(),
            units,
            values: Vec::new(),
            footprints: Vec::new(),
            terminal: Some(terminal),
            nets,
            appearances,
        });
    }
}

/// Evaluate multi-unit consistency on `project`, stamped with `revision`.
///
/// Read-only: changes no project data, revision or history. Single-unit parts are ignored so
/// duplicate single-unit references remain reported only by `reference_designators`. Two runs
/// on one revision produce identical findings in identical order.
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
    let by_part = placed_symbols_by_part(project);
    let graph = project.build_unaliased_named_graph();

    for (reference, parts) in annotated {
        let ids: Vec<String> = parts.iter().map(|part| part.id()).collect();
        let group_symbols: Vec<&PlacedSymbol<'_>> = parts.iter().flat_map(|part| by_part.get(&part.ordinal).into_iter().flatten()).collect();
        let group_units = distinct_units(&group_symbols);
        if parts.len() >= 2 {
            let values: BTreeSet<String> = parts.iter().map(|part| part.value().to_owned()).collect();
            if values.len() >= 2 {
                let key = format!("{UNIT_VALUE_MISMATCH}/{reference}/{}", ids.join(","));
                let appearances = if report.findings.len() < MAX_FINDINGS { symbol_appearances(&group_symbols) } else { Vec::new() };
                report.push(Finding {
                    key,
                    rule: UNIT_VALUE_MISMATCH,
                    severity: "error",
                    reference: reference.to_owned(),
                    parts: ids.clone(),
                    units: group_units.clone(),
                    values: values.into_iter().collect(),
                    footprints: Vec::new(),
                    terminal: None,
                    nets: Vec::new(),
                    appearances,
                });
            }
            let raw_footprints: BTreeSet<Option<String>> = parts.iter().map(|part| footprint_label(project, part)).collect();
            if raw_footprints.len() >= 2 {
                let footprints: BTreeSet<String> = raw_footprints.into_iter().map(|fp| fp.unwrap_or_else(|| "(none)".to_owned())).collect();
                let key = format!("{UNIT_FOOTPRINT_MISMATCH}/{reference}/{}", ids.join(","));
                let appearances = if report.findings.len() < MAX_FINDINGS { symbol_appearances(&group_symbols) } else { Vec::new() };
                report.push(Finding {
                    key,
                    rule: UNIT_FOOTPRINT_MISMATCH,
                    severity: "error",
                    reference: reference.to_owned(),
                    parts: ids.clone(),
                    units: group_units,
                    values: Vec::new(),
                    footprints: footprints.into_iter().collect(),
                    terminal: None,
                    nets: Vec::new(),
                    appearances,
                });
            }
        }
        check_shared_pins(&mut report, reference, &ids, &group_symbols, &graph);
    }

    for part in unannotated {
        let ids = vec![part.id()];
        let group_symbols: Vec<&PlacedSymbol<'_>> = by_part.get(&part.ordinal).into_iter().flatten().collect();
        check_shared_pins(&mut report, part.reference(), &ids, &group_symbols, &graph);
    }

    report
}
