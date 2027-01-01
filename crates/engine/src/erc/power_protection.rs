//! Power rail overcurrent protection ERC rule (`power_protection`).
//!
//! Checks that populated external connectors attached to declared DC supply rails have series
//! overcurrent protection (a fitted bundled `fuse` or a two-pin passive part with
//! `pcbcraft:overcurrent-protection = true`).
//!
//! Connector identity comes only from pinned bundled connector/header symbols
//! (`connector`, `header-3`, `header-4`, `header-6`, `header-8`, `header-2x3`) or an explicit
//! `pcbcraft:external-connector` boolean field (selected MPN specifications, or generic
//! `fixed_parameters` when no MPN is selected). Reference prefixes and net names are never guessed. Declared `0 V DC`
//! Earth return nets are skipped. Missing, stale, AC, conflicting, or non-return-referenced rail
//! voltages and DNP connectors are reported explicitly in `not_checked`.

use super::{
    power_tree::{PowerTree, Rail, ReturnState, VoltageInfo, VoltageRefInfo, VoltageStatus},
    waivers::{self, Screen},
};
use crate::{
    PartInstance, Project, SheetTarget,
    library::{
        self,
        parts::{Value, decimal as is_canonical_decimal, display_quantity},
    },
    no_connect::Appearance,
    part_instances::Selection,
    schematic::ElectricalType,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use uuid::Uuid;

/// Stable ERC rule identifier for power rail overcurrent protection.
pub const RULE_ID: &str = "power_protection";
/// Optional boolean part field marking a part as an external connector (`true`) or opting out (`false`).
pub const EXTERNAL_CONNECTOR_FIELD: &str = "pcbcraft:external-connector";
/// Optional boolean part field marking a two-pin passive part as series overcurrent protection.
pub const OVERCURRENT_PROTECTION_FIELD: &str = "pcbcraft:overcurrent-protection";

const MAX_LISTED: usize = 256;
const MAX_FUSE_HOPS: usize = 8;

/// Rail identity and stated voltage on a power-protection finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RailInfo {
    pub rail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_id: Option<Uuid>,
    pub name: String,
    pub voltage_volts: String,
}

/// One unprotected connection between a declared DC supply rail and an external connector.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub component: String,
    pub reference: String,
    pub value: String,
    pub terminals: Vec<String>,
    pub rail: RailInfo,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Why a connector-to-rail connection could not be checked for overcurrent protection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    PowerTreeUnavailable,
    DoNotPopulate,
    InvalidExternalConnector,
    MissingRailVoltage,
    ConflictingRailVoltage,
    ConflictingReferenceVoltage,
    RailVoltageNeedsReview,
    RailVoltageNotDc,
    RailVoltageNotToReturn,
}

