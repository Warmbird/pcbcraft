//! Authored intent belongs to logical part terminals or wire ends; visible marks follow their owners.

use crate::{
    CommandError, Project, Session, SheetTarget,
    erc::waivers::{self, Screen},
    library::MAX_TERMINALS,
    schematic::{ElectricalType, Point, Terminal, wiring::PinNumber},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Set or remove intentional no-connect state on one or many logical terminals or wire ends.
pub const SET: &str = "schematic.set_no_connect";
/// Inspect no-connect intent and its focused unconnected-pin, dangling-end and conflict diagnostics.
pub const CHECK: &str = "schematic.check_no_connects";
/// New wires and attachment edits require explicit removal of authored termination intent.
pub const WIRE_BLOCKED: &str = "Remove the no-connect marker before connecting a wire.";
/// Bound persisted intent and detailed query allocation independently of total pin count.
pub const MAX_MARKERS: usize = 4096;
const MAX_FINDINGS: usize = 256;
mod connectivity;
mod wire_ends;
use connectivity::{BuiltConnectivity, ConnectivityJob, ConnectivityView};
use wire_ends::WireEndsJob;
pub use wire_ends::{Attachment, WireAppearance, WireAttachments, WireFinding, WireMarker, WireTarget};

/// A stable logical terminal address, independent of unit geometry and reference text.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub part: String,
    pub terminal: String,
}

impl Target {
    /// Decode a canonical part identity and exact native terminal token, rejecting extra fields.
    pub fn parse(value: &Value) -> Option<Self> {
        let target: Self = serde_json::from_value(value.clone()).ok()?;
        target.ordinal()?;
        PinNumber::new(&target.terminal)?;
        Some(target)
    }

    /// Resolve the compatibility component ID spelling to its stable numeric identity.
    fn ordinal(&self) -> Option<u64> {
        crate::schematic::wiring::parse_id(&self.part, "component-")
    }
}

/// Saved evidence of the terminal meaning accepted when a marker was authored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Intent {
    pub terminal: String,
    pub electrical_type: ElectricalType,
}

/// Validate bounded sparse intent without silently retargeting missing/incompatible terminals.
pub(crate) fn read_intents(records: Vec<Intent>) -> Result<BTreeMap<String, ElectricalType>, String> {
    if records.is_empty() || records.len() > MAX_TERMINALS {
        return Err(format!("No-connect intent must be a nonempty list of at most {MAX_TERMINALS} terminals."));
    }
    let mut intents = BTreeMap::new();
    for record in records {
        if PinNumber::new(&record.terminal).is_none() || intents.insert(record.terminal, record.electrical_type).is_some() {
            return Err("Invalid or duplicate no-connect terminal.".into());
        }
    }
    Ok(intents)
}

/// Encode only authored records, in exact terminal-token order.
pub(crate) fn write_intents(intents: &BTreeMap<String, ElectricalType>) -> Option<Vec<Intent>> {
    (!intents.is_empty()).then(|| intents.iter().map(|(terminal, &electrical_type)| Intent { terminal: terminal.clone(), electrical_type }).collect())
}

/// One current drawing of a logical terminal, suitable for navigation and marker painting.
#[derive(Clone, Debug, Serialize)]
pub struct Appearance {
    pub sheet: SheetTarget,
    pub symbol: String,
    pub at: Point,
}

/// A focused intent finding. Keys use rule and logical identity, never report ordering.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub target: Target,
    pub appearances: Vec<Appearance>,
}

/// Authored intent remains visible even when it cannot resolve to a compatible placed terminal.
#[derive(Clone, Debug, Serialize)]
pub struct Marker {
    pub target: Target,
    pub electrical_type: ElectricalType,
    pub appearances: Vec<Appearance>,
    pub issues: Vec<&'static str>,
}

