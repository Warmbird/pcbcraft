//! Common logical terminal indexing and deterministic net finding order for driver checks.
//!
//! Every listed drawing names the sheet occurrence it resolves in, root first. The project's own
//! single-use model reports its native nets. An expanded channel model ([`Instances`]) is resolved
//! through [`Project::instance_netlist`]: each repeated use reports its own local nets and
//! component instances, while a shared global net stays one finding across every use.

use super::{
    undriven_input::{MAX_FINDINGS, MAX_PINS_PER_FINDING},
    waivers::{self, Screen},
};
use crate::{
    Project, SheetTarget,
    instances::{ComponentInstance, Instances},
    netlist::Netlist,
    no_connect,
    schematic::{ElectricalType, PartInstance, Point},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// One drawing of a logical pin, in the sheet occurrence that resolves it.
#[derive(Clone, Debug, Serialize)]
pub struct PinAppearance {
    pub sheet: SheetTarget,
    pub symbol: String,
    pub at: Point,
    /// Sheet occurrence IDs from the root sheet down to this drawing's occurrence. Repeated uses
    /// of one sheet share `sheet`, `symbol` and `at`; only this path tells them apart.
    pub occurrence: Vec<Uuid>,
}

/// One logical pin, in canonical component and terminal order.
#[derive(Clone, Debug, Serialize)]
pub struct NetPin {
    pub target: no_connect::Target,
    pub reference: String,
    pub electrical_type: ElectricalType,
    pub appearances: Vec<PinAppearance>,
}

/// A repeated use's own instance of a drawn component.
#[derive(Clone, Copy)]
struct Repeat<'a> {
    part: &'a ComponentInstance,
}

/// One deduplicated logical terminal on a resolved net.
#[derive(Clone, Copy)]
pub(super) struct LogicalPin<'a> {
    part: &'a PartInstance,
    pin_number: &'a str,
    pub(super) electrical_type: ElectricalType,
    /// The repeated use's instance of `part`, or `None` for the drawn component itself.
    repeat: Option<Repeat<'a>>,
}

impl LogicalPin<'_> {
    /// The component pin type for contention checks. A power symbol's terminal only names the net.
    pub(super) fn component_type(&self) -> Option<ElectricalType> {
        (self.part.definition.power_terminal() != Some(self.pin_number)).then_some(self.electrical_type)
    }

    /// The addressed component: a repeated use's instance, otherwise the drawn component.
    fn part_id(&self) -> String {
        match self.repeat {
            Some(repeat) => format!("component-{}", repeat.part.id),
            None => self.part.id(),
        }
    }

    /// The designator of the addressed component.
    fn reference(&self) -> &str {
        match self.repeat {
            Some(repeat) => &repeat.part.reference,
            None => self.part.reference(),
        }
    }
}

type Order = (u64, usize);

/// Where each of the wanted terminals is drawn, with the sheet and symbol it is ordered by.
type Locations = BTreeMap<Order, Vec<(SheetTarget, u64, no_connect::Appearance)>>;

pub(super) struct Net {
    pub key: String,
    pub id: Option<uuid::Uuid>,
    pub name: String,
    pub names: Vec<String>,
    pub pins: Vec<NetPin>,
    pub total: usize,
}

pub(super) enum NetScope {
    All,
    WiredOrNamed,
}

/// An expanded channel model, resolved once against the drawing it repeats.
pub(super) struct Expansion<'a> {
    netlist: Netlist,
    /// Component instances of repeated uses, by instance ID.
    repeats: BTreeMap<u64, Repeat<'a>>,
    /// Repeated occurrences by circuit use and sheet definition.
    occurrences: BTreeMap<(Uuid, Uuid), Uuid>,
    /// Root-first paths of every occurrence in the model.
    paths: BTreeMap<Uuid, Vec<Uuid>>,
}

