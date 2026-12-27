//! Multi-unit consistency checks: part identity, value, footprint and shared-pin net agreement across units.

use super::{
    Batch,
    occurrences::{Claimant, Placed as PlacedSymbol, Scope},
    references,
    waivers::{self, Screen},
};
use crate::{
    PartInstance, Project, WireEndpoint,
    instances::ChannelNaming,
    schematic::Connectivity,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use uuid::Uuid;

/// Claimants disagree on the pinned symbol or selected part identity.
pub const UNIT_PART_MISMATCH: &str = "unit_part_mismatch";
/// Units claiming the same multi-unit reference carry different part values.
pub const UNIT_VALUE_MISMATCH: &str = "unit_value_mismatch";
/// Units claiming the same multi-unit reference carry different footprints.
pub const UNIT_FOOTPRINT_MISMATCH: &str = "unit_footprint_mismatch";
/// A shared pin drawn on multiple units of one multi-unit reference connects to different nets.
pub const SHARED_PIN_NET_CONFLICT: &str = "shared_pin_net_conflict";
/// Maximum detailed multi-unit findings retained per report; `total_findings` stays exact.
pub const MAX_FINDINGS: usize = 256;

pub use references::Appearance;

/// One multi-unit consistency error with deterministic ordering and navigation targets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub reference: String,
    pub parts: Vec<String>,
    pub units: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub part_labels: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub footprints: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nets: Vec<String>,
    pub appearances: Vec<Appearance>,
}

/// Read-only multi-unit consistency check output for one project revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

impl Report {
    /// Record one finding, keeping at most `MAX_FINDINGS` detailed rows while counting every hit.
    fn push(&mut self, finding: Finding) {
        self.total_findings += 1;
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(finding);
        } else {
            self.truncated = true;
        }
    }

    fn record_overflow(&mut self) {
        self.total_findings += 1;
        self.truncated = true;
    }
}

/// Unaliased connectivity graph with lazy, batched net display-name assignment so clean
/// schematics never run whole-project display naming or SHA-256 qualification.
struct SharedPinGraph {
    graph: Connectivity,
    wired_nets: HashSet<usize>,
    global_channel_nets: HashSet<usize>,
    display_names_assigned: bool,
}

impl SharedPinGraph {
    /// Compute qualified net display names once, in resumable batches, on the first reported conflict.
    async fn ensure_display_names(&mut self, project: &Project, batch: &mut Batch) {
        if !self.display_names_assigned {
            batch.pause().await;
            crate::nets::display::assign_batched(project, &mut self.graph, batch).await;
            self.display_names_assigned = true;
        }
    }

    /// Whether `net_index` on the repeated channel sheet is shared globally across channels
    /// via a global label or power symbol, matching [`Project::instance_netlist`].
    fn is_global_channel_net(&self, net_index: usize) -> bool {
        self.global_channel_nets.contains(&net_index)
    }
}

/// Identify one claimant by its pinned symbol and, when present, selected part and manufacturer/MPN.
///
/// Keep selection identity independent of package and value. Quote free-form manufacturer
/// fields so different field boundaries cannot produce the same label.
fn part_label(part: &PartInstance) -> String {
    let symbol = &part.definition;
    let mut label = format!("{}/{}@{}", symbol.library, symbol.id, symbol.revision);
    if let Some(selection) = &part.part {
        let definition = &selection.resolved.definition;
        label.push_str(&format!(" · {}/{}@{}", definition.library, definition.id, definition.revision));
        if let Some(maker) = &selection.manufacturer {
            label.push_str(&format!(" · {:?} {:?}", maker.manufacturer, maker.mpn));
        }
    }
    label
}