/// Snapshot-qualified results; full type-conflict and power-driver ERC remain separate rules.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub markers: Vec<Marker>,
    pub total_markers: usize,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    #[serde(skip)]
    pub total_errors: usize,
    pub truncated: bool,
    pub wire_markers: Vec<WireMarker>,
    pub wire_findings: Vec<WireFinding>,
}

impl Report {
    /// Count every finding while retaining a bounded detailed prefix for UI/MCP consumers.
    fn finding(&mut self, rule: &'static str, target: &Target, appearances: Vec<Appearance>) {
        self.total_findings += 1;
        self.total_errors += usize::from(severity(rule) == "error");
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(finding(rule, target, appearances));
        }
        self.truncated = self.total_findings > self.findings.len();
    }
}

/// An open pin is a warning; a marker that conflicts with the circuit is an error.
fn severity(rule: &str) -> &'static str {
    if rule == "unconnected_pin" { "warning" } else { "error" }
}

/// The stable key of one rule's finding on one terminal.
fn finding_key(rule: &str, target: &Target) -> String {
    format!("{rule}/{}/{}", target.part, target.terminal)
}

/// Move accepted open-pin findings of `part` with their drawn pins when `pins` renumbers them.
/// The recorded circuit stays, so a waiver counts as stale if the new pin has another name or
/// type. The list keeps its finding order.
pub(crate) fn follow_open_pins(accepted: &mut Arc<Vec<waivers::Waiver>>, part: &str, pins: &BTreeMap<String, String>) {
    let key = |terminal: &str| finding_key("unconnected_pin", &Target { part: part.to_owned(), terminal: terminal.to_owned() });
    let keys: BTreeMap<_, _> = pins.iter().map(|(from, to)| (key(from), key(to))).collect();
    if !accepted.iter().any(|waiver| waiver.finding.sheet.is_none() && keys.contains_key(&waiver.finding.key)) {
        return;
    }
    let accepted = Arc::make_mut(accepted);
    for waiver in accepted.iter_mut().filter(|waiver| waiver.finding.sheet.is_none()) {
        if let Some(to) = keys.get(&waiver.finding.key) {
            waiver.finding.key.clone_from(to);
        }
    }
    accepted.sort_by(|a, b| a.finding.cmp(&b.finding));
}

/// Describe one rule's finding on one terminal.
fn finding(rule: &'static str, target: &Target, appearances: Vec<Appearance>) -> Finding {
    Finding { key: finding_key(rule, target), rule, severity: severity(rule), target: target.clone(), appearances }
}

/// The identical terminal-intent rule used by transactions and the folder writer.
pub(crate) fn valid_terminal_markers(part: &crate::schematic::PartInstance) -> bool {
    part.no_connects.len() <= MAX_TERMINALS && part.no_connects.keys().all(|token| PinNumber::new(token).is_some())
}

impl Project {
    /// Validate marker ownership and adopt the metadata required to encode authored intent.
    /// Marker-free legacy projects retain their representation. Call this on a disposable
    /// candidate before codec validation or publication; errors leave the source snapshot intact.
    pub(crate) fn prepare_no_connect_metadata(&mut self) -> Result<(), String> {
        self.validate_no_connects()?;
        if self.no_connect_count() == 0 {
            return Ok(());
        }
        if self.layout.is_none() {
            *self = self.with_board_folders(".")?;
        }
        if !self.has_sheet_occurrences() {
            *self = self.with_sheet_occurrences()?;
        }
        self.numeric_id_high_water = Some(self.allocation_high_water());
        Ok(())
    }

    /// Enforce intent budgets at every publication/encoding boundary, including compound pastes.
    pub(crate) fn validate_no_connects(&self) -> Result<(), String> {
        if !self.components.values().all(valid_terminal_markers)
            || self.no_connect_count() > MAX_MARKERS
            || self.sheets.iter().any(|sheet| sheet.no_connect_ends.iter().any(|id| !sheet.junctions.contains_key(id)))
        {
            return Err("No-connect intent exceeds its terminal or project limits.".into());
        }
        Ok(())
    }