/// One connector-to-rail connection that could not be checked.
#[derive(Clone, Debug, Serialize)]
pub struct NotChecked {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail_name: Option<String>,
    pub reason: Reason,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Snapshot-qualified power-protection report.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub total_protected: usize,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub not_checked: Vec<NotChecked>,
    pub total_not_checked: usize,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoolField {
    Missing,
    Value(bool),
    Invalid,
}

fn lookup_bool_selection(selection: &Selection, field: &str) -> BoolField {
    let value = match &selection.manufacturer {
        Some(manufacturer) => manufacturer.specifications.get(field),
        None => selection.resolved.definition.fixed_parameters.get(field),
    };
    match value {
        None => BoolField::Missing,
        Some(Value::Boolean { value }) => BoolField::Value(*value),
        Some(_) => BoolField::Invalid,
    }
}

fn lookup_bool(part: &PartInstance, field: &str) -> BoolField {
    part.part.as_ref().map_or(BoolField::Missing, |selection| lookup_bool_selection(selection, field))
}

fn is_bundled_connector(part: &PartInstance) -> bool {
    matches!(part.definition.id.as_str(), "connector" | "header-3" | "header-4" | "header-6" | "header-8" | "header-2x3")
        && library::compatibility::migration::matches_bundled_symbol(&part.definition)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectorClass {
    No,
    Yes,
    InvalidField,
}

fn classify_connector(part: &PartInstance) -> ConnectorClass {
    match lookup_bool(part, EXTERNAL_CONNECTOR_FIELD) {
        BoolField::Value(true) => ConnectorClass::Yes,
        BoolField::Value(false) => ConnectorClass::No,
        BoolField::Invalid => ConnectorClass::InvalidField,
        BoolField::Missing => {
            if is_bundled_connector(part) {
                ConnectorClass::Yes
            } else {
                ConnectorClass::No
            }
        }
    }
}

/// Whether `part` is a fitted two-pin passive overcurrent protection device (bundled `fuse` or
/// explicit `pcbcraft:overcurrent-protection = true`).
pub(super) fn is_fitted_overcurrent_protection(project: &Project, part: &PartInstance) -> bool {
    if part.metadata.attributes.do_not_populate {
        return false;
    }
    let [first, second] = part.definition.pins() else { return false };
    if project.effective_pin(part, first).1 != ElectricalType::Passive || project.effective_pin(part, second).1 != ElectricalType::Passive {
        return false;
    }
    match lookup_bool(part, OVERCURRENT_PROTECTION_FIELD) {
        BoolField::Value(v) => v,
        BoolField::Invalid => false,
        BoolField::Missing => part.definition.id == "fuse" && library::compatibility::migration::matches_bundled_symbol(&part.definition),
    }
}

/// Evaluate power rail overcurrent protection without editing the project.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// Evaluate power rail overcurrent protection, applying `screen`. Read-only.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let mut report = Report {
        project: project.id(),
        revision,
        total_protected: 0,
        findings: Vec::new(),
        total_findings: 0,
        not_checked: Vec::new(),
        total_not_checked: 0,
        truncated: false,
    };

    let tree = match project.power_tree(revision) {
        Ok(tree) => tree,
        Err(err) => {
            push_not_checked(&mut report, || NotChecked {
                component: None,
                reference: None,
                rail: None,
                rail_name: None,
                reason: Reason::PowerTreeUnavailable,
                message: format!("Power protection not checked: {err}"),
                appearances: Vec::new(),
            });
            return report;
        }
    };

    evaluate_tree(project, &tree, screen, &mut report);
    report.truncated = report.total_findings > report.findings.len() || report.total_not_checked > report.not_checked.len();
    report
}

fn push_not_checked(report: &mut Report, item: impl FnOnce() -> NotChecked) {
    report.total_not_checked += 1;
    if report.not_checked.len() < MAX_LISTED {
        report.not_checked.push(item());
    }
}

fn valid_rail_voltage<'a>(rail: &'a Rail, returns: &HashMap<Uuid, ReturnState>) -> Result<&'a str, Reason> {
    match rail.voltage_status {
        VoltageStatus::Missing => return Err(Reason::MissingRailVoltage),
        VoltageStatus::ConflictingClasses => return Err(Reason::ConflictingRailVoltage),
        VoltageStatus::Declared => {}
    }
    let Some(voltage) = rail.voltage.as_ref() else {
        return Err(Reason::MissingRailVoltage);
    };
    if voltage.review != "current" {
        return Err(Reason::RailVoltageNeedsReview);
    }
    if voltage.basis != "dc" {
        return Err(Reason::RailVoltageNotDc);
    }
    match &voltage.reference {
        VoltageRefInfo::Earth => {}
        VoltageRefInfo::Net { net, .. } => match returns.get(net) {
            Some(ReturnState::Unstated | ReturnState::Zero) => {}
            Some(ReturnState::Conflicting) => return Err(Reason::ConflictingReferenceVoltage),
            Some(ReturnState::Invalid) | None => return Err(Reason::RailVoltageNotToReturn),
        },
    }
    if !is_canonical_decimal(&voltage.magnitude.value) {
        return Err(Reason::MissingRailVoltage);
    }
    Ok(voltage.magnitude.value.as_str())
}