/// Build a deterministic finding key for a reference-level multi-unit mismatch that always
/// satisfies the ERC waiver key bounds.
fn group_finding_key(rule: &'static str, reference: &str, ids: &[String]) -> String {
    let id_bytes: usize = ids.iter().map(String::len).sum();
    let plain_len = rule.len() + 1 + reference.len() + 1 + id_bytes + ids.len().saturating_sub(1);
    if plain_len <= waivers::MAX_KEY_LEN && !reference.chars().any(char::is_control) {
        let mut key = String::with_capacity(plain_len);
        key.push_str(rule);
        key.push('/');
        key.push_str(reference);
        key.push('/');
        for (index, id) in ids.iter().enumerate() {
            if index > 0 {
                key.push(',');
            }
            key.push_str(id);
        }
        return key;
    }
    let identity: Vec<String> = std::iter::once(reference.to_owned()).chain(ids.iter().cloned()).collect();
    format!("{rule}/#{}", waivers::fingerprint(&identity))
}

/// Build a deterministic finding key for a shared-pin conflict from only the participating parts
/// and terminal number, keeping it within the ERC waiver key bounds.
fn shared_pin_key(participants: &[String], terminal: &str) -> String {
    let id_bytes: usize = participants.iter().map(String::len).sum();
    let plain_len = SHARED_PIN_NET_CONFLICT.len() + 1 + id_bytes + participants.len().saturating_sub(1) + 1 + terminal.len();
    if plain_len <= waivers::MAX_KEY_LEN && !terminal.chars().any(char::is_control) {
        let mut key = String::with_capacity(plain_len);
        key.push_str(SHARED_PIN_NET_CONFLICT);
        key.push('/');
        for (index, id) in participants.iter().enumerate() {
            if index > 0 {
                key.push(',');
            }
            key.push_str(id);
        }
        key.push('/');
        key.push_str(terminal);
        return key;
    }
    let identity: Vec<String> = participants.iter().cloned().chain(std::iter::once(terminal.to_owned())).collect();
    format!("{SHARED_PIN_NET_CONFLICT}/#{}", waivers::fingerprint(&identity))
}