    /// Whether this logical terminal carries explicit no-connect intent, regardless of geometry.
    pub fn has_no_connect(&self, terminal: Terminal) -> bool {
        self.terminal_symbol(terminal).and_then(|symbol| self.component(symbol)).is_some_and(|part| part.no_connects.contains_key(terminal.number()))
    }

    /// Convert a picked appearance to the logical address shared by all units of its part.
    pub fn no_connect_target(&self, terminal: Terminal) -> Option<Target> {
        let symbol = self.terminal_symbol(terminal)?;
        self.terminal_position(terminal)?;
        Some(Target { part: symbol.component_id(), terminal: terminal.number().into() })
    }

    /// The nets of `graph`, this project's whole graph, that a wire attaches to on any sheet.
    pub(crate) fn wired_nets(&self, graph: &crate::schematic::Connectivity) -> BTreeSet<usize> {
        let wires = self.sheets.iter().flat_map(|sheet| sheet.wires.iter());
        wires.flat_map(|wire| wire.terminals()).filter_map(|terminal| graph.net_index_for(terminal)).collect()
    }

    /// Check current connectivity without modifying graph caches' semantic contents or authored
    /// state. A wire stub or named contact counts as a connection; repeated bare appearances
    /// alone do not. Missing/type-changed records produce findings instead of suppressing others.
    pub fn check_no_connects(&self, revision: u64) -> Report {
        self.screen_no_connects(revision, &mut Screen::default())
    }

    /// The same check, leaving out the findings `screen` covers. Marker records keep their issues.
    pub(crate) fn screen_no_connects(&self, revision: u64, screen: &mut Screen) -> Report {
        let mut locations = BTreeMap::new();
        let graph = ConnectivityView::Warm(self.borrowed_electrical_connectivity());
        // A shared symbol contact is a net even when it has no external connection.
        let wired_nets: BTreeSet<_> = self
            .sheets
            .iter()
            .flat_map(|sheet| sheet.wires.iter())
            .flat_map(|wire| wire.terminals())
            .filter_map(|terminal| graph.net_index_for(terminal))
            .collect();
        for (sheet_index, sheet) in self.sheets.iter().enumerate() {
            for (symbol_index, symbol) in sheet.symbols.iter().enumerate() {
                locations.insert(symbol.ordinal, (sheet_index, symbol_index));
            }
        }
        let mut report = empty_report(self.id(), revision);
        for part in self.components.values() {
            check_component(self, &graph, &locations, &wired_nets, part, &mut report, screen);
        }
        self.check_wire_no_connects(&mut report, screen);
        finalize_report(&mut report);
        report
    }
}

fn empty_report(project: uuid::Uuid, revision: u64) -> Report {
    Report {
        project,
        revision,
        markers: Vec::new(),
        total_markers: 0,
        findings: Vec::new(),
        total_findings: 0,
        total_errors: 0,
        truncated: false,
        wire_markers: Vec::new(),
        wire_findings: Vec::new(),
    }
}

fn finalize_report(report: &mut Report) {
    report.truncated = report.total_findings > report.findings.len() + report.wire_findings.len()
        || report.total_markers > report.markers.len() + report.wire_markers.len();
}

