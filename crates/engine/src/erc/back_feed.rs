//! Supply rail back-feed path ERC rule (`back_feed`).
//!
//! Traces directed diode and MOSFET intrinsic body-diode conduction paths (optionally through
//! series fuses or ferrite beads) between distinct non-return supply rails in the schematic
//! power tree.
//!
//! Device identity comes strictly from explicit `SimulationModel::Diode` bindings or pinned
//! bundled symbols (`diode`, `schottky-diode`, `zener-diode`, `led`, `photodiode`, `pmos`,
//! `nmos`, `fuse`, `ferrite-bead`, plus `pcbcraft:overcurrent-protection = true`). Reference
//! prefixes and net names are never guessed. Declared `0 V DC` Earth return nets are never
//! treated as supply rails or intermediate hops. Paths do not transit through a third supply
//! rail. When either endpoint rail lacks a valid current DC working voltage, an explicit
//! `not_checked` entry is emitted.

use super::{
    power_protection::{is_fitted_overcurrent_protection, map_supply_rails},
    power_tree::{PowerTree, Rail, VoltageInfo, VoltageRefInfo, VoltageStatus},
    waivers::{self, Screen},
};
use crate::{
    PartInstance, Project, SheetTarget,
    library::{
        self, SimulationModel,
        parts::{decimal as is_canonical_decimal, display_quantity},
    },
    no_connect::Appearance,
    schematic::ElectricalType,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use uuid::Uuid;

/// Stable ERC rule identifier for supply rail back-feed paths.
pub const RULE_ID: &str = "back_feed";

const MAX_LISTED: usize = 256;
const MAX_PATH_HOPS: usize = 8;

/// Rail identity and stated voltage on a back-feed finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RailInfo {
    pub rail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_id: Option<Uuid>,
    pub name: String,
    pub voltage_volts: String,
}

/// One directed component hop along a back-feed path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PathHop {
    pub component: String,
    pub reference: String,
    pub value: String,
    /// `"diode"`, `"mosfet_body_diode"`, `"fuse"`, or `"ferrite_bead"`.
    pub kind: &'static str,
    pub from_terminal: String,
    pub to_terminal: String,
}

/// One directed back-feed path between two distinct declared DC supply rails.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub from_rail: RailInfo,
    pub to_rail: RailInfo,
    pub path: Vec<PathHop>,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Why a candidate back-feed path could not be checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    PowerTreeUnavailable,
    MissingRailVoltage,
    ConflictingRailVoltage,
    RailVoltageNeedsReview,
    RailVoltageNotDc,
    RailVoltageNotToReturn,
}

/// One candidate back-feed path whose endpoint rails could not be verified.
#[derive(Clone, Debug, Serialize)]
pub struct NotChecked {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_rail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_rail_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_rail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_rail_name: Option<String>,
    pub reason: Reason,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Snapshot-qualified back-feed report.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub not_checked: Vec<NotChecked>,
    pub total_not_checked: usize,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReturnState {
    Unstated,
    Zero,
    NonZero,
}

#[derive(Clone, Debug)]
struct DirectedEdge {
    to_net: usize,
    comp_ord: u64,
    comp_id: String,
    reference: String,
    value: String,
    kind: &'static str,
    is_diode: bool,
    from_terminal: String,
    to_terminal: String,
}

/// Evaluate supply rail back-feed paths without editing the project.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// Evaluate supply rail back-feed paths, applying `screen`. Read-only.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let mut report = Report {
        project: project.id(),
        revision,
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
                from_rail: None,
                from_rail_name: None,
                to_rail: None,
                to_rail_name: None,
                reason: Reason::PowerTreeUnavailable,
                message: format!("Back-feed paths not checked: {err}"),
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

fn return_states(tree: &PowerTree) -> HashMap<Uuid, ReturnState> {
    let mut states = HashMap::new();
    let classify = |voltage: Option<&VoltageInfo>| match voltage {
        None => ReturnState::Unstated,
        Some(v) if v.is_current_zero_dc_earth() => ReturnState::Zero,
        Some(_) => ReturnState::NonZero,
    };
    for r in &tree.reference_nets {
        if let Some(id) = r.net_id {
            states.insert(id, classify(r.voltage.as_ref()));
        }
    }
    for r in &tree.rails {
        if let Some(id) = r.net_id {
            states.entry(id).or_insert_with(|| classify(r.voltage.as_ref()));
        }
    }
    states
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
        VoltageRefInfo::Net { net, .. } => {
            if !matches!(returns.get(net), Some(&ReturnState::Unstated | &ReturnState::Zero)) {
                return Err(Reason::RailVoltageNotToReturn);
            }
        }
    }
    if !is_canonical_decimal(&voltage.magnitude.value) {
        return Err(Reason::MissingRailVoltage);
    }
    Ok(voltage.magnitude.value.as_str())
}