/// Evaluate multi-unit consistency across all sheets of `project`. Read-only and deterministic.
///
/// Multi-unit parts sharing a case-sensitive annotated reference must agree on part, value and assigned
/// footprint. Any multi-unit part or shared reference whose shared logical pin is externally
/// connected on more than one unit must connect those appearances to the same net.
/// Findings `screen` covers are left out.
pub(super) async fn check(project: &Project, revision: u64, scope: &Scope<'_>, screen: &mut Screen<'_>, batch: &mut Batch) -> Report {
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };
    // A duplicate designator across circuits is an error, not a shared package or shared pin.
    let mut annotated = BTreeMap::new();
    let mut unannotated = Vec::new();
    // Discover multi-unit references first: a single-unit claimant may precede its
    // multi-unit peer, but single-unit-only duplicates belong to the reference rule.
    for part in scope.parts(project) {
        batch.item().await;
        if part.source.definition.units.len() > 1 {
            if references::is_unannotated(part.reference) {
                unannotated.push(part);
            } else {
                annotated.entry((part.reference, part.circuit)).or_insert_with(Vec::new);
            }
        }
    }
    if annotated.is_empty() && unannotated.is_empty() {
        return report;
    }
    let mut ordinals: HashSet<_> = unannotated.iter().map(|part| part.ordinal).collect();
    for part in scope.parts(project) {
        batch.item().await;
        if let Some(group) = annotated.get_mut(&(part.reference, part.circuit)) {
            group.push(part);
            ordinals.insert(part.ordinal);
        }
    }
    let by_part = scope.placements(project, |id| ordinals.contains(&id), batch).await;

    let mut needs_shared_pin_graph = false;
    for parts in annotated.values() {
        if parts_have_repeated_terminal(parts, &by_part, batch).await {
            needs_shared_pin_graph = true;
            break;
        }
    }
    if !needs_shared_pin_graph {
        for part in &unannotated {
            if parts_have_repeated_terminal(std::slice::from_ref(part), &by_part, batch).await {
                needs_shared_pin_graph = true;
                break;
            }
        }
    }

    let mut shared_graph = if needs_shared_pin_graph {
        batch.pause().await;
        let graph = project.build_unaliased_named_graph_batched(batch).await;
        // Match no_connect's external-connectivity definition so a bare format-7 internal
        // stacked contact on one unit is not treated as an external net conflict.
        let mut wired_nets = HashSet::new();
        for wire in project.sheets.iter().flat_map(|sheet| sheet.wires.iter()) {
            batch.item().await;
            wired_nets.extend(wire.terminals().into_iter().filter_map(|terminal| graph.net_index_for(terminal)));
        }
        let mut global_channel_nets = HashSet::new();
        if let Some(sheet) = scope.channel_sheet().and_then(|target| project.for_sheet(target)) {
            for label in sheet.net_labels() {
                batch.item().await;
                if label.style.global()
                    && let Some(index) = graph.overview_net_index(WireEndpoint::NetLabel(label.id))
                {
                    global_channel_nets.insert(index);
                }
            }
            for (end, _, _) in sheet.power_terminals() {
                batch.item().await;
                if let Some(index) = graph.overview_net_index(end) {
                    global_channel_nets.insert(index);
                }
            }
        }
        Some(SharedPinGraph { graph, wired_nets, global_channel_nets, display_names_assigned: false })
    } else {
        None
    };

    for ((reference, circuit_use), parts) in annotated {
        batch.item().await;
        if parts.len() >= 2 {
            let mut identities = BTreeSet::new();
            let mut values: BTreeSet<&str> = BTreeSet::new();
            let mut raw_footprints: BTreeSet<Option<String>> = BTreeSet::new();
            for part in &parts {
                batch.item().await;
                identities.insert(part_label(part.source));
                values.insert(part.source.value());
                raw_footprints.insert(footprint_label(project, part.source));
            }
            for (rule, distinct) in
                [(UNIT_PART_MISMATCH, identities.len()), (UNIT_VALUE_MISMATCH, values.len()), (UNIT_FOOTPRINT_MISMATCH, raw_footprints.len())]
            {
                if distinct < 2 {
                    continue;
                }
                let listed = report.findings.len() < MAX_FINDINGS;
                if !listed && !screen.watches() {
                    report.record_overflow();
                    continue;
                }
                let ids: Vec<String> = parts.iter().map(|part| part.id()).collect();
                let key = group_finding_key(rule, reference, &ids);
                let circuit = || {
                    let mut data = Vec::with_capacity(2 + parts.len() * 2);
                    data.push(reference.to_owned());
                    match rule {
                        UNIT_PART_MISMATCH => {
                            for part in &parts {
                                data.push(part.id());
                                data.push(part_label(part.source));
                            }
                        }
                        UNIT_VALUE_MISMATCH => {
                            for part in &parts {
                                data.push(part.id());
                                data.push(part.source.value().to_owned());
                            }
                        }
                        _ => {
                            for part in &parts {
                                data.push(part.id());
                                data.push(footprint_label(project, part.source).map_or_else(|| "none".to_owned(), |label| format!("some:{label}")));
                            }
                        }
                    }
                    if let Some((channel, _)) = scope.added_channel(circuit_use) {
                        data.push(channel.to_string());
                    }
                    data
                };
                let build_finding = || {
                    let symbols = collect_group_symbols(&parts, &by_part);
                    let mut finding = Finding {
                        key: key.clone(),
                        rule,
                        severity: "error",
                        reference: reference.to_owned(),
                        parts: ids.clone(),
                        units: distinct_units(&symbols),
                        appearances: symbol_appearances(&symbols),
                        part_labels: Vec::new(),
                        values: Vec::new(),
                        footprints: Vec::new(),
                        terminal: None,
                        nets: Vec::new(),
                    };
                    match rule {
                        UNIT_PART_MISMATCH => finding.part_labels.extend(identities.iter().cloned()),
                        UNIT_VALUE_MISMATCH => finding.values.extend(values.iter().map(|value| (*value).to_owned())),
                        _ => {
                            finding.footprints.extend(raw_footprints.iter().map(|label| label.as_deref().unwrap_or("(none)").to_owned()));
                            finding.footprints.sort();
                        }
                    }
                    finding
                };
                if screen.covers(&key, None, circuit, || waivers::Finding::MultiUnitConsistency(build_finding())) {
                    continue;
                }
                if listed {
                    report.push(build_finding());
                } else {
                    report.record_overflow();
                }
            }
        }
        if let Some(shared) = shared_graph.as_mut() {
            let group_symbols = collect_group_symbols(&parts, &by_part);
            if group_symbols.len() >= 2 {
                check_shared_pins(project, &mut report, reference, circuit_use, &group_symbols, scope, shared, screen, batch).await;
            }
        }
    }

    if let Some(shared) = shared_graph.as_mut() {
        for part in unannotated {
            batch.item().await;
            let Some(symbols) = by_part.get(&part.ordinal) else {
                continue;
            };
            if symbols.len() < 2 {
                continue;
            }
            let refs: Vec<&PlacedSymbol<'_>> = symbols.iter().collect();
            check_shared_pins(project, &mut report, part.reference, part.circuit, &refs, scope, shared, screen, batch).await;
        }
    }

    report
}