fn terminals_appearances(project: &Project, component_ordinal: u64, terminals: &[String]) -> Vec<Appearance> {
    let wanted: BTreeSet<&str> = terminals.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    for sheet in project.sheets.iter() {
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let Some(view) = project.for_sheet(target) else { continue };
        for symbol in view.symbols().iter().filter(|s| s.component == component_ordinal) {
            for (term, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                if wanted.contains(term.number()) {
                    out.push(Appearance { sheet: target, symbol: symbol.id(), at });
                }
            }
        }
    }
    if out.is_empty() { super::voltage_rating::appearances(project, component_ordinal) } else { out }
}

fn finding_key(comp_id: &str, rail_key: &str) -> String {
    let key = format!("{RULE_ID}/{comp_id}/{rail_key}");
    if key.len() <= waivers::MAX_KEY_LEN {
        key
    } else {
        format!("{RULE_ID}/long/{}", waivers::fingerprint(&[comp_id.to_owned(), rail_key.to_owned()]))
    }
}

/// Map non-return `PowerTree` supply rails and declared `0 V DC` Earth return nets to disjoint
/// electrical connectivity net indices.
pub(super) fn map_power_nets<'a>(project: &Project, tree: &'a PowerTree) -> (BTreeMap<usize, &'a Rail>, BTreeSet<usize>) {
    let electrical = project.borrowed_electrical_connectivity();
    let net_ids = project.persistent_net_ids().unwrap_or_default();
    let return_rails = tree.return_rails();

    let mut net_by_uuid = HashMap::<Uuid, usize>::new();
    for (idx, maybe_id) in net_ids.iter().enumerate() {
        if let Some(id) = maybe_id {
            net_by_uuid.insert(*id, idx);
        }
    }

    let mut owners = HashMap::<u64, u64>::new();
    for symbol in project.all_symbols() {
        owners.insert(symbol.ordinal, symbol.component);
    }
    let mut comp_term_net = HashMap::<(u64, String), usize>::new();
    for (net_idx, group) in electrical.nets.iter().enumerate() {
        for terminal in group {
            if let Some(&comp_ord) = owners.get(&terminal.symbol) {
                comp_term_net.entry((comp_ord, terminal.number().to_owned())).or_insert(net_idx);
            }
        }
    }

    let mut pin_hint_by_rail = HashMap::<&str, (u64, &str)>::new();
    let parse_ord = |id: &str| id.strip_prefix("component-").and_then(|s| s.parse::<u64>().ok());
    for src in &tree.sources {
        if let Some(ord) = parse_ord(&src.component) {
            for pin in &src.terminals {
                pin_hint_by_rail.entry(pin.rail.as_str()).or_insert((ord, pin.terminal.as_str()));
            }
        }
    }
    for conv in &tree.converters {
        if let Some(ord) = parse_ord(&conv.component) {
            for pin in conv.input_terminals.iter().chain(&conv.output_terminals) {
                pin_hint_by_rail.entry(pin.rail.as_str()).or_insert((ord, pin.terminal.as_str()));
            }
        }
    }
    for load in &tree.loads {
        if let Some(ord) = parse_ord(&load.component) {
            for pin in &load.terminals {
                pin_hint_by_rail.entry(pin.rail.as_str()).or_insert((ord, pin.terminal.as_str()));
            }
        }
    }
    for rail in &tree.rails {
        for ps in &rail.power_symbols {
            if let Some(ord) = parse_ord(&ps.component) {
                pin_hint_by_rail.entry(rail.rail.as_str()).or_insert((ord, ps.terminal.as_str()));
            }
        }
    }

    let mut supply_rails = BTreeMap::new();
    let mut return_nets = BTreeSet::new();
    for rail in &tree.rails {
        let net_idx = rail
            .net_id
            .and_then(|id| net_by_uuid.get(&id).copied())
            .or_else(|| pin_hint_by_rail.get(rail.rail.as_str()).and_then(|&(ord, term)| comp_term_net.get(&(ord, term.to_owned())).copied()));
        if return_rails.contains(rail.rail.as_str()) {
            if let Some(idx) = net_idx {
                return_nets.insert(idx);
            }
            continue;
        }
        if let Some(idx) = net_idx {
            supply_rails.insert(idx, rail);
        }
    }
    for r in &tree.reference_nets {
        if r.voltage_status == VoltageStatus::Declared
            && r.voltage.as_ref().is_some_and(VoltageInfo::is_current_zero_dc_earth)
            && let Some(idx) = r.net_id.and_then(|id| net_by_uuid.get(&id).copied())
            && !supply_rails.contains_key(&idx)
        {
            return_nets.insert(idx);
        }
    }
    (supply_rails, return_nets)
}