/// Evaluate one logical component's no-connect markers and unconnected pins.
/// Shared by [`Project::screen_no_connects`] and [`CheckJob`] so both emit identical bytes.
fn check_component(
    project: &Project,
    graph: &ConnectivityView<'_>,
    locations: &BTreeMap<u64, (usize, usize)>,
    wired_nets: &BTreeSet<usize>,
    part: &crate::PartInstance,
    report: &mut Report,
    screen: &mut Screen,
) {
    let project_id = project.id();
    let appearances = |component, token: &str| {
        project
            .component_terminals(component, token)
            .filter_map(|terminal| {
                let &(sheet_index, symbol_index) = locations.get(&terminal.symbol)?;
                let sheet = project.sheets.get(sheet_index)?;
                let symbol = sheet.symbols.get(symbol_index)?;
                let pin = symbol.unit_definition().pin_index(token)?;
                Some(Appearance {
                    sheet: SheetTarget { project: project_id, sheet: sheet.sheet_id },
                    symbol: symbol.id(),
                    at: *symbol.pins().get(pin)?,
                })
            })
            .collect::<Vec<_>>()
    };
    let connected = |component, token: &str| {
        let mut placed = false;
        for terminal in project.component_terminals(component, token) {
            placed = true;
            if graph.net_index_for(terminal).is_some_and(|net| wired_nets.contains(&net) || graph.is_named(net)) {
                return Some(true);
            }
        }
        placed.then_some(false)
    };
    let reached = |component, token: &str| {
        let warm = project.borrowed_electrical_connectivity();
        let nets: BTreeSet<usize> = project.component_terminals(component, token).filter_map(|terminal| warm.net_index_for(terminal)).collect();
        nets.into_iter().flat_map(|net| waivers::pins_on_net(project, warm, net)).collect::<Vec<_>>()
    };
    for (token, &expected) in &part.no_connects {
        let target = Target { part: part.id(), terminal: token.clone() };
        let positions = appearances(part.ordinal, token);
        let pin = part.definition.pins().iter().find(|pin| pin.number == *token);
        let mut issues = Vec::new();
        if pin.is_none() || positions.is_empty() {
            issues.push("no_connect_missing_target");
        }
        if pin.is_some_and(|pin| project.effective_pin(part, pin).1 != expected) {
            issues.push("no_connect_incompatible_terminal");
        }
        if connected(part.ordinal, token) == Some(true) {
            issues.push("no_connect_connected");
        }
        for &rule in &issues {
            let circuit = || {
                let mut circuit = vec![json!(expected).to_string()];
                circuit.extend(pin.map(|pin| json!(project.effective_pin(part, pin)).to_string()));
                circuit.extend(reached(part.ordinal, token));
                circuit
            };
            if !screen.covers(&finding_key(rule, &target), None, circuit, || waivers::Finding::Pin(finding(rule, &target, positions.clone()))) {
                report.finding(rule, &target, positions.clone());
            }
        }
        report.total_markers += 1;
        if report.markers.len() < MAX_FINDINGS {
            report.markers.push(Marker { target, electrical_type: expected, appearances: positions, issues });
        }
    }
    for pin in part.definition.pins() {
        if !part.no_connects.contains_key(&pin.number)
            && project.effective_pin(part, pin).1 != ElectricalType::NoConnect
            && connected(part.ordinal, &pin.number) == Some(false)
        {
            let listed = report.findings.len() < MAX_FINDINGS;
            // Past the list and without a waiver to look for, the pin is only counted.
            if !listed && !screen.watches() {
                report.total_findings += 1;
                continue;
            }
            let target = Target { part: part.id(), terminal: pin.number.clone() };
            let rule = "unconnected_pin";
            let circuit = || vec![json!(project.effective_pin(part, pin)).to_string()];
            let waived = || waivers::Finding::Pin(finding(rule, &target, appearances(part.ordinal, &pin.number)));
            if screen.covers(&finding_key(rule, &target), None, circuit, waived) {
                continue;
            }
            report.finding(rule, &target, if listed { appearances(part.ordinal, &pin.number) } else { Vec::new() });
        }
    }
}

/// Resumable, bounded no-connect evaluation over an immutable project snapshot.
pub(crate) struct CheckJob {
    project: Arc<Project>,
    phase: u8,
    connectivity_job: Option<ConnectivityJob>,
    built_connectivity: Option<BuiltConnectivity>,
    sheet_index: usize,
    symbol_index: usize,
    wire_index: usize,
    locations: BTreeMap<u64, (usize, usize)>,
    wired_nets: BTreeSet<usize>,
    last_component: Option<u64>,
    wire_ends: WireEndsJob,
    completed: usize,
    total: usize,
    report: Option<Report>,
}