/// Return true if a group has at least two placed symbols and any terminal number appears twice.
async fn parts_have_repeated_terminal(parts: &[Claimant<'_>], by_part: &BTreeMap<u64, Vec<PlacedSymbol<'_>>>, batch: &mut Batch) -> bool {
    batch.item().await;
    let mut total_symbols = 0usize;
    for part in parts {
        batch.item().await;
        total_symbols += by_part.get(&part.ordinal).map_or(0, Vec::len);
    }
    if total_symbols < 2 {
        return false;
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for part in parts {
        let Some(symbols) = by_part.get(&part.ordinal) else {
            continue;
        };
        for placed in symbols {
            batch.item().await;
            for pin in placed.symbol.unit_definition().pins() {
                if !seen.insert(pin.number.as_str()) {
                    return true;
                }
            }
        }
    }
    false
}

/// Collect placed symbols for a reference group in deterministic `(part_ordinal, sheet_order, symbol_ordinal)` order.
fn collect_group_symbols<'a>(parts: &[Claimant<'_>], by_part: &'a BTreeMap<u64, Vec<PlacedSymbol<'a>>>) -> Vec<&'a PlacedSymbol<'a>> {
    let mut out = Vec::new();
    for part in parts {
        if let Some(symbols) = by_part.get(&part.ordinal) {
            out.extend(symbols.iter());
        }
    }
    out
}

