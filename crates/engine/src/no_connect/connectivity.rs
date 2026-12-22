//! Element-budgeted electrical connectivity summary for resumable no-connect ERC.
//!
//! When the project's `named_graph` cache is already warm, [`super::CheckJob`] borrows it directly
//! in O(1). When `named_graph` is cold, [`ConnectivityJob`] derives the exact same terminal-to-net
//! map and named-net set across all sheets in bounded slices without triggering a synchronous
//! whole-project `OnceLock::get_or_init` build.

use crate::{
    Project,
    schematic::{Connectivity, Point, Terminal, WireEndpoint},
};
use std::collections::{BTreeMap, BTreeSet};

/// Minimal electrical connectivity needed by no-connect checking: each connected terminal's net
/// index and whether that net carries any authored name.
#[derive(Default)]
pub(super) struct BuiltConnectivity {
    by_terminal: BTreeMap<Terminal, usize>,
    named_nets: BTreeSet<usize>,
}

/// Borrowed view over either the project's warm `named_graph` or a budgeted [`BuiltConnectivity`].
pub(super) enum ConnectivityView<'a> {
    Warm(&'a Connectivity),
    Built(&'a BuiltConnectivity),
}

impl ConnectivityView<'_> {
    pub(super) fn net_index_for(&self, terminal: Terminal) -> Option<usize> {
        match self {
            Self::Warm(graph) => graph.net_index_for(terminal),
            Self::Built(graph) => graph.by_terminal.get(&terminal).copied(),
        }
    }

    pub(super) fn is_named(&self, net: usize) -> bool {
        match self {
            Self::Warm(graph) => !graph.net_names(net).is_empty(),
            Self::Built(graph) => graph.named_nets.contains(&net),
        }
    }
}

fn add_edge(adjacency: &mut BTreeMap<WireEndpoint, Vec<WireEndpoint>>, from: WireEndpoint, to: WireEndpoint) {
    if from == to {
        adjacency.entry(from).or_default();
    } else {
        adjacency.entry(from).or_default().push(to);
        adjacency.entry(to).or_default().push(from);
    }
}

/// Resumable, element-budgeted builder for [`BuiltConnectivity`].
/// Every call to [`Self::step`] performs at most `budget` bounded units of work across wires,
/// symbols, named anchors, route contact checks, multi-unit aliases, and DFS edge pops.
#[derive(Default)]
pub(super) struct ConnectivityJob {
    phase: u8,
    sheet_index: usize,
    symbol_index: usize,
    wire_index: usize,
    needs_named_graph: bool,
    named_subphase: u8,
    net_label_index: usize,
    hier_label_index: usize,
    subsheet_index: usize,
    marker_index: usize,
    marker_started: bool,
    marker_contact_index: usize,
    marker_route_index: usize,
    sheet_project: Option<Project>,
    contacts: BTreeMap<(i64, i64), Vec<WireEndpoint>>,
    endpoint_pos: BTreeMap<WireEndpoint, Point>,
    routes: Vec<(WireEndpoint, Vec<Point>)>,
    local: BTreeMap<String, WireEndpoint>,
    globals: BTreeMap<String, WireEndpoint>,
    markers: Vec<(WireEndpoint, String, Point, bool)>,
    adjacency: BTreeMap<WireEndpoint, Vec<WireEndpoint>>,
    named_endpoints: BTreeSet<WireEndpoint>,
    logical: BTreeMap<(u64, String), Vec<Terminal>>,
    dfs_stack: Vec<Vec<WireEndpoint>>,
    dfs_has_name: bool,
    next_net_id: usize,
    built: BuiltConnectivity,
}

