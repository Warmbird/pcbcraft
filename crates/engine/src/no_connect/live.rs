//! Keeping the no-connect check current across edits without rerunning it on the whole project.
//!
//! A check is assembled from contributions: each sheet's wired terminals and wire-end entries,
//! and each part's findings and markers, all uncapped. [`assemble`] replays them through the
//! report's limits in the full check's order (parts in identity order, then wire ends in sheet
//! order) and resolves pin appearances lazily only for the retained detailed records.
//! [`Project::check_no_connects`] assembles freshly computed contributions; [`Live`] keeps the
//! last ones and recomputes only those an edit can change, so both produce the same report byte
//! for byte.
//!
//! The affected set is found by comparing the previous and the new snapshot's shared storage.
//! Only edits whose reach is proven are applied incrementally: the same project, the same sheets
//! in the same order, the same pin-function choices, and no sheet using names, power symbols,
//! multi-unit parts or sheet symbols, so that connectivity never crosses a sheet. Within a
//! changed sheet, wire-end-only edits refresh only wire-end entries without rebuilding
//! connectivity or recomputing parts, pose-only symbol edits refresh only placement locations,
//! and wiring or topology edits diff changed placements and wired-terminal deltas so only touched
//! parts recompute. Anything else runs the full check, which also rebuilds the cache.

use super::{Appearance, MAX_FINDINGS, Marker, Report, Target, finding, finding_key, wire_ends::WireEntry};
use crate::{
    Project, SheetTarget,
    erc::waivers::{self, Screen},
    schematic::{ElectricalType, PinNumber, Point, SymbolPlacement, Terminal, place},
    sheets::SchematicSheet,
};
use serde_json::json;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

/// One sheet's share of a check.
#[derive(Clone, Debug, Default)]
pub(super) struct Sheet {
    /// The sheet's terminals that have a wire stub or a named contact.
    pub(super) wired: BTreeSet<Terminal>,
    /// The sheet's marked or dangling wire ends, in junction order.
    pub(super) wires: Vec<WireEntry>,
}

/// Reusable per-part scratch tables so computing a K-pin part stays O(K) without per-part maps.
#[derive(Default)]
pub(super) struct PartScratch {
    pub(super) placed: HashSet<PinNumber>,
    pub(super) located: HashSet<PinNumber>,
    pub(super) wired: HashSet<PinNumber>,
    pub(super) pins: HashMap<PinNumber, usize>,
}

impl PartScratch {
    /// Reset every scratch table while retaining allocated capacity across parts.
    pub(super) fn clear(&mut self) {
        self.placed.clear();
        self.located.clear();
        self.wired.clear();
        self.pins.clear();
    }
}

/// One part's finding or marker, before the report's limits and appearance resolution apply.
#[derive(Clone, Debug)]
pub(super) enum PartEntry {
    Unconnected { component: u64, terminal: PinNumber },
    MarkerFinding { rule: &'static str, component: u64, terminal: String },
    Marker { component: u64, terminal: String, electrical_type: ElectricalType, issues: Vec<&'static str> },
}

/// Project-wide lookups that part entries and lazy appearance resolution read: where each unit
/// is drawn and which terminals are wired.
#[derive(Clone, Debug, Default)]
pub(super) struct Index {
    pub(super) locations: BTreeMap<u64, (SheetTarget, SymbolPlacement)>,
    pub(super) wired: HashMap<u64, HashSet<PinNumber>>,
}

impl Index {
    /// Index every sheet in order; a later sheet's unit wins, as in a full check.
    pub(super) fn new(project: &Project, sheets: &[Sheet]) -> Self {
        let mut index = Self::default();
        for (doc, sheet) in project.sheets.iter().zip(sheets) {
            let target = SheetTarget { project: project.id(), sheet: doc.sheet_id };
            for symbol in doc.symbols.iter() {
                index.locations.insert(symbol.ordinal, (target, symbol.clone()));
            }
            for &terminal in &sheet.wired {
                index.add_wired(terminal);
            }
        }
        index
    }

    /// Record one wired terminal on its owning symbol.
    fn add_wired(&mut self, terminal: Terminal) {
        if let Some(pin) = PinNumber::new(terminal.number()) {
            self.wired.entry(terminal.symbol).or_default().insert(pin);
        }
    }

    /// Remove one wired terminal from its owning symbol, dropping empty symbol entries.
    fn remove_wired(&mut self, terminal: Terminal) {
        if let Some(pin) = PinNumber::new(terminal.number())
            && let Some(pins) = self.wired.get_mut(&terminal.symbol)
        {
            pins.remove(&pin);
            if pins.is_empty() {
                self.wired.remove(&terminal.symbol);
            }
        }
    }
}

/// Lazily resolves pin appearances only for retained detailed records, caching large symbols so
/// high-pin parts transform their pins at most once per assembly.
struct AppearanceCache<'a> {
    project: &'a Project,
    index: &'a Index,
    large_pins: HashMap<u64, HashMap<&'a str, Point>>,
}

impl<'a> AppearanceCache<'a> {
    fn new(project: &'a Project, index: &'a Index) -> Self {
        Self { project, index, large_pins: HashMap::new() }
    }