fn distinct_units(symbols: &[&PlacedSymbol<'_>]) -> Vec<String> {
    symbols.iter().map(|placed| placed.symbol.unit_id().to_owned()).collect::<BTreeSet<_>>().into_iter().collect()
}

fn symbol_appearances(symbols: &[&PlacedSymbol<'_>]) -> Vec<Appearance> {
    symbols.iter().map(|placed| placed.appearance()).collect()
}

/// Canonical footprint identifier from the schematic package assignment, indexed board placement,
/// or selected part package, returning `None` when no footprint is assigned.
fn footprint_label(project: &Project, part: &PartInstance) -> Option<String> {
    if let Some(assignment) = project.package_assignments().get(&part.ordinal) {
        return Some(format!("{}/{}@{}", assignment.library, assignment.definition, assignment.definition_revision));
    }
    if let Some(footprint) = project.board.footprint_for_part_instance(part.ordinal) {
        return Some(match &footprint.library {
            Some(library) => format!("{library}/{}@{}", footprint.definition, footprint.definition_revision),
            None => format!("{}@{}", footprint.definition, footprint.definition_revision),
        });
    }
    part.part.as_ref().and_then(|selection| {
        selection
            .package
            .as_ref()
            .and_then(|id| selection.resolved.definition.packages.get(id))
            .map(|package| format!("{}/{}@{}", package.footprint.library, package.footprint.id, package.footprint.revision))
    })
}

/// Flag any terminal number drawn on multiple units whose externally connected appearances land
/// on two or more distinct nets in the unaliased connectivity graph.
#[allow(clippy::too_many_arguments)]
async fn check_shared_pins(
    project: &Project,
    report: &mut Report,
    reference: &str,
    circuit_use: Option<Uuid>,
    symbols: &[&PlacedSymbol<'_>],
    scope: &Scope<'_>,
    shared: &mut SharedPinGraph,
    screen: &mut Screen<'_>,
    batch: &mut Batch,
) {
    let mut by_terminal: BTreeMap<String, Vec<(usize, Appearance)>> = BTreeMap::new();
    for placed in symbols {
        batch.item().await;
        for (terminal, at) in placed.symbol.terminals().into_iter().zip(placed.symbol.pins()) {
            let Some(net_index) = shared.graph.net_index_for(terminal) else {
                continue;
            };
            if !shared.wired_nets.contains(&net_index) && shared.graph.net_names(net_index).is_empty() {
                continue;
            }
            by_terminal.entry(terminal.number().to_owned()).or_default().push((net_index, Appearance { at, ..placed.appearance() }));
        }
    }
    let naming = scope.channel_naming(circuit_use);
    let added = scope.added_channel(circuit_use);
    for (terminal, entries) in by_terminal {
        batch.item().await;
        let net_indices: BTreeSet<usize> = entries.iter().map(|(net_index, _)| *net_index).collect();
        if net_indices.len() < 2 {
            continue;
        }
        let listed = report.findings.len() < MAX_FINDINGS;
        if !listed && !screen.watches() {
            report.record_overflow();
            continue;
        }
        let mut seen_parts = HashSet::new();
        let mut participants = Vec::new();
        for (_, appearance) in &entries {
            if seen_parts.insert(appearance.part.as_str()) {
                participants.push(appearance.part.clone());
            }
        }
        let key = shared_pin_key(&participants, &terminal);
        shared.ensure_display_names(project, batch).await;
        let circuit = || {
            let net_fps: BTreeMap<usize, String> = net_indices
                .iter()
                .map(|&net_index| {
                    let is_global = shared.is_global_channel_net(net_index);
                    let mut names: Vec<String> = match naming {
                        Some((naming, channel)) if !is_global => {
                            shared.graph.net_names(net_index).iter().map(|name| naming.suffixed(name, channel)).collect()
                        }
                        _ => shared.graph.net_names(net_index).to_vec(),
                    };
                    names.sort();
                    let pins = scope.pins_on_net(project, &shared.graph, net_index, circuit_use, is_global);
                    (net_index, waivers::fingerprint(&waivers::counted(&names, pins)))
                })
                .collect();
            let mut per_entry: Vec<String> = Vec::with_capacity(2 + entries.len());
            per_entry.push(terminal.clone());
            for (net_index, appearance) in &entries {
                per_entry.push(format!("{}/{}/{}", appearance.part, appearance.unit, net_fps[net_index]));
            }
            if let Some((channel, _)) = added {
                per_entry.push(channel.to_string());
            }
            waivers::counted(&participants, per_entry)
        };
        let build_finding = || {
            let nets = resolved_net_names(&net_indices, shared, naming);
            let units: Vec<String> = entries.iter().map(|(_, appearance)| appearance.unit.clone()).collect::<BTreeSet<_>>().into_iter().collect();
            let appearances = entries.iter().map(|(_, appearance)| appearance.clone()).collect();
            Finding {
                key: key.clone(),
                rule: SHARED_PIN_NET_CONFLICT,
                severity: "error",
                reference: reference.to_owned(),
                parts: participants.clone(),
                units,
                part_labels: Vec::new(),
                values: Vec::new(),
                footprints: Vec::new(),
                terminal: Some(terminal.clone()),
                nets,
                appearances,
            }
        };
        if screen.covers(&key, None, circuit, || waivers::Finding::MultiUnitConsistency(build_finding())) {
            continue;
        }
        if listed {
            report.push(build_finding());
        } else {
            report.record_overflow();
        }
    }
}

/// Produce sorted, distinct readable names for each conflicting net index, applying the channel
/// suffix to local channel nets while leaving global channel nets and placeholders unsuffixed.
fn resolved_net_names(net_indices: &BTreeSet<usize>, shared: &SharedPinGraph, naming: Option<(&ChannelNaming, usize)>) -> Vec<String> {
    let base_names: Vec<(usize, String)> = net_indices
        .iter()
        .map(|&index| {
            let name = match shared.graph.borrowed_net_name(index) {
                Some(name) => match naming {
                    Some((naming, channel)) if !shared.is_global_channel_net(index) => naming.suffixed(name, channel),
                    _ => name.to_owned(),
                },
                None => format!("net-{}", index + 1),
            };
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
