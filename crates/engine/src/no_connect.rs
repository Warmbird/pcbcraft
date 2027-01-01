//! Authored intent belongs to logical part terminals or wire ends; visible marks follow their owners.

use crate::{
    CommandError, PartInstance, Project, Session, SheetTarget,
    erc::waivers::{self, Screen},
    library::MAX_TERMINALS,
    schematic::{Connectivity, ElectricalType, Point, Terminal, wiring::PinNumber},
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
mod live;
mod wire_ends;
pub use live::{Live, Runs};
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
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Appearance {
    pub sheet: SheetTarget,
    pub symbol: String,
    pub at: Point,
}

/// A focused intent finding. Keys use rule and logical identity, never report ordering.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub key: String,
    #[serde(deserialize_with = "crate::erc::transport::label")]
    pub rule: crate::erc::transport::Label,
    #[serde(deserialize_with = "crate::erc::transport::label")]
    pub severity: crate::erc::transport::Label,
    pub target: Target,
    pub appearances: Vec<Appearance>,
}

/// Authored intent remains visible even when it cannot resolve to a compatible placed terminal.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Marker {
    pub target: Target,
    pub electrical_type: ElectricalType,
    pub appearances: Vec<Appearance>,
    #[serde(deserialize_with = "crate::erc::transport::labels")]
    pub issues: Vec<&'static str>,
}

/// Snapshot-qualified results; full type-conflict and power-driver ERC remain separate rules.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub markers: Vec<Marker>,
    pub total_markers: usize,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    /// How many of `total_findings` are errors, counted past the detailed list. Not serialized.
    #[serde(skip)]
    pub total_errors: usize,
    pub truncated: bool,
    pub wire_markers: Vec<WireMarker>,
    pub wire_findings: Vec<WireFinding>,
}