    fn resolve(&mut self, component: u64, token: &str) -> Vec<Appearance> {
        #[cfg(test)]
        count_appearance_resolve();
        let Some(part) = self.project.components.get(&component) else { return Vec::new() };
        if PinNumber::new(token).is_none() {
            return Vec::new();
        }
        let mut appearances = Vec::new();
        for ((_, unit), &symbol_ordinal) in self.project.units.range((component, String::new())..).take_while(|((owner, _), _)| *owner == component) {
            let Some(unit_def) = part.definition.unit(unit) else { continue };
            let Some((sheet, symbol)) = self.index.locations.get(&symbol_ordinal) else { continue };
            if !std::ptr::eq(symbol.unit_definition(), unit_def) && unit_def.pin_index(token).is_none() {
                continue;
            }
            let Some(at) = self.pin_point(symbol_ordinal, symbol, token) else { continue };
            appearances.push(Appearance { sheet: *sheet, symbol: symbol.id(), at });
        }
        appearances
    }

    fn pin_point(&mut self, ordinal: u64, symbol: &'a SymbolPlacement, token: &str) -> Option<Point> {
        let unit = symbol.unit_definition();
        if unit.pins().len() <= 16 {
            let pin = unit.pins().iter().find(|pin| pin.number == token)?;
            #[cfg(test)]
            count_pin_transform();
            let (x, y) = place(pin.offset.x_nm, pin.offset.y_nm, symbol.turns(), symbol.is_mirrored());
            return Some(Point { x_nm: symbol.position.x_nm + x, y_nm: symbol.position.y_nm + y });
        }
        let map = self.large_pins.entry(ordinal).or_insert_with(|| {
            let mut pins = HashMap::with_capacity(unit.pins().len());
            for pin in unit.pins() {
                #[cfg(test)]
                count_pin_transform();
                let (x, y) = place(pin.offset.x_nm, pin.offset.y_nm, symbol.turns(), symbol.is_mirrored());
                pins.entry(pin.number.as_str()).or_insert(Point { x_nm: symbol.position.x_nm + x, y_nm: symbol.position.y_nm + y });
            }
            pins
        });
        map.get(token).copied()
    }
}

/// Replay contributions through the report's limits in the full check's order, leaving out
/// findings `screen` covers.
pub(super) fn assemble<'a>(
    project: &Project,
    revision: u64,
    index: &Index,
    parts: impl Iterator<Item = &'a [PartEntry]>,
    wires: impl Iterator<Item = &'a [WireEntry]>,
    screen: &mut Screen,
) -> Report {
    let mut report = Report {
        project: project.id(),
        revision,
        markers: Vec::new(),
        total_markers: 0,
        findings: Vec::new(),
        total_findings: 0,
        total_errors: 0,
        truncated: false,
        wire_markers: Vec::new(),
        wire_findings: Vec::new(),
    };
    let mut cache = AppearanceCache::new(project, index);
    for entry in parts.flatten() {
        match entry {
            PartEntry::Unconnected { component, terminal } => {
                let token = terminal.as_str();
                if screen.watches() {
                    let target = Target { part: format!("component-{component}"), terminal: token.to_owned() };
                    let circuit = || {
                        project
                            .components
                            .get(component)
                            .and_then(|part| {
                                part.definition
                                    .pins()
                                    .iter()
                                    .find(|pin| pin.number == token)
                                    .map(|pin| vec![json!(project.effective_pin(part, pin)).to_string()])
                            })
                            .unwrap_or_default()
                    };
                    let waived = || waivers::Finding::Pin(finding("unconnected_pin", &target, cache.resolve(*component, token)));
                    if screen.covers(&finding_key("unconnected_pin", &target), None, circuit, waived) {
                        continue;
                    }
                }
                report.record_finding("unconnected_pin", || {
                    (Target { part: format!("component-{component}"), terminal: token.to_owned() }, cache.resolve(*component, token))
                });
            }
            PartEntry::MarkerFinding { rule, component, terminal } => {
                if screen.watches() {
                    let target = Target { part: format!("component-{component}"), terminal: terminal.clone() };
                    let circuit = || {
                        let Some(part) = project.components.get(component) else { return Vec::new() };
                        let Some(&expected) = part.no_connects.get(terminal) else { return Vec::new() };
                        let pin = part.definition.pins().iter().find(|pin| pin.number == *terminal);
                        let graph = project.borrowed_electrical_connectivity();
                        let nets: BTreeSet<usize> =
                            project.component_terminals(*component, terminal).filter_map(|terminal| graph.net_index_for(terminal)).collect();
                        let mut circuit = vec![json!(expected).to_string()];
                        circuit.extend(pin.map(|pin| json!(project.effective_pin(part, pin)).to_string()));
                        circuit.extend(nets.into_iter().flat_map(|net| waivers::pins_on_net(project, graph, net)));
                        circuit
                    };
                    let waived = || waivers::Finding::Pin(finding(rule, &target, cache.resolve(*component, terminal)));
                    if screen.covers(&finding_key(rule, &target), None, circuit, waived) {
                        continue;
                    }
                }
                report.record_finding(rule, || {
                    (Target { part: format!("component-{component}"), terminal: terminal.clone() }, cache.resolve(*component, terminal))
                });
            }
            PartEntry::Marker { component, terminal, electrical_type, issues } => {
                report.total_markers += 1;
                if report.markers.len() < MAX_FINDINGS {
                    report.markers.push(Marker {
                        target: Target { part: format!("component-{component}"), terminal: terminal.clone() },
                        electrical_type: *electrical_type,
                        appearances: cache.resolve(*component, terminal),
                        issues: issues.clone(),
                    });
                }
            }
        }
    }
    for entry in wires.flatten() {
        if let Some(marker) = &entry.marker {
            report.total_markers += 1;
            if report.markers.len() + report.wire_markers.len() < MAX_FINDINGS {
                report.wire_markers.push(marker.clone());
            }
        }
        if let Some(finding) = &entry.finding {
            if screen.watches() {
                let circuit = || {
                    let graph = project.borrowed_electrical_connectivity();
                    finding
                        .target
                        .endpoint()
                        .and_then(|endpoint| graph.net_index_for_endpoint(endpoint))
                        .map(|net| waivers::counted(graph.net_names(net), waivers::pins_on_net(project, graph, net)))
                        .unwrap_or_default()
                };
                if screen.covers(&finding.key, None, circuit, || waivers::Finding::WireEnd(finding.clone())) {
                    continue;
                }
            }
            report.total_findings += 1;
            report.total_errors += usize::from(finding.severity == "error");
            if report.findings.len() + report.wire_findings.len() < MAX_FINDINGS {
                report.wire_findings.push(finding.clone());
            }
        }
    }
    report.truncated = report.total_findings > report.findings.len() + report.wire_findings.len()
        || report.total_markers > report.markers.len() + report.wire_markers.len();
    report
}