/// Whether following up to `MAX_FUSE_HOPS` fitted series fuses from `start_net` (without
/// re-entering `start_net`) reaches a net with a populated non-power-symbol `PowerOut` pin
/// belonging to a component other than `connector_ord`.
fn fuse_reaches_driven_net(
    start_net: usize,
    connector_ord: u64,
    fuse_neighbors: &BTreeMap<usize, BTreeSet<usize>>,
    power_out_on_net: &BTreeMap<usize, BTreeSet<u64>>,
) -> bool {
    let Some(first_hops) = fuse_neighbors.get(&start_net) else { return false };
    let mut visited = BTreeSet::from([start_net]);
    let mut queue = VecDeque::new();
    for &nb in first_hops {
        if visited.insert(nb) {
            queue.push_back((nb, 1usize));
        }
    }
    while let Some((net, depth)) = queue.pop_front() {
        if power_out_on_net.get(&net).is_some_and(|set| set.iter().any(|&other| other != connector_ord)) {
            return true;
        }
        if depth >= MAX_FUSE_HOPS {
            continue;
        }
        if let Some(next_hops) = fuse_neighbors.get(&net) {
            for &nb in next_hops {
                if visited.insert(nb) {
                    queue.push_back((nb, depth + 1));
                }
            }
        }
    }
    false
}

/// Whether following up to `MAX_FUSE_HOPS` fitted series fuses from `start_net` (without
/// re-entering `start_net`) reaches a supply rail or a net carrying a populated non-power-symbol,
/// non-fuse component other than `connector_ord`.
fn fuse_reaches_board_side(
    start_net: usize,
    connector_ord: u64,
    direct_rails: &BTreeSet<usize>,
    fuse_neighbors: &BTreeMap<usize, BTreeSet<usize>>,
    supply_rails: &BTreeMap<usize, &Rail>,
    non_fuse_components_on_net: &BTreeMap<usize, BTreeSet<u64>>,
) -> bool {
    let Some(first_hops) = fuse_neighbors.get(&start_net) else { return false };
    let mut visited = BTreeSet::from([start_net]);
    let mut queue = VecDeque::new();
    for &nb in first_hops {
        if visited.insert(nb) {
            queue.push_back((nb, 1usize));
        }
    }
    while let Some((net, depth)) = queue.pop_front() {
        if (supply_rails.contains_key(&net) && !direct_rails.contains(&net))
            || non_fuse_components_on_net.get(&net).is_some_and(|set| set.iter().any(|&other| other != connector_ord))
        {
            return true;
        }
        if depth >= MAX_FUSE_HOPS {
            continue;
        }
        if let Some(next_hops) = fuse_neighbors.get(&net) {
            for &nb in next_hops {
                if visited.insert(nb) {
                    queue.push_back((nb, depth + 1));
                }
            }
        }
    }
    false
}

enum ContactKind {
    Direct,
    Fused { unprotected: Vec<String> },
}

struct RailContact<'a> {
    rail: &'a Rail,
    net_idx: usize,
    terminals: Vec<String>,
    kind: ContactKind,
}