impl<'a> Expansion<'a> {
    /// Validate `records` against `project`. The project's own single-use model needs no
    /// expansion, so its findings stay those of the native rule.
    pub(super) fn resolve(project: &Project, records: &'a Instances) -> Result<Option<Self>, String> {
        if *records == project.sheet_instances() {
            return Ok(None);
        }
        let netlist = project.instance_netlist(records)?;
        let native: BTreeSet<_> = project.occurrence_instances().sheet_occurrences.into_iter().map(|record| record.id).collect();
        let paths = records.occurrence_paths();
        let mut uses = BTreeSet::new();
        let mut occurrences = BTreeMap::new();
        for occurrence in records.sheet_occurrences.iter().filter(|record| !native.contains(&record.id)) {
            if !paths.contains_key(&occurrence.id) || occurrences.insert((occurrence.circuit_use, occurrence.definition), occurrence.id).is_some() {
                return Err("A repeated occurrence needs a unique use and a path to a root.".into());
            }
            uses.insert(occurrence.circuit_use);
        }
        let repeats =
            records.component_instances.iter().filter(|part| uses.contains(&part.circuit_use)).map(|part| (part.id, Repeat { part })).collect();
        Ok(Some(Self { netlist, repeats, occurrences, paths }))
    }
}

/// One ranked net: its class, exact pin total, the listed pins and the net they came from.
struct Candidate<'a, C> {
    class: C,
    total: usize,
    selected: Vec<(Order, LogicalPin<'a>)>,
    graph: usize,
    id: Option<Uuid>,
}

/// The first listed pins that `include` takes, and how many it takes in all.
fn select<'a>(pins: &BTreeMap<Order, LogicalPin<'a>>, include: impl Fn(&LogicalPin<'a>) -> bool) -> (usize, Vec<(Order, LogicalPin<'a>)>) {
    let (mut total, mut selected) = (0, Vec::new());
    for (&order, &pin) in pins {
        if include(&pin) {
            total += 1;
            if selected.len() < MAX_PINS_PER_FINDING {
                selected.push((order, pin));
            }
        }
    }
    (total, selected)
}

/// What a waiver of a net's finding depends on: the names of the net, and every pin on it with its
/// type. Part references and the order of pins in a symbol are left out.
fn circuit(names: &[String], pins: &BTreeMap<Order, LogicalPin<'_>>) -> Vec<String> {
    let mut pins: Vec<String> = pins.values().map(|pin| format!("{}/{} {}", pin.part_id(), pin.pin_number, pin.electrical_type.as_str())).collect();
    pins.sort();
    waivers::counted(names, pins)
}