/// How many checks ran on the whole project and how many recomputed only an edit's affected set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Runs {
    pub full: u64,
    pub incremental: u64,
}

/// The contributions of the last checked snapshot.
#[derive(Clone, Debug)]
struct Cache {
    project: Project,
    sheets: Vec<Sheet>,
    index: Index,
    parts: BTreeMap<u64, Vec<PartEntry>>,
}

impl Cache {
    /// Compute every contribution of `project`, as a full check does.
    fn full(project: &Project) -> Self {
        let sheets = project.no_connect_sheets();
        let index = Index::new(project, &sheets);
        let mut scratch = PartScratch::default();
        let parts = project.components.values().map(|part| (part.ordinal, project.part_entries(part, &index, &mut scratch))).collect();
        Self { project: project.clone(), sheets, index, parts }
    }

    /// Move the cache to `project`, recomputing only the sheets and parts the change can reach.
    /// `None` when that reach is not proven; the caller then runs the full check.
    fn update(mut self, project: &Project) -> Option<Self> {
        let old = &self.project;
        if old.id() != project.id()
            || !local(old)
            || !local(project)
            || !Arc::ptr_eq(&old.pin_functions, &project.pin_functions)
            || old.sheets.len() != project.sheets.len()
            || old.sheets.iter().zip(project.sheets.iter()).any(|(a, b)| a.sheet_id != b.sheet_id)
        {
            return None;
        }
        let targets = project.sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
        let mut parts = BTreeSet::new();
        let mut removed_symbols = Vec::new();
        let mut updated_symbols = Vec::new();
        let mut removed_wired = Vec::new();
        let mut added_wired = Vec::new();

        for (i, (a, b)) in old.sheets.iter().zip(project.sheets.iter()).enumerate() {
            if same_sheet(a, b) {
                continue;
            }
            let target = *targets.get(i)?;
            let symbols_changed = !Arc::ptr_eq(&a.symbols, &b.symbols);
            let wires_changed = !Arc::ptr_eq(&a.wires, &b.wires);
            let wire_ends_changed = wires_changed
                || !Arc::ptr_eq(&a.junctions, &b.junctions)
                || !Arc::ptr_eq(&a.no_connect_ends, &b.no_connect_ends)
                || !Arc::ptr_eq(&a.bus_entries, &b.bus_entries);

            let mut topology_changed = false;
            if symbols_changed {
                let delta = diff_symbols(&a.symbols, &b.symbols);
                topology_changed = delta.topology_changed;
                removed_symbols.extend(delta.removed_ordinals);
                parts.extend(delta.affected_parts);
                updated_symbols.extend(delta.updated_symbols.into_iter().map(|symbol| (target, symbol)));
            }

            if wires_changed || topology_changed {
                let view = project.for_sheet(target)?;
                let new_wired = view.no_connect_sheet_wired();
                let sheet_state = self.sheets.get_mut(i)?;
                let old_wired = &sheet_state.wired;
                for &terminal in old_wired.difference(&new_wired) {
                    removed_wired.push(terminal);
                    if let Some((_, symbol)) = self.index.locations.get(&terminal.symbol) {
                        parts.insert(symbol.component);
                    }
                }
                for &terminal in new_wired.difference(old_wired) {
                    added_wired.push(terminal);
                }
                sheet_state.wired = new_wired;
            }

            if wire_ends_changed {
                let view = project.for_sheet(target)?;
                self.sheets.get_mut(i)?.wires = view.wire_entries(target);
            }
        }

        if !Arc::ptr_eq(&old.components, &project.components) {
            let differs = |id: &u64| match (old.components.get(id), project.components.get(id)) {
                (Some(a), Some(b)) => !Arc::ptr_eq(&a.definition, &b.definition) || a.no_connects != b.no_connects,
                _ => true,
            };
            parts.extend(old.components.keys().chain(project.components.keys()).copied().filter(|id| differs(id)));
        }
        if !Arc::ptr_eq(&old.units, &project.units) {
            parts.extend(old.units.iter().filter(|(key, symbol)| project.units.get(*key) != Some(*symbol)).map(|((part, _), _)| *part));
            parts.extend(project.units.iter().filter(|(key, symbol)| old.units.get(*key) != Some(*symbol)).map(|((part, _), _)| *part));
        }

        for ordinal in removed_symbols {
            self.index.locations.remove(&ordinal);
        }
        for terminal in removed_wired {
            self.index.remove_wired(terminal);
        }
        for (target, symbol) in updated_symbols {
            self.index.locations.insert(symbol.ordinal, (target, symbol));
        }
        for terminal in added_wired {
            self.index.add_wired(terminal);
            if let Some((_, symbol)) = self.index.locations.get(&terminal.symbol) {
                parts.insert(symbol.component);
            }
        }

        if !parts.is_empty() {
            let mut scratch = PartScratch::default();
            for part in parts {
                match project.components.get(&part) {
                    Some(instance) => {
                        self.parts.insert(part, project.part_entries(instance, &self.index, &mut scratch));
                    }
                    None => {
                        self.parts.remove(&part);
                    }
                }
            }
        }
        self.project = project.clone();
        Some(self)
    }