fn evaluate_tree(project: &Project, tree: &PowerTree, screen: &mut Screen, report: &mut Report) {
    let electrical = project.borrowed_electrical_connectivity();
    let (supply_rails, return_nets) = map_power_nets(project, tree);
    if supply_rails.is_empty() {
        return;
    }
    let returns = tree.return_states();

    let mut owners = HashMap::<u64, u64>::new();
    for symbol in project.all_symbols() {
        owners.insert(symbol.ordinal, symbol.component);
    }

    // Map each component to the nets its terminals touch, and track populated supply drivers,
    // loads, connectors, and non-fuse components per net (ignoring power symbols).
    let mut comp_nets = BTreeMap::<u64, BTreeMap<usize, BTreeSet<String>>>::new();
    let mut power_out_on_net = BTreeMap::<usize, BTreeSet<u64>>::new();
    let mut power_in_on_net = BTreeMap::<usize, BTreeSet<u64>>::new();
    let mut connectors_on_net = BTreeMap::<usize, BTreeSet<u64>>::new();
    let mut non_fuse_components_on_net = BTreeMap::<usize, BTreeSet<u64>>::new();
    let parts_by_ord: BTreeMap<u64, &PartInstance> = project.components().map(|p| (p.ordinal, p)).collect();
    let fitted_fuses: BTreeSet<u64> =
        parts_by_ord.iter().filter_map(|(&ord, &part)| is_fitted_overcurrent_protection(project, part).then_some(ord)).collect();

    // Index pin numbers once per definition instead of scanning a large part for each terminal.
    let mut pin_indices_by_def = HashMap::<usize, HashMap<&str, usize>>::new();
    for (net_idx, group) in electrical.nets.iter().enumerate() {
        for terminal in group {
            let Some(&comp_ord) = owners.get(&terminal.symbol) else { continue };
            let Some(&part) = parts_by_ord.get(&comp_ord) else { continue };
            comp_nets.entry(comp_ord).or_default().entry(net_idx).or_default().insert(terminal.number().to_owned());
            if part.metadata.attributes.do_not_populate {
                continue;
            }
            if classify_connector(part) == ConnectorClass::Yes {
                connectors_on_net.entry(net_idx).or_default().insert(comp_ord);
            }
            let pin_map = pin_indices_by_def
                .entry(std::sync::Arc::as_ptr(&part.definition) as usize)
                .or_insert_with(|| part.definition.pins().iter().enumerate().map(|(idx, pin)| (pin.number.as_str(), idx)).collect());
            if let Some(&idx) = pin_map.get(terminal.number()) {
                let pin = &part.definition.pins()[idx];
                if part.definition.power_terminal() == Some(pin.number.as_str()) {
                    continue;
                }
                if !fitted_fuses.contains(&comp_ord) {
                    non_fuse_components_on_net.entry(net_idx).or_default().insert(comp_ord);
                }
                let et = project.effective_pin(part, pin).1;
                match et {
                    ElectricalType::PowerOut => {
                        power_out_on_net.entry(net_idx).or_default().insert(comp_ord);
                    }
                    ElectricalType::PowerIn => {
                        power_in_on_net.entry(net_idx).or_default().insert(comp_ord);
                    }
                    _ => {}
                }
            }
        }
    }

    // Collect fitted series overcurrent protection edges between distinct non-return nets.
    let mut fuse_neighbors = BTreeMap::<usize, BTreeSet<usize>>::new();
    for &comp_ord in &fitted_fuses {
        let Some(&part) = parts_by_ord.get(&comp_ord) else { continue };
        let [first, second] = part.definition.pins() else { continue };
        let Some(nets) = comp_nets.get(&comp_ord) else { continue };
        let net_a = nets.iter().find_map(|(&n, terms)| terms.contains(&first.number).then_some(n));
        let net_b = nets.iter().find_map(|(&n, terms)| terms.contains(&second.number).then_some(n));
        if let (Some(a), Some(b)) = (net_a, net_b)
            && a != b
            && !return_nets.contains(&a)
            && !return_nets.contains(&b)
        {
            fuse_neighbors.entry(a).or_default().insert(b);
            fuse_neighbors.entry(b).or_default().insert(a);
        }
    }

    // Evaluate each connector in canonical component ordinal order.
    for (&comp_ord, &part) in &parts_by_ord {
        let class = classify_connector(part);
        if class == ConnectorClass::No {
            continue;
        }
        let Some(nets) = comp_nets.get(&comp_ord) else { continue };
        let comp_id = part.id();
        let reference = part.reference();
        let value = part.value();

        // Direct connections to non-return supply rails.
        let mut direct_rails = BTreeSet::<usize>::new();
        let mut rail_entries: Vec<RailContact<'_>> = nets
            .iter()
            .filter_map(|(&net_idx, terms)| {
                let &rail = supply_rails.get(&net_idx)?;
                direct_rails.insert(net_idx);
                Some(RailContact { rail, net_idx, terminals: terms.iter().cloned().collect(), kind: ContactKind::Direct })
            })
            .collect();
        // Group indirect contacts before checking voltage, so the same rail reached
        // through several pins or fuses gets one result with the relevant terminals.
        if class == ConnectorClass::Yes && !part.metadata.attributes.do_not_populate {
            let mut fused = BTreeMap::<usize, (BTreeSet<String>, BTreeSet<String>)>::new();
            for (&net_idx, terms) in nets {
                if direct_rails.contains(&net_idx) || !fuse_neighbors.contains_key(&net_idx) {
                    continue;
                }
                let other_connectors = connectors_on_net.get(&net_idx).is_some_and(|set| set.iter().any(|&other| other != comp_ord));
                let isolated = !other_connectors || fuse_reaches_driven_net(net_idx, comp_ord, &fuse_neighbors, &power_out_on_net);
                let mut visited = BTreeSet::from([net_idx]);
                let mut queue = VecDeque::from([(net_idx, 0usize)]);
                while let Some((cur, depth)) = queue.pop_front() {
                    if supply_rails.contains_key(&cur) {
                        if !direct_rails.contains(&cur) {
                            let (all_terms, unprotected) = fused.entry(cur).or_default();
                            all_terms.extend(terms.iter().cloned());
                            if !isolated {
                                unprotected.extend(terms.iter().cloned());
                            }
                        }
                        continue;
                    }
                    if depth < MAX_FUSE_HOPS
                        && let Some(next_hops) = fuse_neighbors.get(&cur)
                    {
                        for &nb in next_hops {
                            if visited.insert(nb) {
                                queue.push_back((nb, depth + 1));
                            }
                        }
                    }
                }
            }
            rail_entries.extend(fused.into_iter().map(|(net, (all_terms, unprotected))| RailContact {
                rail: supply_rails[&net],
                net_idx: net,
                terminals: all_terms.into_iter().collect(),
                kind: ContactKind::Fused { unprotected: unprotected.into_iter().collect() },
            }));
        }
        rail_entries.sort_by(|a, b| a.rail.name.cmp(&b.rail.name).then_with(|| a.rail.rail.cmp(&b.rail.rail)));

        for RailContact { rail, net_idx, terminals, kind } in rail_entries {
            let apps = |terms: &[String]| terminals_appearances(project, comp_ord, terms);
            if class == ConnectorClass::InvalidField {
                push_not_checked(report, || NotChecked {
                    component: Some(comp_id.clone()),
                    reference: Some(reference.to_owned()),
                    rail: Some(rail.rail.clone()),
                    rail_name: Some(rail.name.clone()),
                    reason: Reason::InvalidExternalConnector,
                    message: format!("{reference} on rail {} not checked: {EXTERNAL_CONNECTOR_FIELD} must be a boolean", rail.name),
                    appearances: apps(&terminals),
                });
                continue;
            }
            if part.metadata.attributes.do_not_populate {
                push_not_checked(report, || NotChecked {
                    component: Some(comp_id.clone()),
                    reference: Some(reference.to_owned()),
                    rail: Some(rail.rail.clone()),
                    rail_name: Some(rail.name.clone()),
                    reason: Reason::DoNotPopulate,
                    message: format!("{reference} on rail {} not checked: part is marked do not populate", rail.name),
                    appearances: apps(&terminals),
                });
                continue;
            }
            let rail_volts = match valid_rail_voltage(rail, &returns) {
                Ok(v) => v,
                Err(reason) => {
                    let why = match reason {
                        Reason::MissingRailVoltage => "rail voltage is not stated",
                        Reason::ConflictingRailVoltage => "rail has conflicting class working voltages",
                        Reason::ConflictingReferenceVoltage => "reference net has conflicting working voltages",
                        Reason::RailVoltageNeedsReview => "rail working voltage needs review",
                        Reason::RailVoltageNotDc => "rail working voltage is not DC",
                        Reason::RailVoltageNotToReturn => "rail working voltage is not referenced to earth or a 0 V return",
                        _ => "rail voltage unavailable",
                    };
                    push_not_checked(report, || NotChecked {
                        component: Some(comp_id.clone()),
                        reference: Some(reference.to_owned()),
                        rail: Some(rail.rail.clone()),
                        rail_name: Some(rail.name.clone()),
                        reason,
                        message: format!("{reference} on rail {} not checked: {why}", rail.name),
                        appearances: apps(&terminals),
                    });
                    continue;
                }
            };

            let terminals = match kind {
                ContactKind::Fused { unprotected } => {
                    if unprotected.is_empty() {
                        report.total_protected += 1;
                        continue;
                    }
                    unprotected
                }
                ContactKind::Direct => {
                    // A fitted series fuse protects the connector on this rail when no other populated
                    // supply driver (`power_out`) shares the connector's own net and either:
                    //   1. the fuse leads to a driven supply side (`power_out` on the far side of the
                    //      fuse — power symbols and `power_in` loads on the fused net do not cancel it),
                    //   2. or, on an undriven/input rail with no `power_out` across the fuse, the fuse
                    //      isolates this connector from the board side with no other connector or
                    //      `power_in` load sharing the connector's unfused net.
                    let other_power_out = power_out_on_net.get(&net_idx).is_some_and(|set| set.iter().any(|&other| other != comp_ord));
                    let protected_by_fuse = if other_power_out {
                        false
                    } else if fuse_reaches_driven_net(net_idx, comp_ord, &fuse_neighbors, &power_out_on_net) {
                        true
                    } else {
                        let other_power_in = power_in_on_net.get(&net_idx).is_some_and(|set| set.iter().any(|&other| other != comp_ord));
                        let other_connectors = connectors_on_net.get(&net_idx).is_some_and(|set| set.iter().any(|&other| other != comp_ord));
                        !other_power_in
                            && !other_connectors
                            && fuse_reaches_board_side(net_idx, comp_ord, &direct_rails, &fuse_neighbors, &supply_rails, &non_fuse_components_on_net)
                    };
                    if protected_by_fuse {
                        report.total_protected += 1;
                        continue;
                    }
                    terminals
                }
            };

            let key = finding_key(&comp_id, &rail.rail);
            let rail_disp = display_quantity(rail_volts, "V");
            let pin_text = if terminals.len() == 1 { format!("pin {}", terminals[0]) } else { format!("pins {}", terminals.join(", ")) };
            let message = format!("{reference} ({pin_text}) connects to rail {} ({rail_disp}) without series overcurrent protection", rail.name);
            let circuit = || {
                let mut parts = vec![RULE_ID.to_owned(), comp_id.clone(), rail.rail.clone(), rail_volts.to_owned()];
                parts.extend(terminals.iter().cloned());
                parts
            };
            let build = || Finding {
                key: key.clone(),
                rule: RULE_ID,
                severity: "warning",
                component: comp_id.clone(),
                reference: reference.to_owned(),
                value: value.to_owned(),
                terminals: terminals.clone(),
                rail: RailInfo { rail: rail.rail.clone(), net_id: rail.net_id, name: rail.name.clone(), voltage_volts: rail_volts.to_owned() },
                message: message.clone(),
                appearances: apps(&terminals),
            };
            if !screen.covers(&key, None, circuit, || waivers::Finding::PowerProtection(build())) {
                report.total_findings += 1;
                if report.findings.len() < MAX_LISTED {
                    report.findings.push(build());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