impl Report {
    /// Count every finding while retaining a bounded detailed prefix for UI/MCP consumers.
    fn record_finding(&mut self, rule: &'static str, detail: impl FnOnce() -> (Target, Vec<Appearance>)) {
        self.total_findings += 1;
        self.total_errors += usize::from(severity(rule) == "error");
        if self.findings.len() < MAX_FINDINGS {
            let (target, appearances) = detail();
            self.findings.push(finding(rule, &target, appearances));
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
        let sheets = self.no_connect_sheets();
        let index = live::Index::new(self, &sheets);
        let mut scratch = live::PartScratch::default();
        let parts = self.components.values().map(|part| self.part_entries(part, &index, &mut scratch)).collect::<Vec<_>>();
        live::assemble(self, revision, &index, parts.iter().map(Vec::as_slice), sheets.iter().map(|sheet| sheet.wires.as_slice()), screen)
    }

    /// Each sheet's share of a check, in sheet order: its wired terminals and its wire-end
    /// entries. Uses the whole-project electrical graph so cross-sheet nets, named contacts and
    /// shared symbol contacts are handled identically to a full check.
    fn no_connect_sheets(&self) -> Vec<live::Sheet> {
        let graph = self.borrowed_electrical_connectivity();
        // A shared symbol contact is a net even when it has no external connection.
        let wired_nets = self.wired_nets(graph);
        let mut wired_by_symbol: std::collections::HashMap<u64, Vec<Terminal>> = std::collections::HashMap::new();
        for (net, terminals) in graph.nets.iter().enumerate() {
            if wired_nets.contains(&net) || !graph.net_names(net).is_empty() {
                for &terminal in terminals {
                    wired_by_symbol.entry(terminal.symbol).or_default().push(terminal);
                }
            }
        }
        self.sheets
            .iter()
            .enumerate()
            .map(|(sheet_index, sheet)| {
                let mut share = live::Sheet::default();
                if !wired_by_symbol.is_empty() {
                    for symbol in sheet.symbols.iter() {
                        if let Some(terminals) = wired_by_symbol.get(&symbol.ordinal) {
                            share.wired.extend(terminals.iter().copied());
                        }
                    }
                }
                if !sheet.junctions.is_empty() {
                    let view = Self { sheet_index, ..self.clone() };
                    share.wires = view.wire_entries(SheetTarget { project: self.id(), sheet: sheet.sheet_id });
                }
                share
            })
            .collect()
    }

    /// One sheet's wired terminals on a sheet-local project (no net labels, hierarchy, power
    /// symbols or multi-unit parts). Builds only that sheet's wire graph, without touching
    /// unchanged sheets or building the project-wide named graph.
    fn no_connect_sheet_wired(&self) -> BTreeSet<Terminal> {
        #[cfg(test)]
        live::count_connectivity_build();
        let graph = Connectivity::build(self.symbols(), self.wires());
        // A shared symbol contact is a net even when it has no external connection.
        let wired_nets: BTreeSet<_> =
            self.wires().iter().flat_map(|wire| wire.terminals()).filter_map(|terminal| graph.net_index_for(terminal)).collect();
        let mut wired = BTreeSet::new();
        for net in wired_nets {
            if let Some(terminals) = graph.nets.get(net) {
                for &terminal in terminals {
                    if self.terminal_symbol(terminal).is_some() {
                        wired.insert(terminal);
                    }
                }
            }
        }
        wired
    }

    /// One part's findings and markers, uncapped and in the order a full check reports them:
    /// for each authored marker its findings and then the marker, then its unconnected pins.
    /// Detailed pin appearances are resolved lazily during assembly only for retained records.
    fn part_entries(&self, part: &PartInstance, index: &live::Index, scratch: &mut live::PartScratch) -> Vec<live::PartEntry> {
        #[cfg(test)]
        live::count_part_recompute();
        scratch.clear();
        let has_markers = !part.no_connects.is_empty();
        for ((_, unit), &symbol_ordinal) in self.units.range((part.ordinal, String::new())..).take_while(|((owner, _), _)| *owner == part.ordinal) {
            let Some(unit_def) = part.definition.unit(unit) else { continue };
            let wired_on_symbol = index.wired.get(&symbol_ordinal);
            let located_unit = index.locations.get(&symbol_ordinal).map(|(_, symbol)| symbol.unit_definition());
            let same_unit = located_unit.is_some_and(|other| std::ptr::eq(other, unit_def));
            let located_other = if has_markers && !same_unit {
                located_unit.map(|other| other.pins().iter().filter_map(|pin| PinNumber::new(&pin.number)).collect::<std::collections::HashSet<_>>())
            } else {
                None
            };
            for pin in unit_def.pins() {
                let Some(number) = PinNumber::new(&pin.number) else { continue };
                scratch.placed.insert(number);
                if wired_on_symbol.is_some_and(|set| set.contains(&number)) {
                    scratch.wired.insert(number);
                }
                if has_markers && (same_unit || located_other.as_ref().is_some_and(|set| set.contains(&number))) {
                    scratch.located.insert(number);
                }
            }
        }
        let mut entries = Vec::new();
        if has_markers {
            for (i, pin) in part.definition.pins().iter().enumerate() {
                if let Some(number) = PinNumber::new(&pin.number) {
                    scratch.pins.entry(number).or_insert(i);
                }
            }
            for (token, &expected) in &part.no_connects {
                let pin_number = PinNumber::new(token);
                let pin = pin_number
                    .and_then(|number| scratch.pins.get(&number))
                    .and_then(|&i| part.definition.pins().get(i))
                    .or_else(|| part.definition.pins().iter().find(|pin| pin.number == *token));
                let has_appearance = pin_number.is_some_and(|number| scratch.located.contains(&number));
                let is_connected = pin_number.is_some_and(|number| scratch.wired.contains(&number));
                let mut issues = Vec::new();
                if pin.is_none() || !has_appearance {
                    issues.push("no_connect_missing_target");
                }
                if pin.is_some_and(|pin| self.effective_pin(part, pin).1 != expected) {
                    issues.push("no_connect_incompatible_terminal");
                }
                if is_connected {
                    issues.push("no_connect_connected");
                }
                for &rule in &issues {
                    entries.push(live::PartEntry::MarkerFinding { rule, component: part.ordinal, terminal: token.clone() });
                }
                entries.push(live::PartEntry::Marker { component: part.ordinal, terminal: token.clone(), electrical_type: expected, issues });
            }
        }
        for pin in part.definition.pins() {
            let Some(number) = PinNumber::new(&pin.number) else { continue };
            if !part.no_connects.contains_key(&pin.number)
                && self.effective_pin(part, pin).1 != ElectricalType::NoConnect
                && scratch.placed.contains(&number)
                && !scratch.wired.contains(&number)
            {
                entries.push(live::PartEntry::Unconnected { component: part.ordinal, terminal: number });
            }
        }
        entries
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
        let crate::erc::RuleResult::NoConnectCheck(check) = crate::erc::NO_CONNECT.evaluate(self.open_project()?, self.revision()) else {
            return Err(CommandError::Unavailable("the no-connect rule returned another kind of report".into()));
        };
        Ok(json!({"revision": self.revision(), "no_connect_check": check}))
    }
}

#[cfg(test)]
mod tests;