/// Classify once per net, then materialize only the requested terminals. With an expansion,
/// names and component instances come from its resolved netlist; the wired-or-named scope
/// and drawings still come from the definition net each resolved net was copied from.
#[allow(clippy::too_many_arguments)]
pub(super) fn findings<'a, C: Clone, F: Into<waivers::Finding>>(
    project: &'a Project,
    expansion: Option<&Expansion<'a>>,
    rule: &str,
    scope: NetScope,
    screen: &mut Screen,
    classify: impl Fn(&BTreeMap<Order, LogicalPin<'_>>) -> Option<(C, bool)>,
    include: impl Fn(&C, &LogicalPin<'_>) -> bool,
    build: impl Fn(C, Net) -> F,
) -> (Vec<F>, usize, usize) {
    let electrical = project.borrowed_electrical_connectivity();
    let wired = match scope {
        NetScope::All => None,
        NetScope::WiredOrNamed => Some(project.wired_nets(electrical)),
    };
    // Index each definition and placed pin once, rather than scanning a large part's
    // entire pin list for every terminal on a high-fan-out net.
    let mut pins = BTreeMap::new();
    for part in project.components() {
        for (index, pin) in part.definition.pins().iter().enumerate() {
            pins.insert((part.ordinal, pin.number.as_str()), (part, index, pin));
        }
    }
    let owners: BTreeMap<_, _> = project.all_symbols().map(|symbol| (symbol.ordinal, symbol.component)).collect();
    let native = project.occurrence_instances();
    let mut native_paths = native.occurrence_paths();
    let sheet_paths: BTreeMap<_, _> =
        native.sheet_occurrences.iter().filter_map(|record| Some((record.definition, native_paths.remove(&record.id)?))).collect();
    let path = |pin: &LogicalPin<'_>, sheet: SheetTarget| -> Vec<Uuid> {
        let found = match (pin.repeat, expansion) {
            (Some(repeat), Some(expansion)) => {
                expansion.occurrences.get(&(repeat.part.circuit_use, sheet.id())).and_then(|occurrence| expansion.paths.get(occurrence))
            }
            _ => sheet_paths.get(&sheet.id()),
        };
        found.cloned().unwrap_or_default()
    };
    let locate = |wanted: Vec<Order>| {
        let mut locations: Locations = wanted.into_iter().map(|order| (order, Vec::new())).collect();
        for sheet in project.sheets() {
            let Some(view) = project.for_sheet(sheet.target) else { continue };
            for symbol in view.symbols() {
                for (pin, at) in symbol.unit_definition().pins().iter().zip(symbol.pins()) {
                    let Some(&(_, index, _)) = pins.get(&(symbol.component, pin.number.as_str())) else { continue };
                    let Some(items) = locations.get_mut(&(symbol.component, index)) else { continue };
                    let appearance = no_connect::Appearance { sheet: sheet.target, symbol: symbol.id(), at };
                    items.push((sheet.target, symbol.ordinal, appearance));
                }
            }
        }
        for items in locations.values_mut() {
            items.sort_by_key(|(sheet, symbol, _)| (sheet.id(), *symbol));
        }
        locations
    };
    let describe = |selected: Vec<(Order, LogicalPin<'_>)>, locations: &Locations| -> Vec<NetPin> {
        selected
            .into_iter()
            .map(|(order, pin)| {
                let drawn = locations.get(&(pin.part.ordinal, order.1)).into_iter().flatten();
                let appearances = drawn
                    .map(|(_, _, appearance)| PinAppearance {
                        sheet: appearance.sheet,
                        symbol: appearance.symbol.clone(),
                        at: appearance.at,
                        occurrence: path(&pin, appearance.sheet),
                    })
                    .collect();
                NetPin {
                    target: no_connect::Target { part: pin.part_id(), terminal: pin.pin_number.to_owned() },
                    reference: pin.reference().to_owned(),
                    electrical_type: pin.electrical_type,
                    appearances,
                }
            })
            .collect()
    };
    // Expanded nets keep their channel-specific names. Native nets and wire stubs (listed
    // after the expanded nets) use the drawing's names instead.
    let resolved = |position: usize| expansion.and_then(|model| model.netlist.nets.get(position));
    let name = |position, graph| resolved(position).map_or_else(|| electrical.net_name(graph), |net| net.name.clone());
    let names = |position, graph| resolved(position).map_or_else(|| electrical.net_names(graph), |net| net.names.as_slice());
    let (mut total_findings, mut total_errors) = (0, 0);
    let mut ranked: BTreeMap<(Order, String, usize), Candidate<'a, C>> = BTreeMap::new();
    let mut consider = |position: usize, graph: usize, id: Option<Uuid>, logical_pins: BTreeMap<Order, LogicalPin<'a>>| {
        let Some((class, error)) = classify(&logical_pins) else { return };
        let Some((&first_order, first_pin)) = logical_pins.iter().find(|(_, pin)| include(&class, pin)) else { return };
        let key = match id {
            Some(id) => format!("{rule}/net/{id}"),
            None => format!("{rule}/{}/{}", first_pin.part_id(), first_pin.pin_number),
        };
        let names = names(position, graph);
        let waived = || -> waivers::Finding {
            let (total, selected) = select(&logical_pins, |pin| include(&class, pin));
            let locations = locate(selected.iter().map(|(order, pin)| (pin.part.ordinal, order.1)).collect());
            let pins = describe(selected, &locations);
            build(class.clone(), Net { key: key.clone(), id, name: name(position, graph), names: names.to_vec(), pins, total }).into()
        };
        if screen.covers(&key, None, || circuit(names, &logical_pins), waived) {
            return;
        }
        total_findings += 1;
        total_errors += usize::from(error);
        // The net position preserves the old stable sort's tie break. Keep only borrowed
        // pin data while a later net can still displace the last candidate.
        let rank = (first_order, key, position);
        if ranked.len() == MAX_FINDINGS {
            if ranked.last_key_value().is_some_and(|(last, _)| last <= &rank) {
                return;
            }
            ranked.pop_last();
        }
        let (total, selected) = select(&logical_pins, |pin| include(&class, pin));
        ranked.insert(rank, Candidate { class, total, selected, graph, id });
    };
    // Shared contacts alone form a net, but no_connect still treats them as unwired.
    let skipped = |graph: usize| wired.as_ref().is_some_and(|nets| !nets.contains(&graph) && electrical.net_names(graph).is_empty());

    match expansion {
        None => {
            let net_ids = project.persistent_net_ids().unwrap_or_else(|_| vec![None; electrical.nets.len()]);
            for (index, terminals) in electrical.nets.iter().enumerate() {
                if skipped(index) {
                    continue;
                }
                let mut logical_pins = BTreeMap::new();
                for terminal in terminals {
                    let Some(&component) = owners.get(&terminal.symbol) else { continue };
                    let Some(&(part, pin_index, pin)) = pins.get(&(component, terminal.number())) else { continue };
                    logical_pins.entry((part.ordinal, pin_index)).or_insert_with(|| LogicalPin {
                        part,
                        pin_number: &pin.number,
                        electrical_type: project.effective_pin(part, pin).1,
                        repeat: None,
                    });
                }
                consider(index, index, net_ids.get(index).copied().flatten(), logical_pins);
            }
        }
        Some(expansion) => {
            // The definition net of each drawn terminal, for the wired-or-named scope.
            let mut definition_nets = BTreeMap::new();
            for (index, terminals) in electrical.nets.iter().enumerate() {
                for terminal in terminals {
                    if let Some(&component) = owners.get(&terminal.symbol) {
                        definition_nets.entry((component, terminal.number())).or_insert(index);
                    }
                }
            }
            // Export places lone, unnamed wire stubs in `unconnected`. ERC still checks
            // wired inputs on those stubs; genuinely bare pins have no qualifying graph net.
            let nets = expansion.netlist.nets.iter().map(|net| (net.id, net.terminals.as_slice()));
            let stubs = expansion.netlist.unconnected.iter().map(|pin| (None, std::slice::from_ref(pin)));
            for (position, (id, terminals)) in nets.chain(stubs).enumerate() {
                let mut graph = None;
                let mut logical_pins = BTreeMap::new();
                for terminal in terminals {
                    let Some(instance) = terminal.part.strip_prefix("component-").and_then(|id| id.parse::<u64>().ok()) else { continue };
                    let repeat = expansion.repeats.get(&instance).copied();
                    let definition = repeat.map_or(instance, |repeat| repeat.part.definition);
                    let Some(&(part, pin_index, pin)) = pins.get(&(definition, terminal.terminal.as_str())) else { continue };
                    graph = graph.or_else(|| definition_nets.get(&(definition, pin.number.as_str())).copied());
                    logical_pins.entry((instance, pin_index)).or_insert_with(|| LogicalPin {
                        part,
                        pin_number: &pin.number,
                        electrical_type: project.effective_pin(part, pin).1,
                        repeat,
                    });
                }
                let Some(graph) = graph else { continue };
                if skipped(graph) {
                    continue;
                }
                consider(position, graph, id, logical_pins);
            }
        }
    }

    // Drawings belong to the definition pin; a repeated use reuses them in its own occurrence.
    let locations = locate(ranked.values().flat_map(|c| c.selected.iter().map(|(order, pin)| (pin.part.ordinal, order.1))).collect());
    let mut findings = Vec::with_capacity(ranked.len());
    for ((_, key, position), Candidate { class, total, selected, graph, id }) in ranked {
        let pins = describe(selected, &locations);
        let net = Net { key, id, name: name(position, graph), names: names(position, graph).to_vec(), pins, total };
        findings.push(build(class, net));
    }
    (findings, total_findings, total_errors)
}