fn diode_terminals(part: &PartInstance) -> Option<(&'static str, String, String)> {
    if let Some(binding) = &part.definition.simulation {
        if binding.model == SimulationModel::Diode
            && let [anode, cathode] = binding.terminals.as_slice()
        {
            return Some(("diode", anode.clone(), cathode.clone()));
        }
        return None;
    }
    if !library::compatibility::migration::matches_bundled_symbol(&part.definition) {
        return None;
    }
    match part.definition.id.as_str() {
        "diode" | "schottky-diode" | "zener-diode" | "photodiode" => Some(("diode", "2".into(), "1".into())),
        "led" => Some(("diode", "1".into(), "2".into())),
        // Intrinsic body diodes: PMOS conducts Drain (3) -> Source (2); NMOS conducts Source (2) -> Drain (3).
        "pmos" => Some(("mosfet_body_diode", "3".into(), "2".into())),
        "nmos" => Some(("mosfet_body_diode", "2".into(), "3".into())),
        _ => None,
    }
}

fn is_fitted_ferrite_bead(project: &Project, part: &PartInstance) -> bool {
    if part.metadata.attributes.do_not_populate {
        return false;
    }
    let [first, second] = part.definition.pins() else { return false };
    project.effective_pin(part, first).1 == ElectricalType::Passive
        && project.effective_pin(part, second).1 == ElectricalType::Passive
        && part.definition.simulation.is_none()
        && part.definition.id == "ferrite-bead"
        && library::compatibility::migration::matches_bundled_symbol(&part.definition)
}

fn hop_appearances(project: &Project, hops: &[DirectedEdge]) -> Vec<Appearance> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::<(SheetTarget, String, i64, i64)>::new();
    for hop in hops {
        let wanted = [hop.from_terminal.as_str(), hop.to_terminal.as_str()];
        for sheet in project.sheets.iter() {
            let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            let Some(view) = project.for_sheet(target) else { continue };
            for symbol in view.symbols().iter().filter(|s| s.component == hop.comp_ord) {
                for (term, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                    if wanted.contains(&term.number()) && seen.insert((target, symbol.id(), at.x_nm, at.y_nm)) {
                        out.push(Appearance { sheet: target, symbol: symbol.id(), at });
                    }
                }
            }
        }
    }
    if out.is_empty()
        && let Some(first) = hops.first()
    {
        return super::voltage_rating::appearances(project, first.comp_ord);
    }
    out
}

fn finding_key(from_rail: &str, to_rail: &str) -> String {
    let key = format!("{RULE_ID}/{from_rail}/{to_rail}");
    if key.len() <= waivers::MAX_KEY_LEN {
        key
    } else {
        format!("{RULE_ID}/long/{}", waivers::fingerprint(&[from_rail.to_owned(), to_rail.to_owned()]))
    }
}

fn map_return_nets(project: &Project, tree: &PowerTree) -> BTreeSet<usize> {
    let electrical = project.borrowed_electrical_connectivity();
    let net_ids = project.persistent_net_ids().unwrap_or_default();
    let return_rails = tree.return_rails();
    let mut return_uuids = BTreeSet::<Uuid>::new();
    for rail in &tree.rails {
        if return_rails.contains(rail.rail.as_str())
            && let Some(id) = rail.net_id
        {
            return_uuids.insert(id);
        }
    }
    for r in &tree.reference_nets {
        if r.voltage.as_ref().is_some_and(VoltageInfo::is_current_zero_dc_earth)
            && let Some(id) = r.net_id
        {
            return_uuids.insert(id);
        }
    }
    let mut nets = BTreeSet::new();
    for (idx, maybe_id) in net_ids.iter().enumerate() {
        if maybe_id.is_some_and(|id| return_uuids.contains(&id)) {
            nets.insert(idx);
        }
    }
    let _ = electrical;
    nets
}