    /// Assemble the cached contributions into the report a full check gives for `revision`.
    fn report(&self, revision: u64, screen: &mut Screen) -> Report {
        assemble(
            &self.project,
            revision,
            &self.index,
            self.parts.values().map(Vec::as_slice),
            self.sheets.iter().map(|sheet| sheet.wires.as_slice()),
            screen,
        )
    }
}

/// Differences between one sheet's old and new symbol placements.
#[derive(Default)]
struct SymbolDelta {
    topology_changed: bool,
    removed_ordinals: Vec<u64>,
    updated_symbols: Vec<SymbolPlacement>,
    affected_parts: Vec<u64>,
}

/// Compare two symbol slices to find removed, added, identity-changed and pose-changed symbols.
fn diff_symbols(old: &[SymbolPlacement], new: &[SymbolPlacement]) -> SymbolDelta {
    let mut delta = SymbolDelta::default();
    let sorted = old.is_sorted_by(|a, b| a.ordinal < b.ordinal) && new.is_sorted_by(|a, b| a.ordinal < b.ordinal);
    if sorted {
        let (mut i, mut j) = (0, 0);
        while let (Some(a), Some(b)) = (old.get(i), new.get(j)) {
            match a.ordinal.cmp(&b.ordinal) {
                Ordering::Less => {
                    delta.topology_changed = true;
                    delta.removed_ordinals.push(a.ordinal);
                    delta.affected_parts.push(a.component);
                    i += 1;
                }
                Ordering::Greater => {
                    delta.topology_changed = true;
                    delta.updated_symbols.push(b.clone());
                    delta.affected_parts.push(b.component);
                    j += 1;
                }
                Ordering::Equal => {
                    record_symbol_pair(a, b, &mut delta);
                    i += 1;
                    j += 1;
                }
            }
        }
        if let Some(rest) = old.get(i..) {
            for a in rest {
                delta.topology_changed = true;
                delta.removed_ordinals.push(a.ordinal);
                delta.affected_parts.push(a.component);
            }
        }
        if let Some(rest) = new.get(j..) {
            for b in rest {
                delta.topology_changed = true;
                delta.updated_symbols.push(b.clone());
                delta.affected_parts.push(b.component);
            }
        }
        return delta;
    }
    let old_map: BTreeMap<u64, &SymbolPlacement> = old.iter().map(|symbol| (symbol.ordinal, symbol)).collect();
    let new_map: BTreeMap<u64, &SymbolPlacement> = new.iter().map(|symbol| (symbol.ordinal, symbol)).collect();
    for (&ordinal, &a) in &old_map {
        match new_map.get(&ordinal) {
            Some(&b) => record_symbol_pair(a, b, &mut delta),
            None => {
                delta.topology_changed = true;
                delta.removed_ordinals.push(ordinal);
                delta.affected_parts.push(a.component);
            }
        }
    }
    for (&ordinal, &b) in &new_map {
        if !old_map.contains_key(&ordinal) {
            delta.topology_changed = true;
            delta.updated_symbols.push(b.clone());
            delta.affected_parts.push(b.component);
        }
    }
    delta
}