fn connectivity_view<'a>(project: &'a Project, built: Option<&'a BuiltConnectivity>) -> ConnectivityView<'a> {
    if let Some(built) = built {
        ConnectivityView::Built(built)
    } else if let Some(graph) = project.cached_electrical_connectivity() {
        ConnectivityView::Warm(graph)
    } else {
        ConnectivityView::Warm(project.borrowed_electrical_connectivity())
    }
}

impl CheckJob {
    /// Wire and pin-marker waiver fingerprints require the full graph and a scan of the
    /// project pins, even when the graph is warm. Leave this rule to the registry's final
    /// synchronous pass in that case. Open-pin waivers only inspect the effective pin.
    pub(crate) fn for_stepping(project: Arc<Project>, revision: u64) -> Option<Self> {
        if project.erc_waivers().iter().any(|waiver| {
            let id = &waiver.finding;
            id.sheet.is_none() && (id.key.starts_with("no_connect_") || id.key.starts_with("dangling_wire/"))
        }) {
            return None;
        }
        let cold = project.cached_electrical_connectivity().is_none();
        let sheet_work: usize = project.sheets.iter().map(|sheet| sheet.symbols.len() + sheet.wires.len() + 1).sum();
        let wire_end_work: usize = project
            .sheets
            .iter()
            .map(|sheet| {
                sheet.wires.len()
                    + sheet.net_labels.len()
                    + sheet.symbols.len()
                    + sheet.labels.len()
                    + sheet.subsheets.len()
                    + sheet.bus_entries.len()
                    + sheet.junctions.len()
                    + 1
            })
            .sum();
        let total = (if cold { sheet_work } else { 0 }) + sheet_work + project.components.len() + wire_end_work;
        let report = empty_report(project.id(), revision);
        Some(Self {
            project,
            phase: if cold { 0 } else { 1 },
            connectivity_job: cold.then(ConnectivityJob::default),
            built_connectivity: None,
            sheet_index: 0,
            symbol_index: 0,
            wire_index: 0,
            locations: BTreeMap::new(),
            wired_nets: BTreeSet::new(),
            last_component: None,
            wire_ends: WireEndsJob::default(),
            completed: 0,
            total,
            report: Some(report),
        })
    }

    pub(crate) fn progress(&self) -> (usize, usize) {
        (self.completed.min(self.total), self.total)
    }