fn evaluate_tree(project: &Project, tree: &PowerTree, screen: &mut Screen, report: &mut Report) {
    let electrical = project.borrowed_electrical_connectivity();
    let supply_rails = map_supply_rails(project, tree);
    if supply_rails.len() < 2 {
        return;
    }
    let return_nets = map_return_nets(project, tree);
    let returns = return_states(tree);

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

    let mut adj = BTreeMap::<usize, Vec<DirectedEdge>>::new();
    let parts_by_ord: BTreeMap<u64, &PartInstance> = project.components().map(|p| (p.ordinal, p)).collect();
    for (&comp_ord, &part) in &parts_by_ord {
        if part.metadata.attributes.do_not_populate {
            continue;
        }
        let comp_id = part.id();
        let reference = part.reference().to_owned();
        let value = part.value().to_owned();

        if let Some((kind, from_t, to_t)) = diode_terminals(part) {
            let net_from = comp_term_net.get(&(comp_ord, from_t.clone())).copied();
            let net_to = comp_term_net.get(&(comp_ord, to_t.clone())).copied();
            if let (Some(a), Some(b)) = (net_from, net_to)
                && a != b
                && !return_nets.contains(&a)
                && !return_nets.contains(&b)
            {
                adj.entry(a).or_default().push(DirectedEdge {
                    to_net: b,
                    comp_ord,
                    comp_id,
                    reference,
                    value,
                    kind,
                    is_diode: true,
                    from_terminal: from_t,
                    to_terminal: to_t,
                });
            }
            continue;
        }

        let series_kind = if is_fitted_overcurrent_protection(project, part) {
            Some("fuse")
        } else if is_fitted_ferrite_bead(project, part) {
            Some("ferrite_bead")
        } else {
            None
        };
        if let Some(kind) = series_kind
            && let [first, second] = part.definition.pins()
        {
            let net_a = comp_term_net.get(&(comp_ord, first.number.clone())).copied();
            let net_b = comp_term_net.get(&(comp_ord, second.number.clone())).copied();
            if let (Some(a), Some(b)) = (net_a, net_b)
                && a != b
                && !return_nets.contains(&a)
                && !return_nets.contains(&b)
            {
                adj.entry(a).or_default().push(DirectedEdge {
                    to_net: b,
                    comp_ord,
                    comp_id: comp_id.clone(),
                    reference: reference.clone(),
                    value: value.clone(),
                    kind,
                    is_diode: false,
                    from_terminal: first.number.clone(),
                    to_terminal: second.number.clone(),
                });
                adj.entry(b).or_default().push(DirectedEdge {
                    to_net: a,
                    comp_ord,
                    comp_id,
                    reference,
                    value,
                    kind,
                    is_diode: false,
                    from_terminal: second.number.clone(),
                    to_terminal: first.number.clone(),
                });
            }
        }
    }

    for edges in adj.values_mut() {
        edges.sort_by(|a, b| {
            a.comp_ord
                .cmp(&b.comp_ord)
                .then_with(|| a.from_terminal.cmp(&b.from_terminal))
                .then_with(|| a.to_terminal.cmp(&b.to_terminal))
                .then_with(|| a.to_net.cmp(&b.to_net))
        });
    }

    let mut ordered_starts: Vec<(usize, &Rail)> = supply_rails.iter().map(|(&n, &r)| (n, r)).collect();
    ordered_starts.sort_by(|(_, a), (_, b)| a.name.cmp(&b.name).then_with(|| a.rail.cmp(&b.rail)));

    for (start_net, from_rail) in ordered_starts {
        // BFS from `start_net` for shortest paths containing at least one diode/body-diode hop
        // to another distinct supply rail, without transiting through any third supply rail.
        let mut found_paths = BTreeMap::<usize, Vec<DirectedEdge>>::new();
        let mut queue = VecDeque::<(usize, bool, Vec<DirectedEdge>)>::new();
        let mut visited_state = BTreeSet::<(usize, bool)>::new();
        queue.push_back((start_net, false, Vec::new()));
        visited_state.insert((start_net, false));

        while let Some((cur_net, has_diode, path)) = queue.pop_front() {
            if path.len() >= MAX_PATH_HOPS {
                continue;
            }
            let Some(edges) = adj.get(&cur_net) else { continue };
            for edge in edges {
                if edge.to_net == start_net || path.iter().any(|h| h.comp_ord == edge.comp_ord) {
                    continue;
                }
                let next_diode = has_diode || edge.is_diode;
                let mut next_path = path.clone();
                next_path.push(edge.clone());

                if supply_rails.contains_key(&edge.to_net) {
                    if next_diode {
                        found_paths.entry(edge.to_net).or_insert(next_path);
                    }
                    // Never transit through another supply rail.
                    continue;
                }

                if visited_state.insert((edge.to_net, next_diode)) {
                    queue.push_back((edge.to_net, next_diode, next_path));
                }
            }
        }

        let mut targets: Vec<(&Rail, Vec<DirectedEdge>)> =
            found_paths.into_iter().filter_map(|(net, path)| supply_rails.get(&net).map(|&r| (r, path))).collect();
        targets.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name).then_with(|| a.rail.cmp(&b.rail)));

        for (to_rail, hops) in targets {
            let apps = || hop_appearances(project, &hops);
            let from_volts = match valid_rail_voltage(from_rail, &returns) {
                Ok(v) => v,
                Err(reason) => {
                    push_not_checked(report, || NotChecked {
                        from_rail: Some(from_rail.rail.clone()),
                        from_rail_name: Some(from_rail.name.clone()),
                        to_rail: Some(to_rail.rail.clone()),
                        to_rail_name: Some(to_rail.name.clone()),
                        reason,
                        message: format!(
                            "Back-feed path {} -> {} not checked: source rail {} voltage unavailable",
                            from_rail.name, to_rail.name, from_rail.name
                        ),
                        appearances: apps(),
                    });
                    continue;
                }
            };
            let to_volts = match valid_rail_voltage(to_rail, &returns) {
                Ok(v) => v,
                Err(reason) => {
                    push_not_checked(report, || NotChecked {
                        from_rail: Some(from_rail.rail.clone()),
                        from_rail_name: Some(from_rail.name.clone()),
                        to_rail: Some(to_rail.rail.clone()),
                        to_rail_name: Some(to_rail.name.clone()),
                        reason,
                        message: format!(
                            "Back-feed path {} -> {} not checked: target rail {} voltage unavailable",
                            from_rail.name, to_rail.name, to_rail.name
                        ),
                        appearances: apps(),
                    });
                    continue;
                }
            };

            let key = finding_key(&from_rail.rail, &to_rail.rail);
            let from_disp = display_quantity(from_volts, "V");
            let to_disp = display_quantity(to_volts, "V");
            let hop_desc = hops
                .iter()
                .map(|h| format!("{} ({}->{})", h.reference, h.from_terminal, h.to_terminal))
                .collect::<Vec<_>>()
                .join(" -> ");
            let message = format!(
                "Back-feed path from {} ({from_disp}) to {} ({to_disp}) through {hop_desc}",
                from_rail.name, to_rail.name
            );
            let path_hops: Vec<PathHop> = hops
                .iter()
                .map(|h| PathHop {
                    component: h.comp_id.clone(),
                    reference: h.reference.clone(),
                    value: h.value.clone(),
                    kind: h.kind,
                    from_terminal: h.from_terminal.clone(),
                    to_terminal: h.to_terminal.clone(),
                })
                .collect();
            let circuit = || {
                let mut parts = vec![
                    RULE_ID.to_owned(),
                    from_rail.rail.clone(),
                    from_volts.to_owned(),
                    to_rail.rail.clone(),
                    to_volts.to_owned(),
                ];
                for h in &hops {
                    parts.push(format!("{}:{}:{}->{}", h.comp_id, h.kind, h.from_terminal, h.to_terminal));
                }
                parts
            };
            let build = || Finding {
                key: key.clone(),
                rule: RULE_ID,
                severity: "warning",
                from_rail: RailInfo {
                    rail: from_rail.rail.clone(),
                    net_id: from_rail.net_id,
                    name: from_rail.name.clone(),
                    voltage_volts: from_volts.to_owned(),
                },
                to_rail: RailInfo {
                    rail: to_rail.rail.clone(),
                    net_id: to_rail.net_id,
                    name: to_rail.name.clone(),
                    voltage_volts: to_volts.to_owned(),
                },
                path: path_hops.clone(),
                message: message.clone(),
                appearances: apps(),
            };
            if !screen.covers(&key, None, circuit, || waivers::Finding::BackFeed(build())) {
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