/// Record how one existing symbol placement changed between snapshots.
fn record_symbol_pair(a: &SymbolPlacement, b: &SymbolPlacement, delta: &mut SymbolDelta) {
    if !same_placement_identity(a, b) {
        delta.topology_changed = true;
        delta.affected_parts.push(a.component);
        delta.affected_parts.push(b.component);
        delta.updated_symbols.push(b.clone());
    } else if !same_placement_pose(a, b) {
        delta.updated_symbols.push(b.clone());
    }
}

/// Whether two placements share the same logical owner, unit and pinned symbol definition.
fn same_placement_identity(a: &SymbolPlacement, b: &SymbolPlacement) -> bool {
    a.ordinal == b.ordinal
        && a.component == b.component
        && a.unit_index == b.unit_index
        && a.unit == b.unit
        && Arc::ptr_eq(&a.definition, &b.definition)
}

/// Whether two placements have identical pin coordinates (ignoring non-electrical field layout).
fn same_placement_pose(a: &SymbolPlacement, b: &SymbolPlacement) -> bool {
    a.position == b.position && a.turns() == b.turns() && a.is_mirrored() == b.is_mirrored()
}

/// Whether every terminal's connectivity is decided on its own sheet by wires alone.
fn local(project: &Project) -> bool {
    !project.requires_project_graph() && project.sheets.iter().all(|sheet| sheet.subsheets.is_empty())
}

