//! Cooperative net-name conflict evaluation for [`super::ErcJob`].
//!
//! Runs only when the project has at least two distinct authored names (local labels, global
//! labels or power symbol terminals). Every loop over project-sized collections yields through
//! `meter.visit().await`, and all working indexes live on [`NetNamesWork`] so an interrupted
//! or completed job retires them incrementally without blocking interactive frames.

use super::{Contacts, Meter, observe, pin_position};
use crate::{
    Project, SheetTarget,
    erc::net_names,
    nets::{Anchor, AnchorKind, Network, State, display, numbering},
    schematic::{Point, Terminal, WireEndpoint, wiring::PinNumber},
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct NetNamesWork {
    anchors: BTreeMap<WireEndpoint, (String, net_names::Placement)>,
    sheet_parents: BTreeMap<Uuid, Uuid>,
    endpoint_positions: BTreeMap<WireEndpoint, Point>,
    contacts: BTreeMap<(i64, i64), Vec<WireEndpoint>>,
    point_wires: BTreeMap<(i64, i64), Vec<WireEndpoint>>,
    vert_wires: BTreeMap<i64, Vec<(i64, i64, WireEndpoint)>>,
    horiz_wires: BTreeMap<i64, Vec<(i64, i64, WireEndpoint)>>,
    local_names: BTreeMap<String, WireEndpoint>,
    globals: BTreeMap<String, WireEndpoint>,
    endpoint_names: BTreeMap<WireEndpoint, (u8, String)>,
    adjacency: BTreeMap<WireEndpoint, Vec<WireEndpoint>>,
    by_point: BTreeMap<(i64, i64), WireEndpoint>,
    logical: BTreeMap<(u64, PinNumber), Vec<Terminal>>,
    dfs_pending: Vec<WireEndpoint>,
    dfs_group: BTreeSet<Terminal>,
    dfs_points: BTreeSet<u64>,
    dfs_ports: BTreeSet<WireEndpoint>,
    nets: Vec<Vec<Terminal>>,
    interfaces: Vec<Vec<WireEndpoint>>,
    junctions: Vec<Vec<u64>>,
    by_terminal: BTreeMap<Terminal, usize>,
    net_names: Vec<Vec<String>>,
    display_endpoints: BTreeMap<WireEndpoint, (Anchor, String)>,
    display_named: BTreeMap<WireEndpoint, String>,
    groups: Vec<BTreeMap<Anchor, String>>,
    networks: Vec<Network>,
    used_numbers: BTreeSet<u32>,
    active_numbers: BTreeMap<Anchor, u32>,
    number_order: Vec<(Option<Anchor>, usize)>,
    numbered: Option<Vec<Option<u32>>>,
    primaries: Vec<String>,
    paths: Vec<String>,
    digests: Vec<String>,
    fallback: Vec<bool>,
    primary_counts: BTreeMap<String, usize>,
    qualified_names: Vec<String>,
    qualify_groups: BTreeMap<String, Vec<usize>>,
    used_qualified: BTreeSet<String>,
    display_names: Vec<Option<String>>,
    kept: BTreeSet<(String, usize)>,
}

impl NetNamesWork {
    fn link(&mut self, from: WireEndpoint, to: WireEndpoint) {
        self.adjacency.entry(from).or_default().push(to);
        self.adjacency.entry(to).or_default().push(from);
    }

    pub(super) fn retire_one(&mut self) -> bool {
        self.anchors.pop_first().is_some()
            || self.sheet_parents.pop_first().is_some()
            || self.endpoint_positions.pop_first().is_some()
            || self.contacts.pop_first().is_some()
            || self.point_wires.pop_first().is_some()
            || self.vert_wires.pop_first().is_some()
            || self.horiz_wires.pop_first().is_some()
            || self.local_names.pop_first().is_some()
            || self.globals.pop_first().is_some()
            || self.endpoint_names.pop_first().is_some()
            || self.adjacency.pop_first().is_some()
            || self.by_point.pop_first().is_some()
            || self.logical.pop_first().is_some()
            || self.dfs_pending.pop().is_some()
            || self.dfs_group.pop_first().is_some()
            || self.dfs_points.pop_first().is_some()
            || self.dfs_ports.pop_first().is_some()
            || self.nets.pop().is_some()
            || self.interfaces.pop().is_some()
            || self.junctions.pop().is_some()
            || self.by_terminal.pop_first().is_some()
            || self.net_names.pop().is_some()
            || self.display_endpoints.pop_first().is_some()
            || self.display_named.pop_first().is_some()
            || self.groups.pop().is_some()
            || self.networks.pop().is_some()
            || self.used_numbers.pop_first().is_some()
            || self.active_numbers.pop_first().is_some()
            || self.number_order.pop().is_some()
            || self.numbered.as_mut().is_some_and(|v| v.pop().is_some())
            || self.primaries.pop().is_some()
            || self.paths.pop().is_some()
            || self.digests.pop().is_some()
            || self.fallback.pop().is_some()
            || self.primary_counts.pop_first().is_some()
            || self.qualified_names.pop().is_some()
            || self.qualify_groups.pop_first().is_some()
            || self.used_qualified.pop_first().is_some()
            || self.display_names.pop().is_some()
            || self.kept.pop_first().is_some()
    }

    async fn link_marker(&mut self, end: WireEndpoint, name: &str, at: Point, global: bool, meter: &Meter) {
        self.link(end, end);
        self.endpoint_names.insert(end, (u8::from(!global), name.to_owned()));
        if let Some(previous) = self.local_names.insert(name.to_owned(), end) {
            self.link(previous, end);
        }
        if global && let Some(previous) = self.globals.insert(name.to_owned(), end) {
            self.link(previous, end);
        }
        let key = (at.x_nm, at.y_nm);
        let contact_len = self.contacts.get(&key).map_or(0, Vec::len);
        for i in 0..contact_len {
            meter.visit().await;
            let other = observe(self.contacts[&key][i]);
            if other != end {
                self.link(end, other);
            }
        }
        let point_len = self.point_wires.get(&key).map_or(0, Vec::len);
        for i in 0..point_len {
            meter.visit().await;
            let target = observe(self.point_wires[&key][i]);
            self.link(end, target);
        }
        let vert_len = self.vert_wires.get(&at.x_nm).map_or(0, Vec::len);
        for i in 0..vert_len {
            meter.visit().await;
            let (lo, hi, target) = observe(self.vert_wires[&at.x_nm][i]);
            if (lo..=hi).contains(&at.y_nm) {
                self.link(end, target);
            }
        }
        let horiz_len = self.horiz_wires.get(&at.y_nm).map_or(0, Vec::len);
        for i in 0..horiz_len {
            meter.visit().await;
            let (lo, hi, target) = observe(self.horiz_wires[&at.y_nm][i]);
            if (lo..=hi).contains(&at.x_nm) {
                self.link(end, target);
            }
        }
    }

    fn sheet_path(&self, project: &Project, contacts: &Contacts<'_>, mut sheet: Uuid) -> String {
        let mut segments = Vec::new();
        while let Some(&idx) = contacts.sheets.get(&sheet) {
            segments.push(display::token(&project.sheets[idx].sheet_name));
            let Some(&parent) = self.sheet_parents.get(&sheet) else { break };
            sheet = parent;
        }
        segments.reverse();
        segments.join("/")
    }

    async fn build_graph(&mut self, project: &Project, contacts: &Contacts<'_>, meter: &Meter) {
        for sheet in project.sheets.iter() {
            meter.visit().await;
            for wire in sheet.wires.iter() {
                meter.visit().await;
                let [from, to] = observe(wire).endpoints();
                self.link(from, to);
            }
            for block in sheet.subsheets.iter() {
                meter.visit().await;
                self.sheet_parents.insert(observe(block).child, sheet.sheet_id);
            }
        }
        for sheet in project.sheets.iter() {
            meter.visit().await;
            let sheet_target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            for symbol in sheet.symbols.iter() {
                meter.visit().await;
                for pin in symbol.unit_definition().pins() {
                    meter.visit().await;
                    let Some(number) = PinNumber::new(&observe(pin).number) else { continue };
                    let end = WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, number));
                    let at = pin_position(symbol, pin.offset);
                    self.endpoint_positions.insert(end, at);
                    self.contacts.entry((at.x_nm, at.y_nm)).or_default().push(end);
                }
            }
            for label in sheet.net_labels.iter() {
                meter.visit().await;
                let label = observe(label);
                if !label.style.contact() {
                    continue;
                }
                let end = WireEndpoint::NetLabel(label.id);
                self.endpoint_positions.insert(end, label.at);
                self.contacts.entry((label.at.x_nm, label.at.y_nm)).or_default().push(end);
                let source = if label.style.global() { net_names::Source::Global } else { net_names::Source::Local };
                let placement = net_names::Placement { source, sheet: sheet_target, object: label.object_id(), at: label.at };
                self.anchors.insert(end, (label.name.clone(), placement));
            }
            for label in sheet.labels.iter() {
                meter.visit().await;
                let label = observe(label);
                let end = WireEndpoint::Label(label.id);
                self.endpoint_positions.insert(end, label.at);
                self.contacts.entry((label.at.x_nm, label.at.y_nm)).or_default().push(end);
                self.link(end, end);
                self.endpoint_names.insert(end, (1, label.name.clone()));
                self.local_names.insert(label.name.clone(), end);
            }
            for block in sheet.subsheets.iter() {
                meter.visit().await;
                let block = observe(block);
                let Some(&ci) = contacts.sheets.get(&block.child) else { continue };
                let child = &project.sheets[ci];
                use crate::schematic::GRID_NM;
                let authored = block.size.unwrap_or(Point { x_nm: 16 * GRID_NM, y_nm: 10 * GRID_NM });
                let mut size = Point { x_nm: authored.x_nm.max(8 * GRID_NM), y_nm: authored.y_nm.max(6 * GRID_NM) };
                for label in child.labels.iter() {
                    meter.visit().await;
                    observe(label).grow_parent_size(&mut size);
                }
                for label in child.labels.iter() {
                    meter.visit().await;
                    let pin = observe(label).parent_appearance(block.at, size);
                    let end = WireEndpoint::SheetPin(pin.label.id);
                    self.endpoint_positions.insert(end, pin.at);
                    self.contacts.entry((pin.at.x_nm, pin.at.y_nm)).or_default().push(end);
                    self.link(end, WireEndpoint::Label(pin.label.id));
                }
            }
            for (&id, &at) in sheet.junctions.iter() {
                meter.visit().await;
                self.endpoint_positions.insert(WireEndpoint::Junction(observe(id)), at);
            }
            for wire in sheet.wires.iter() {
                meter.visit().await;
                let wire = observe(wire);
                let [Some(from), Some(to)] = wire.endpoints().map(|end| self.endpoint_positions.get(&end).copied()) else {
                    continue;
                };
                let path = crate::wire::wire_path(wire, from, to);
                let target = wire.endpoints()[0];
                if let Some(&first) = path.first() {
                    self.point_wires.entry((first.x_nm, first.y_nm)).or_default().push(target);
                }
                for pair in path.windows(2) {
                    meter.visit().await;
                    let [a, b] = [pair[0], pair[1]];
                    if a.x_nm == b.x_nm {
                        self.vert_wires.entry(a.x_nm).or_default().push((a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm), target));
                    }
                    if a.y_nm == b.y_nm {
                        self.horiz_wires.entry(a.y_nm).or_default().push((a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm), target));
                    }
                }
            }
            for label in sheet.net_labels.iter() {
                meter.visit().await;
                let label = observe(label);
                if !label.style.contact() {
                    continue;
                }
                self.link_marker(WireEndpoint::NetLabel(label.id), &label.name, label.at, label.style.global(), meter).await;
            }
            for symbol in sheet.symbols.iter() {
                meter.visit().await;
                let symbol = observe(symbol);
                let Some(number) = symbol.definition.power_terminal() else { continue };
                let Some(index) = symbol.unit_definition().pin_index(number) else { continue };
                let Some(component) = project.components.get(&symbol.component) else { continue };
                let pin = &symbol.unit_definition().pins()[index];
                let Some(pin_number) = PinNumber::new(&pin.number) else { continue };
                let end = WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, pin_number));
                let at = pin_position(symbol, pin.offset);
                let value = component.value();
                self.anchors.insert(
                    end,
                    (value.to_owned(), net_names::Placement { source: net_names::Source::Power, sheet: sheet_target, object: symbol.id(), at }),
                );
                self.link_marker(end, value, at, true, meter).await;
            }
            while self.endpoint_positions.pop_first().is_some()
                || self.contacts.pop_first().is_some()
                || self.point_wires.pop_first().is_some()
                || self.vert_wires.pop_first().is_some()
                || self.horiz_wires.pop_first().is_some()
                || self.local_names.pop_first().is_some()
            {
                meter.visit().await;
                observe(());
            }
        }
        for sheet in project.sheets.iter() {
            meter.visit().await;
            for symbol in sheet.symbols.iter() {
                meter.visit().await;
                let symbol = observe(symbol);
                if symbol.definition.format_version >= 7 {
                    for pin in symbol.unit_definition().pins() {
                        meter.visit().await;
                        let Some(number) = PinNumber::new(&observe(pin).number) else { continue };
                        let end = WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, number));
                        let key = (pin.offset.x_nm, pin.offset.y_nm);
                        if let Some(first) = self.by_point.insert(key, end) {
                            self.link(first, end);
                        }
                    }
                    while self.by_point.pop_first().is_some() {
                        meter.visit().await;
                        observe(());
                    }
                }
                if symbol.definition.units.len() > 1 {
                    for pin in symbol.unit_definition().pins() {
                        meter.visit().await;
                        let Some(number) = PinNumber::new(&observe(pin).number) else { continue };
                        self.logical.entry((symbol.component, number)).or_default().push(Terminal::with_number(symbol.ordinal, number));
                    }
                }
            }
        }
        while let Some((_, terminals)) = self.logical.pop_first() {
            meter.visit().await;
            let mut wired = false;
            for &pin in &terminals {
                meter.visit().await;
                if self.adjacency.contains_key(&WireEndpoint::Terminal(observe(pin))) {
                    wired = true;
                    break;
                }
            }
            if wired {
                for pair in terminals.windows(2) {
                    meter.visit().await;
                    let [a, b] = [observe(pair[0]), pair[1]];
                    self.link(WireEndpoint::Terminal(a), WireEndpoint::Terminal(b));
                }
            }
        }
        while let Some((&first, _)) = self.adjacency.first_key_value() {
            meter.visit().await;
            self.dfs_pending.push(first);
            while let Some(endpoint) = self.dfs_pending.pop() {
                meter.visit().await;
                if let Some(neighbors) = self.adjacency.remove(&observe(endpoint)) {
                    match endpoint {
                        WireEndpoint::Terminal(terminal) => {
                            self.dfs_group.insert(terminal);
                        }
                        WireEndpoint::NetLabel(_) | WireEndpoint::Label(_) | WireEndpoint::SheetPin(_) => {
                            self.dfs_ports.insert(endpoint);
                        }
                        WireEndpoint::Junction(id) => {
                            self.dfs_points.insert(id);
                        }
                    }
                    self.dfs_pending.extend(neighbors);
                }
            }
            let net_index = self.nets.len();
            let mut group = Vec::with_capacity(self.dfs_group.len());
            while let Some(terminal) = self.dfs_group.pop_first() {
                meter.visit().await;
                self.by_terminal.insert(observe(terminal), net_index);
                group.push(terminal);
            }
            let mut points = Vec::with_capacity(self.dfs_points.len());
            while let Some(id) = self.dfs_points.pop_first() {
                meter.visit().await;
                points.push(observe(id));
            }
            let mut ports = Vec::with_capacity(self.dfs_ports.len());
            while let Some(port) = self.dfs_ports.pop_first() {
                meter.visit().await;
                ports.push(observe(port));
            }
            self.nets.push(group);
            self.junctions.push(points);
            self.interfaces.push(ports);
        }
        for index in 0..self.nets.len() {
            meter.visit().await;
            let mut sorted = BTreeSet::new();
            let port_len = self.interfaces[index].len();
            for i in 0..port_len {
                meter.visit().await;
                let end = observe(self.interfaces[index][i]);
                if let Some((_, name)) = self.endpoint_names.get(&end) {
                    sorted.insert(name.clone());
                }
            }
            let term_len = self.nets[index].len();
            for i in 0..term_len {
                meter.visit().await;
                let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                if let Some((_, name)) = self.endpoint_names.get(&end) {
                    sorted.insert(name.clone());
                }
            }
            self.net_names.push(sorted.into_iter().collect());
        }
    }

    async fn plan_numbers(&mut self, project: &Project, meter: &Meter) {
        let mut ok = true;
        for record in &project.net_registry.records {
            meter.visit().await;
            if let Some(number) = observe(record).generated_number
                && (number == 0 || !self.used_numbers.insert(number))
            {
                ok = false;
                break;
            }
        }
        if !ok {
            self.numbered = None;
            return;
        }
        let mut last = self.used_numbers.last().copied().unwrap_or(0);
        for record in &project.net_registry.records {
            meter.visit().await;
            let record = observe(record);
            let number = match record.generated_number {
                Some(number) => number,
                None => match numbering::allocate(&mut last) {
                    Ok(number) => number,
                    Err(_) => {
                        self.numbered = None;
                        return;
                    }
                },
            };
            if matches!(record.state, State::Active {}) {
                self.active_numbers.insert(record.primary.clone(), number);
            }
        }
        for index in 0..self.networks.len() {
            meter.visit().await;
            observe(index);
            if self.networks[index].meaningful() {
                self.number_order.push((self.networks[index].anchors.first().cloned(), index));
            }
        }
        self.number_order.sort_by(|a, b| a.0.cmp(&b.0));
        let mut numbered = vec![None; self.networks.len()];
        for &(_, index) in &self.number_order {
            meter.visit().await;
            let index = observe(index);
            let existing = self.networks[index].anchors.iter().find_map(|anchor| self.active_numbers.get(anchor).copied());
            let number = match existing {
                Some(number) => number,
                None => match numbering::allocate(&mut last) {
                    Ok(number) => number,
                    Err(_) => {
                        self.numbered = None;
                        return;
                    }
                },
            };
            numbered[index] = Some(number);
        }
        self.numbered = Some(numbered);
    }

    async fn assign_display_names(&mut self, project: &Project, contacts: &Contacts<'_>, meter: &Meter) {
        let scope = project.net_scope();
        let project_id = project.id();
        for sheet in project.sheets.iter() {
            meter.visit().await;
            let occ_id = project.occurrence_id(sheet);
            let sheet_path = self.sheet_path(project, contacts, sheet.sheet_id);
            for label in sheet.net_labels.iter() {
                meter.visit().await;
                let label = observe(label);
                if !label.style.contact() {
                    continue;
                }
                let end = WireEndpoint::NetLabel(label.id);
                self.display_named.insert(end, label.name.clone());
                self.display_endpoints.entry(end).or_insert_with(|| {
                    (
                        Anchor { kind: AnchorKind::Label, project: project_id, scope, occurrence: occ_id, object: label.id, terminal: String::new() },
                        sheet_path.clone(),
                    )
                });
            }
            for label in sheet.labels.iter() {
                meter.visit().await;
                let label = observe(label);
                let end = WireEndpoint::Label(label.id);
                self.display_named.insert(end, label.name.clone());
                self.display_endpoints.entry(end).or_insert_with(|| {
                    (
                        Anchor { kind: AnchorKind::Port, project: project_id, scope, occurrence: occ_id, object: label.id, terminal: String::new() },
                        sheet_path.clone(),
                    )
                });
            }
            for symbol in sheet.symbols.iter() {
                meter.visit().await;
                let symbol = observe(symbol);
                let has_component = project.components.contains_key(&symbol.component);
                let power_pin = symbol.definition.power_terminal().and_then(|num| symbol.unit_definition().pin_index(num));
                if let Some(index) = power_pin
                    && let Some(component) = project.components.get(&symbol.component)
                {
                    let pin = &symbol.unit_definition().pins()[index];
                    if let Some(pin_number) = PinNumber::new(&pin.number) {
                        self.display_named
                            .insert(WireEndpoint::Terminal(Terminal::with_number(symbol.ordinal, pin_number)), component.value().to_owned());
                    }
                }
                if !has_component {
                    continue;
                }
                for pin in symbol.unit_definition().pins() {
                    meter.visit().await;
                    let Some(pin_number) = PinNumber::new(&observe(pin).number) else { continue };
                    let terminal = Terminal::with_number(symbol.ordinal, pin_number);
                    if !self.by_terminal.contains_key(&terminal) {
                        continue;
                    }
                    let anchor = Anchor {
                        kind: AnchorKind::Terminal,
                        project: project_id,
                        scope,
                        occurrence: Uuid::nil(),
                        object: symbol.component,
                        terminal: pin.number.clone(),
                    };
                    self.display_endpoints.insert(WireEndpoint::Terminal(terminal), (anchor, sheet_path.clone()));
                }
            }
            for (&id, _) in sheet.junctions.iter() {
                meter.visit().await;
                let end = WireEndpoint::Junction(observe(id));
                self.display_endpoints.entry(end).or_insert_with(|| {
                    (
                        Anchor { kind: AnchorKind::Junction, project: project_id, scope, occurrence: occ_id, object: id, terminal: String::new() },
                        sheet_path.clone(),
                    )
                });
            }
        }
        for sheet in project.sheets.iter() {
            meter.visit().await;
            for label in sheet.labels.iter() {
                meter.visit().await;
                let id = observe(label).id;
                if let Some(port) = self.display_endpoints.get(&WireEndpoint::Label(id)).cloned() {
                    self.display_endpoints.insert(WireEndpoint::SheetPin(id), port);
                }
            }
        }
        for index in 0..self.nets.len() {
            meter.visit().await;
            let mut anchors = BTreeMap::<Anchor, String>::new();
            let term_len = self.nets[index].len();
            for i in 0..term_len {
                meter.visit().await;
                let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                if let Some((anchor, path)) = self.display_endpoints.get(&end) {
                    anchors
                        .entry(anchor.clone())
                        .and_modify(|current| {
                            if path < current {
                                *current = path.clone();
                            }
                        })
                        .or_insert_with(|| path.clone());
                }
            }
            let port_len = self.interfaces[index].len();
            for i in 0..port_len {
                meter.visit().await;
                let end = observe(self.interfaces[index][i]);
                if let Some((anchor, path)) = self.display_endpoints.get(&end) {
                    anchors
                        .entry(anchor.clone())
                        .and_modify(|current| {
                            if path < current {
                                *current = path.clone();
                            }
                        })
                        .or_insert_with(|| path.clone());
                }
            }
            let junc_len = self.junctions[index].len();
            for i in 0..junc_len {
                meter.visit().await;
                let end = WireEndpoint::Junction(observe(self.junctions[index][i]));
                if let Some((anchor, path)) = self.display_endpoints.get(&end) {
                    anchors
                        .entry(anchor.clone())
                        .and_modify(|current| {
                            if path < current {
                                *current = path.clone();
                            }
                        })
                        .or_insert_with(|| path.clone());
                }
            }
            let network = Network {
                anchors: anchors.keys().filter(|anchor| anchor.kind != AnchorKind::Junction).cloned().collect(),
                names: self.net_names[index].iter().cloned().collect(),
            };
            self.groups.push(anchors);
            self.networks.push(network);
        }
        self.plan_numbers(project, meter).await;
        for index in 0..self.groups.len() {
            meter.visit().await;
            observe(index);
            let number = self.numbered.as_ref().and_then(|plan| plan[index]);
            let is_fallback = self.net_names[index].is_empty() && number.is_none();
            self.fallback.push(is_fallback);
            let name = self.net_names[index].first().cloned().or_else(|| number.map(numbering::name)).unwrap_or_else(|| "Unconnected".into());
            let mut named_anchor: Option<Anchor> = None;
            if let Some(first_name) = self.net_names[index].first().cloned() {
                let term_len = self.nets[index].len();
                for i in 0..term_len {
                    meter.visit().await;
                    let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                    if self.display_named.get(&end).map(String::as_str) == Some(first_name.as_str())
                        && let Some((anchor, _)) = self.display_endpoints.get(&end)
                    {
                        named_anchor = Some(match named_anchor {
                            None => anchor.clone(),
                            Some(current) => std::cmp::min(current, anchor.clone()),
                        });
                    }
                }
                let port_len = self.interfaces[index].len();
                for i in 0..port_len {
                    meter.visit().await;
                    let end = observe(self.interfaces[index][i]);
                    if self.display_named.get(&end).map(String::as_str) == Some(first_name.as_str())
                        && let Some((anchor, _)) = self.display_endpoints.get(&end)
                    {
                        named_anchor = Some(match named_anchor {
                            None => anchor.clone(),
                            Some(current) => std::cmp::min(current, anchor.clone()),
                        });
                    }
                }
            }
            let anchors = &self.groups[index];
            let terminal = anchors.keys().find(|anchor| anchor.kind == AnchorKind::Terminal && project.components.contains_key(&anchor.object));
            let selected = named_anchor.as_ref().or(terminal).or_else(|| anchors.keys().next());
            let generated = self.net_names[index].is_empty() && number.is_some();
            self.paths.push(if generated { "Generated".into() } else { selected.and_then(|key| anchors.get(key)).cloned().unwrap_or_default() });
            let address = if generated {
                format!("{project_id}:{}", number.unwrap_or_default()).into_bytes()
            } else {
                anchors.keys().next().and_then(|anchor| anchor.canonical_key().ok()).unwrap_or_default()
            };
            self.digests.push(format!("{:x}", Sha256::digest(address)));
            self.primaries.push(name);
        }
        for index in 0..self.primaries.len() {
            meter.visit().await;
            if !self.fallback[observe(index)] {
                *self.primary_counts.entry(self.primaries[index].clone()).or_default() += 1;
            }
        }
        for index in 0..self.primaries.len() {
            meter.visit().await;
            let qualified = if !self.fallback[observe(index)] && self.primary_counts[&self.primaries[index]] > 1 {
                format!("{}::{}", self.paths[index], self.primaries[index])
            } else {
                self.primaries[index].clone()
            };
            if !self.fallback[index] {
                self.qualify_groups.entry(qualified.clone()).or_default().push(index);
            }
            self.qualified_names.push(qualified);
        }
        let keys: Vec<String> = self.qualify_groups.keys().cloned().collect();
        for name in keys {
            meter.visit().await;
            let indices = self.qualify_groups[&name].clone();
            if indices.len() < 2 {
                continue;
            }
            let mut ordered = indices;
            ordered.sort_by(|a, b| self.digests[*a].cmp(&self.digests[*b]));
            for (position, &index) in ordered.iter().enumerate() {
                meter.visit().await;
                observe(index);
                let prev = position.checked_sub(1).and_then(|i| ordered.get(i)).copied();
                let next = ordered.get(position + 1).copied();
                let mut length = 8;
                let candidate = loop {
                    let candidate = format!("{name}~{}", &self.digests[index][..length]);
                    let shared_prefix = prev.into_iter().chain(next).any(|other| self.digests[other][..length] == self.digests[index][..length]);
                    if length == 64 || (!shared_prefix && !self.qualify_groups.contains_key(&candidate) && !self.used_qualified.contains(&candidate))
                    {
                        break candidate;
                    }
                    length += 2;
                };
                self.used_qualified.insert(candidate.clone());
                self.qualified_names[index] = candidate;
            }
        }
        for index in 0..self.qualified_names.len() {
            meter.visit().await;
            let name = (!self.fallback[observe(index)]).then(|| self.qualified_names[index].clone());
            self.display_names.push(name);
        }
    }

    fn names_for(&self, index: usize) -> (&str, &str) {
        let resolved = self.net_names.get(index).and_then(|names| names.first()).map_or("", String::as_str);
        let net = self.display_names.get(index).and_then(Option::as_deref).unwrap_or(resolved);
        (resolved, net)
    }

    pub(super) async fn evaluate(&mut self, project: &Project, contacts: &Contacts<'_>, meter: &Meter) -> net_names::Report {
        if !contacts.multiple_authored {
            return net_names::Report::default();
        }
        self.build_graph(project, contacts, meter).await;
        self.assign_display_names(project, contacts, meter).await;
        let mut total_findings = 0;
        for index in 0..self.nets.len() {
            meter.visit().await;
            let mut first: Option<String> = None;
            let mut conflicted = false;
            let term_len = self.nets[index].len();
            for i in 0..term_len {
                meter.visit().await;
                let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                let Some((name, _)) = self.anchors.get(&end) else { continue };
                if first.as_deref().is_some_and(|prev| prev != name) {
                    conflicted = true;
                    break;
                }
                if first.is_none() {
                    first = Some(name.clone());
                }
            }
            if !conflicted {
                let port_len = self.interfaces[index].len();
                for i in 0..port_len {
                    meter.visit().await;
                    let end = observe(self.interfaces[index][i]);
                    let Some((name, _)) = self.anchors.get(&end) else { continue };
                    if first.as_deref().is_some_and(|prev| prev != name) {
                        conflicted = true;
                        break;
                    }
                    if first.is_none() {
                        first = Some(name.clone());
                    }
                }
            }
            if conflicted {
                total_findings += 1;
                let (_, net) = self.names_for(index);
                let key = format!("{}/{}", net_names::MULTIPLE_NAMES, display::token(net));
                self.kept.insert((key, index));
                if self.kept.len() > net_names::MAX_FINDINGS {
                    self.kept.pop_last();
                }
            }
        }
        let mut findings = Vec::with_capacity(self.kept.len());
        let mut truncated = total_findings > self.kept.len();
        while let Some((key, index)) = self.kept.pop_first() {
            meter.visit().await;
            let mut counts = BTreeMap::<String, usize>::new();
            let term_len = self.nets[index].len();
            for i in 0..term_len {
                meter.visit().await;
                let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                if let Some((name, _)) = self.anchors.get(&end) {
                    *counts.entry(name.clone()).or_default() += 1;
                }
            }
            let port_len = self.interfaces[index].len();
            for i in 0..port_len {
                meter.visit().await;
                let end = observe(self.interfaces[index][i]);
                if let Some((name, _)) = self.anchors.get(&end) {
                    *counts.entry(name.clone()).or_default() += 1;
                }
            }
            let total_names = counts.len();
            truncated |= total_names > net_names::MAX_NAMES;
            let mut uses: BTreeMap<String, (usize, Vec<net_names::Placement>)> =
                counts.into_iter().take(net_names::MAX_NAMES).map(|(name, count)| (name, (count, Vec::new()))).collect();
            for i in 0..term_len {
                meter.visit().await;
                let end = WireEndpoint::Terminal(observe(self.nets[index][i]));
                let Some((name, placement)) = self.anchors.get(&end) else { continue };
                let Some((_, placements)) = uses.get_mut(name.as_str()) else { continue };
                let pos = placements.partition_point(|other| net_names::placement_key(other) <= net_names::placement_key(placement));
                if pos < net_names::MAX_PLACEMENTS {
                    if placements.len() == net_names::MAX_PLACEMENTS {
                        placements.pop();
                    }
                    placements.insert(pos, placement.clone());
                }
            }
            for i in 0..port_len {
                meter.visit().await;
                let end = observe(self.interfaces[index][i]);
                let Some((name, placement)) = self.anchors.get(&end) else { continue };
                let Some((_, placements)) = uses.get_mut(name.as_str()) else { continue };
                let pos = placements.partition_point(|other| net_names::placement_key(other) <= net_names::placement_key(placement));
                if pos < net_names::MAX_PLACEMENTS {
                    if placements.len() == net_names::MAX_PLACEMENTS {
                        placements.pop();
                    }
                    placements.insert(pos, placement.clone());
                }
            }
            let names = uses
                .into_iter()
                .map(|(name, (total_placements, placements))| {
                    truncated |= total_placements > placements.len();
                    net_names::NameUse { name, placements, total_placements }
                })
                .collect();
            meter.note_name_detail();
            let (resolved_name, net) = self.names_for(index);
            findings.push(net_names::Finding {
                key,
                rule: net_names::MULTIPLE_NAMES,
                severity: "warning",
                net: net.to_owned(),
                resolved_name: resolved_name.to_owned(),
                resolution: net_names::RESOLUTION,
                names,
                total_names,
            });
        }
        net_names::Report { findings, total_findings, truncated }
    }
}