    pub(crate) fn step(&mut self, budget: usize, screen: &mut Screen) -> bool {
        let budget = budget.max(1);
        match self.phase {
            0 => {
                if self.project.cached_electrical_connectivity().is_some() {
                    self.connectivity_job = None;
                    self.phase = 1;
                    return false;
                }
                if let Some(job) = self.connectivity_job.as_mut() {
                    if job.step(&self.project, budget, &mut self.completed) {
                        if let Some(finished) = self.connectivity_job.take() {
                            self.built_connectivity = Some(finished.into_built());
                        }
                        self.phase = 1;
                    }
                } else {
                    self.phase = 1;
                }
                false
            }
            1 => {
                let graph = connectivity_view(&self.project, self.built_connectivity.as_ref());
                let mut remaining = budget;
                while remaining > 0 && self.sheet_index < self.project.sheets.len() {
                    let sheet = &self.project.sheets[self.sheet_index];
                    if self.symbol_index < sheet.symbols.len() {
                        let end = self.symbol_index.saturating_add(remaining).min(sheet.symbols.len());
                        for (offset, symbol) in sheet.symbols[self.symbol_index..end].iter().enumerate() {
                            self.locations.insert(symbol.ordinal, (self.sheet_index, self.symbol_index + offset));
                        }
                        let processed = end - self.symbol_index;
                        self.symbol_index = end;
                        self.completed += processed;
                        remaining -= processed;
                        continue;
                    }
                    if self.wire_index < sheet.wires.len() {
                        let end = self.wire_index.saturating_add(remaining).min(sheet.wires.len());
                        for wire in &sheet.wires[self.wire_index..end] {
                            for terminal in wire.terminals() {
                                if let Some(net) = graph.net_index_for(terminal) {
                                    self.wired_nets.insert(net);
                                }
                            }
                        }
                        let processed = end - self.wire_index;
                        self.wire_index = end;
                        self.completed += processed;
                        remaining -= processed;
                        continue;
                    }
                    self.sheet_index += 1;
                    self.symbol_index = 0;
                    self.wire_index = 0;
                    self.completed += 1;
                    remaining -= 1;
                }
                if self.sheet_index >= self.project.sheets.len() {
                    self.phase = 2;
                }
                false
            }
            2 => {
                let graph = connectivity_view(&self.project, self.built_connectivity.as_ref());
                let Some(report) = self.report.as_mut() else {
                    self.phase = 4;
                    return true;
                };
                let range = match self.last_component {
                    None => self.project.components.range(..),
                    Some(last) => self.project.components.range((std::ops::Bound::Excluded(last), std::ops::Bound::Unbounded)),
                };
                let mut processed = 0;
                for (&ordinal, part) in range.take(budget) {
                    self.last_component = Some(ordinal);
                    processed += 1;
                    self.completed += 1;
                    check_component(&self.project, &graph, &self.locations, &self.wired_nets, part, report, screen);
                }
                let more = processed == budget
                    && self.last_component.is_some_and(|last| {
                        self.project.components.range((std::ops::Bound::Excluded(last), std::ops::Bound::Unbounded)).next().is_some()
                    });
                if !more {
                    self.phase = 3;
                }
                false
            }
            3 => {
                let Some(report) = self.report.as_mut() else {
                    self.phase = 4;
                    return true;
                };
                if self.wire_ends.step(&self.project, budget, &mut self.completed, report, screen) {
                    finalize_report(report);
                    self.phase = 4;
                    return true;
                }
                false
            }
            _ => true,
        }
    }

    pub(crate) fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }
}

/// Prefix a bulk no-connect refusal with the offending target's index and value, keeping the
/// error kind so clients can still tell a missing target from an invalid or over-limit one.
fn name_target(error: CommandError, index: usize, value: &Value) -> CommandError {
    let named = |message: String| format!("targets[{index}] {value}: {message}");
    match error {
        CommandError::InvalidParams(message) => CommandError::InvalidParams(named(message)),
        CommandError::NotFound(message) => CommandError::NotFound(named(message)),
        CommandError::CapExceeded(message) => CommandError::CapExceeded(named(message)),
        other => other,
    }
}

impl Project {
    /// Set or clear one logical terminal's intent in this candidate, capturing the pin's current
    /// effective electrical type when marking. Returns whether the candidate changed. Marking a
    /// terminal that already carries intent leaves it unchanged, even when its placed appearance
    /// is gone or its type has changed since: the record keeps its captured type and the check
    /// keeps reporting the conflict until the mark is removed and authored again. A new mark
    /// needs a placed appearance and room under the per-part and project marker limits;
    /// unmarking refuses only an unknown terminal that carries no retained intent. Errors leave
    /// the candidate unchanged.
    fn mark_terminal(&mut self, target: &Target, marked: bool) -> Result<bool, CommandError> {
        let id = target.ordinal().ok_or_else(|| CommandError::InvalidParams("Invalid part identity.".into()))?;
        let part = self.components.get(&id).ok_or_else(|| CommandError::NotFound("Unknown part instance.".into()))?;
        if marked && part.no_connects.contains_key(&target.terminal) {
            return Ok(false);
        }
        if !marked && !part.no_connects.contains_key(&target.terminal) && !part.definition.pins().iter().any(|pin| pin.number == target.terminal) {
            return Err(CommandError::NotFound("Unknown terminal.".into()));
        }
        let expected = if marked {
            if self.component_terminal(id, &target.terminal).is_none() {
                return Err(CommandError::InvalidParams("No placed appearance of this terminal.".into()));
            }
            Some(
                part.definition
                    .pins()
                    .iter()
                    .find(|pin| pin.number == target.terminal)
                    .map(|pin| self.effective_pin(part, pin).1)
                    .ok_or_else(|| CommandError::NotFound("Unknown terminal.".into()))?,
            )
        } else {
            None
        };
        if part.no_connects.get(&target.terminal).copied() == expected {
            return Ok(false);
        }
        if expected.is_some()
            && !part.no_connects.contains_key(&target.terminal)
            && (part.no_connects.len() >= MAX_TERMINALS || self.no_connect_count() >= MAX_MARKERS)
        {
            return Err(CommandError::CapExceeded("No-connect marker limit reached.".into()));
        }
        let part = Arc::make_mut(&mut self.components).get_mut(&id).ok_or_else(|| CommandError::NotFound("Unknown part instance.".into()))?;
        match expected {
            Some(electrical_type) => part.no_connects.insert(target.terminal.clone(), electrical_type),
            None => part.no_connects.remove(&target.terminal),
        };
        Ok(true)
    }
}