impl ConnectivityJob {
    /// Advance at most `budget` bounded work units. Returns `true` once [`Self::into_built`] is ready.
    pub(super) fn step(&mut self, project: &Project, budget: usize, completed: &mut usize) -> bool {
        let mut remaining = budget.max(1);
        while remaining > 0 {
            match self.phase {
                // Phase 0: collect wire edges, v7 shared-pin contacts, and multi-unit aliases.
                0 => {
                    if self.sheet_index >= project.sheets.len() {
                        self.sheet_index = 0;
                        self.symbol_index = 0;
                        self.wire_index = 0;
                        self.phase = if self.needs_named_graph { 1 } else { 2 };
                        continue;
                    }
                    let sheet = &project.sheets[self.sheet_index];
                    if self.symbol_index == 0 && self.wire_index == 0 && (!sheet.net_labels.is_empty() || !sheet.labels.is_empty()) {
                        self.needs_named_graph = true;
                    }
                    if self.symbol_index < sheet.symbols.len() {
                        let end = self.symbol_index.saturating_add(remaining).min(sheet.symbols.len());
                        for symbol in &sheet.symbols[self.symbol_index..end] {
                            if crate::net_labels::symbol_needs_project_graph(symbol) {
                                self.needs_named_graph = true;
                            }
                            if symbol.definition.format_version >= 7 {
                                let mut by_point = BTreeMap::new();
                                for (pin, def) in symbol.terminals().into_iter().zip(symbol.unit_definition().pins()) {
                                    let endpoint = WireEndpoint::Terminal(pin);
                                    let key = (def.offset.x_nm, def.offset.y_nm);
                                    if let Some(first) = by_point.insert(key, endpoint) {
                                        add_edge(&mut self.adjacency, first, endpoint);
                                    }
                                }
                            }
                            if symbol.definition.units.len() > 1 {
                                for terminal in symbol.terminals() {
                                    self.logical.entry((symbol.component, terminal.number().to_owned())).or_default().push(terminal);
                                }
                            }
                        }
                        let processed = end - self.symbol_index;
                        self.symbol_index = end;
                        *completed += processed;
                        remaining -= processed;
                        continue;
                    }
                    if self.wire_index < sheet.wires.len() {
                        let end = self.wire_index.saturating_add(remaining).min(sheet.wires.len());
                        for wire in &sheet.wires[self.wire_index..end] {
                            let [from, to] = wire.endpoints();
                            add_edge(&mut self.adjacency, from, to);
                        }
                        let processed = end - self.wire_index;
                        self.wire_index = end;
                        *completed += processed;
                        remaining -= processed;
                        continue;
                    }
                    self.sheet_index += 1;
                    self.symbol_index = 0;
                    self.wire_index = 0;
                    *completed += 1;
                    remaining -= 1;
                }
                // Phase 1: named anchors, hierarchy pins, coincident contacts, and wire-route contacts.
                1 => {
                    if self.sheet_index >= project.sheets.len() {
                        self.globals.clear();
                        self.phase = 2;
                        continue;
                    }
                    let sheet = &project.sheets[self.sheet_index];
                    if self.sheet_project.is_none() {
                        self.sheet_project = project.for_sheet(crate::SheetTarget { project: project.id(), sheet: sheet.sheet_id });
                    }
                    let sheet_project = self.sheet_project.as_ref().unwrap_or(project);
                    match self.named_subphase {
                        0 => {
                            if self.symbol_index < sheet.symbols.len() {
                                let end = self.symbol_index.saturating_add(remaining).min(sheet.symbols.len());
                                for symbol in &sheet.symbols[self.symbol_index..end] {
                                    let terminals = symbol.terminals();
                                    let pins = symbol.pins();
                                    for (&pin, &at) in terminals.iter().zip(pins.iter()) {
                                        let endpoint = WireEndpoint::Terminal(pin);
                                        self.contacts.entry((at.x_nm, at.y_nm)).or_default().push(endpoint);
                                        self.endpoint_pos.insert(endpoint, at);
                                    }
                                    if let Some((endpoint, name, at)) = sheet_project.power_terminal_marker(symbol) {
                                        let name = sheet_project.resolved_net_name(name).into_owned();
                                        self.markers.push((endpoint, name, at, true));
                                    }
                                }
                                let processed = end - self.symbol_index;
                                self.symbol_index = end;
                                *completed += processed;
                                remaining -= processed;
                            } else {
                                self.named_subphase = 1;
                            }
                        }
                        1 => {
                            if self.net_label_index < sheet.net_labels.len() {
                                let end = self.net_label_index.saturating_add(remaining).min(sheet.net_labels.len());
                                for label in &sheet.net_labels[self.net_label_index..end] {
                                    if let Some((endpoint, name, at, global)) = crate::net_labels::net_label_marker(label) {
                                        self.contacts.entry((at.x_nm, at.y_nm)).or_default().push(endpoint);
                                        self.endpoint_pos.insert(endpoint, at);
                                        let name = sheet_project.resolved_net_name(name).into_owned();
                                        self.markers.push((endpoint, name, at, global));
                                    }
                                }
                                let processed = end - self.net_label_index;
                                self.net_label_index = end;
                                *completed += processed;
                                remaining -= processed;
                            } else {
                                self.named_subphase = 2;
                            }
                        }
                        2 => {
                            if self.hier_label_index < sheet.labels.len() {
                                let end = self.hier_label_index.saturating_add(remaining).min(sheet.labels.len());
                                for label in &sheet.labels[self.hier_label_index..end] {
                                    let (endpoint, name, at, global) = crate::net_labels::hier_label_marker(label);
                                    self.contacts.entry((at.x_nm, at.y_nm)).or_default().push(endpoint);
                                    self.endpoint_pos.insert(endpoint, at);
                                    let name = sheet_project.resolved_net_name(name).into_owned();
                                    self.markers.push((endpoint, name, at, global));
                                }
                                let processed = end - self.hier_label_index;
                                self.hier_label_index = end;
                                *completed += processed;
                                remaining -= processed;
                            } else {
                                self.named_subphase = 3;
                            }
                        }
                        3 => {
                            if self.subsheet_index < sheet.subsheets.len() {
                                let end = self.subsheet_index.saturating_add(remaining).min(sheet.subsheets.len());
                                for block in &sheet.subsheets[self.subsheet_index..end] {
                                    for pin in project.sheet_pins(block) {
                                        let endpoint = WireEndpoint::SheetPin(pin.label.id);
                                        self.contacts.entry((pin.at.x_nm, pin.at.y_nm)).or_default().push(endpoint);
                                        self.endpoint_pos.insert(endpoint, pin.at);
                                        add_edge(&mut self.adjacency, endpoint, WireEndpoint::Label(pin.label.id));
                                    }
                                }
                                let processed = end - self.subsheet_index;
                                self.subsheet_index = end;
                                *completed += processed;
                                remaining -= processed;
                            } else {
                                self.named_subphase = if self.markers.is_empty() { 5 } else { 4 };
                            }
                        }
                        4 => {
                            if self.wire_index < sheet.wires.len() {
                                let end = self.wire_index.saturating_add(remaining).min(sheet.wires.len());
                                for wire in &sheet.wires[self.wire_index..end] {
                                    let pos = |endpoint: WireEndpoint| match endpoint {
                                        WireEndpoint::Junction(id) => sheet.junctions.get(&id).copied(),
                                        other => self.endpoint_pos.get(&other).copied(),
                                    };
                                    let path = match wire.endpoints().map(pos) {
                                        [Some(from), Some(to)] => crate::wire::wire_path(wire, from, to),
                                        _ => Vec::new(),
                                    };
                                    self.routes.push((wire.endpoints()[0], path));
                                }
                                let processed = end - self.wire_index;
                                self.wire_index = end;
                                *completed += processed;
                                remaining -= processed;
                            } else {
                                self.named_subphase = 5;
                            }
                        }
                        5 => {
                            if self.marker_index < self.markers.len() {
                                let (endpoint, ref name, at, global) = self.markers[self.marker_index];
                                if !self.marker_started {
                                    self.marker_started = true;
                                    add_edge(&mut self.adjacency, endpoint, endpoint);
                                    self.named_endpoints.insert(endpoint);
                                    if let Some(previous) = self.local.insert(name.clone(), endpoint) {
                                        add_edge(&mut self.adjacency, previous, endpoint);
                                    }
                                    if global && let Some(previous) = self.globals.insert(name.clone(), endpoint) {
                                        add_edge(&mut self.adjacency, previous, endpoint);
                                    }
                                    *completed += 1;
                                    remaining -= 1;
                                    continue;
                                }
                                if let Some(ends) = self.contacts.get(&(at.x_nm, at.y_nm))
                                    && self.marker_contact_index < ends.len()
                                {
                                    let end = self.marker_contact_index.saturating_add(remaining).min(ends.len());
                                    for &other in &ends[self.marker_contact_index..end] {
                                        if other != endpoint && crate::net_labels::port_contact(endpoint, other) {
                                            add_edge(&mut self.adjacency, endpoint, other);
                                        }
                                    }
                                    let processed = end - self.marker_contact_index;
                                    self.marker_contact_index = end;
                                    *completed += processed;
                                    remaining -= processed;
                                    continue;
                                }
                                if self.marker_route_index < self.routes.len() {
                                    let end = self.marker_route_index.saturating_add(remaining).min(self.routes.len());
                                    for (target, path) in &self.routes[self.marker_route_index..end] {
                                        if crate::wire::path_contains_point(path, at) {
                                            add_edge(&mut self.adjacency, endpoint, *target);
                                        }
                                    }
                                    let processed = end - self.marker_route_index;
                                    self.marker_route_index = end;
                                    *completed += processed;
                                    remaining -= processed;
                                    continue;
                                }
                                self.marker_index += 1;
                                self.marker_started = false;
                                self.marker_contact_index = 0;
                                self.marker_route_index = 0;
                            } else {
                                self.sheet_index += 1;
                                self.named_subphase = 0;
                                self.symbol_index = 0;
                                self.net_label_index = 0;
                                self.hier_label_index = 0;
                                self.subsheet_index = 0;
                                self.wire_index = 0;
                                self.marker_index = 0;
                                self.marker_started = false;
                                self.marker_contact_index = 0;
                                self.marker_route_index = 0;
                                self.sheet_project = None;
                                self.contacts.clear();
                                self.endpoint_pos.clear();
                                self.routes.clear();
                                self.local.clear();
                                self.markers.clear();
                                *completed += 1;
                                remaining -= 1;
                            }
                        }
                        _ => {
                            self.sheet_index += 1;
                            self.named_subphase = 0;
                        }
                    }
                }
                // Phase 2: link repeated appearances of connected multi-unit logical terminals.
                2 => {
                    if let Some((_, terminals)) = self.logical.pop_first() {
                        if terminals.iter().any(|pin| self.adjacency.contains_key(&WireEndpoint::Terminal(*pin))) {
                            for pair in terminals.windows(2) {
                                add_edge(&mut self.adjacency, WireEndpoint::Terminal(pair[0]), WireEndpoint::Terminal(pair[1]));
                            }
                        }
                        *completed += 1;
                        remaining -= 1;
                    } else {
                        self.phase = 3;
                    }
                }
                // Phase 3: budgeted connected-components DFS (at most one endpoint or stack pop per unit).
                3 => {
                    if let Some(top) = self.dfs_stack.last_mut() {
                        if let Some(neighbor) = top.pop() {
                            remaining -= 1;
                            *completed += 1;
                            if let Some(neighbors) = self.adjacency.remove(&neighbor) {
                                if self.named_endpoints.contains(&neighbor) {
                                    self.dfs_has_name = true;
                                }
                                if let WireEndpoint::Terminal(terminal) = neighbor {
                                    self.built.by_terminal.insert(terminal, self.next_net_id);
                                }
                                if !neighbors.is_empty() {
                                    self.dfs_stack.push(neighbors);
                                }
                            }
                        } else {
                            self.dfs_stack.pop();
                            remaining -= 1;
                            *completed += 1;
                            if self.dfs_stack.is_empty() {
                                if self.dfs_has_name {
                                    self.built.named_nets.insert(self.next_net_id);
                                }
                                self.next_net_id += 1;
                                self.dfs_has_name = false;
                            }
                        }
                    } else if let Some((&first, _)) = self.adjacency.first_key_value() {
                        remaining -= 1;
                        *completed += 1;
                        if let Some(neighbors) = self.adjacency.remove(&first) {
                            if self.named_endpoints.contains(&first) {
                                self.dfs_has_name = true;
                            }
                            if let WireEndpoint::Terminal(terminal) = first {
                                self.built.by_terminal.insert(terminal, self.next_net_id);
                            }
                            if neighbors.is_empty() {
                                if self.dfs_has_name {
                                    self.built.named_nets.insert(self.next_net_id);
                                }
                                self.next_net_id += 1;
                                self.dfs_has_name = false;
                            } else {
                                self.dfs_stack.push(neighbors);
                            }
                        }
                    } else {
                        self.named_endpoints.clear();
                        self.phase = 4;
                        return true;
                    }
                }
                _ => return true,
            }
        }
        self.phase >= 4
    }

    pub(super) fn into_built(self) -> BuiltConnectivity {
        self.built
    }
}