/// Whether a sheet's check inputs are the same shared storage in both snapshots.
fn same_sheet(a: &SchematicSheet, b: &SchematicSheet) -> bool {
    a.sheet_id == b.sheet_id
        && Arc::ptr_eq(&a.symbols, &b.symbols)
        && Arc::ptr_eq(&a.wires, &b.wires)
        && Arc::ptr_eq(&a.junctions, &b.junctions)
        && Arc::ptr_eq(&a.labels, &b.labels)
        && Arc::ptr_eq(&a.net_labels, &b.net_labels)
        && Arc::ptr_eq(&a.subsheets, &b.subsheets)
        && Arc::ptr_eq(&a.no_connect_ends, &b.no_connect_ends)
        && Arc::ptr_eq(&a.bus_entries, &b.bus_entries)
}

/// The no-connect check kept current across edits. Each call returns exactly the report of
/// [`Project::check_no_connects`] for that snapshot and revision; only the work differs.
#[derive(Clone, Debug, Default)]
pub struct Live {
    cache: Option<Cache>,
    runs: Runs,
}

impl Live {
    /// Check `project` at `revision`, reusing the last snapshot's contributions when the change
    /// between them is proven to stay within its affected set, and running in full otherwise.
    pub fn check(&mut self, project: &Project, revision: u64) -> Report {
        self.screen(project, revision, &mut Screen::default())
    }

    /// The same check, leaving out the findings `screen` covers.
    pub(crate) fn screen(&mut self, project: &Project, revision: u64, screen: &mut Screen) -> Report {
        let cache = match self.cache.take().and_then(|cache| cache.update(project)) {
            Some(cache) => {
                self.runs.incremental += 1;
                cache
            }
            None => {
                self.runs.full += 1;
                Cache::full(project)
            }
        };
        let report = cache.report(revision, screen);
        self.cache = Some(cache);
        report
    }

    /// Forget the last snapshot, so the next check runs in full.
    pub fn reset(&mut self) {
        self.cache = None;
    }

    /// How the checks so far ran.
    pub fn runs(&self) -> Runs {
        self.runs
    }
}

#[cfg(test)]
thread_local! {
    static CONNECTIVITY_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PART_RECOMPUTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static APPEARANCE_RESOLVES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PIN_TRANSFORMS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn count_connectivity_build() {
    CONNECTIVITY_BUILDS.set(CONNECTIVITY_BUILDS.get() + 1);
}

#[cfg(test)]
pub(super) fn count_part_recompute() {
    PART_RECOMPUTES.set(PART_RECOMPUTES.get() + 1);
}

#[cfg(test)]
fn count_appearance_resolve() {
    APPEARANCE_RESOLVES.set(APPEARANCE_RESOLVES.get() + 1);
}

#[cfg(test)]
fn count_pin_transform() {
    PIN_TRANSFORMS.set(PIN_TRANSFORMS.get() + 1);
}

#[cfg(test)]
mod tests;