impl Session {
    /// Author or remove validated terminal or wire-end intent at the expected revision, for one
    /// `target` or a `targets` list (exactly one of the two). Every target is checked against the
    /// accumulating candidate before anything is published, so a list is one revision and one
    /// undo step, and any refusal leaves the project and revision unchanged. A list refusal
    /// names the zero-based index and value of the offending target. Targets already in the
    /// requested state, including repeats within the list, are left unchanged; a request that
    /// changes nothing is a no-op. Incompatible retained records can always be explicitly removed.
    pub(crate) fn set_no_connect(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let marked = params["marked"].as_bool().ok_or_else(|| CommandError::InvalidParams("marked must be a boolean.".into()))?;
        let (targets, listed) = match (params.get("target"), params.get("targets")) {
            (Some(target), None) => (std::slice::from_ref(target), false),
            (None, Some(Value::Array(targets))) if !targets.is_empty() && targets.len() <= MAX_MARKERS => (targets.as_slice(), true),
            (None, Some(_)) => return Err(CommandError::InvalidParams(format!("targets must list 1 to {MAX_MARKERS} targets."))),
            _ => return Err(CommandError::InvalidParams("Give exactly one of target or targets.".into())),
        };
        let original = self.open_project()?;
        let mut candidate = original.clone();
        let (mut changed, mut pins_changed) = (false, false);
        for (index, value) in targets.iter().enumerate() {
            let applied = Attachment::parse(value)
                .ok_or_else(|| CommandError::InvalidParams("Expected a part terminal or wire-end target.".into()))
                .and_then(|attachment| match attachment {
                    Attachment::Pin(target) => candidate.mark_terminal(&target, marked).inspect(|&pin| pins_changed |= pin),
                    Attachment::WireEnd(target) => candidate.mark_wire_end(&target, marked),
                });
            changed |= applied.map_err(|error| if listed { name_target(error, index, value) } else { error })?;
        }
        if !changed {
            return Ok(());
        }
        if pins_changed {
            if candidate.layout.is_none() {
                candidate = candidate.with_board_folders(".").map_err(CommandError::InvalidParams)?;
            }
            if !candidate.has_sheet_occurrences() {
                candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
            }
        }
        self.change(candidate)
    }

    /// Return one source-revision-qualified focused check through the shared ERC rule registry.
    /// Only the no-connect rule runs, and the response keeps its original shape and keys.
    pub(crate) fn no_connect_report(&self) -> Result<Value, CommandError> {
        let crate::erc::RuleResult::NoConnectCheck(check) = crate::erc::NO_CONNECT.evaluate(self.open_project()?, &self.libraries, self.revision())
        else {
            return Err(CommandError::Unavailable("the no-connect rule returned another kind of report".into()));
        };
        Ok(json!({"revision": self.revision(), "no_connect_check": check}))
    }
}

#[cfg(test)]
mod tests;
