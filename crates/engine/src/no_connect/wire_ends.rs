//! Intentional wire terminations retain endpoint identity without changing the electrical graph.
use super::*;
use crate::schematic::WireEndpoint;

/// A project-unique free junction belonging to a wire, independent of coordinates or net names.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireTarget {
    pub junction: String,
}

impl WireTarget {
    /// Resolve the same canonical identity used by wire edits without parsing it in the UI.
    pub fn endpoint(&self) -> Option<WireEndpoint> {
        self.ordinal().map(WireEndpoint::Junction)
    }

    /// Resolve the canonical endpoint identity accepted by commands and reports.
    pub(crate) fn ordinal(&self) -> Option<u64> {
        crate::schematic::wiring::parse_id(&self.junction, "junction-")
    }
}

/// Marker targets keep the existing part/terminal vocabulary and add a distinct wire-end form.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Attachment {
    Pin(Target),
    WireEnd(WireTarget),
}

impl From<Target> for Attachment {
    fn from(target: Target) -> Self {
        Self::Pin(target)
    }
}

impl Attachment {
    /// Parse either exact target shape, rejecting unknown fields and malformed identities.
    pub fn parse(value: &Value) -> Option<Self> {
        if let Some(target) = Target::parse(value) {
            return Some(Self::Pin(target));
        }
        let target: WireTarget = serde_json::from_value(value.clone()).ok()?;
        target.ordinal()?;
        Some(Self::WireEnd(target))
    }
}

/// A navigable wire endpoint on an explicitly addressed sheet.
#[derive(Clone, Debug, Serialize)]
pub struct WireAppearance {
    pub sheet: SheetTarget,
    pub wire: String,
    pub at: Point,
}

/// Saved termination intent and any conflict with the current endpoint topology.
#[derive(Clone, Debug, Serialize)]
pub struct WireMarker {
    pub target: WireTarget,
    pub appearance: WireAppearance,
    pub issues: Vec<&'static str>,
}

/// A dangling wire warning or a previously marked end that is no longer a free end.
#[derive(Clone, Debug, Serialize)]
pub struct WireFinding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub target: WireTarget,
    pub appearance: WireAppearance,
}

/// Snapshot-derived validation shared by editing and cursor target caches. Keeping only
/// marked coordinates avoids rescanning pins for each merge or pointer movement.
#[derive(Clone, Debug, Default)]
pub struct WireAttachments {
    blocked: BTreeSet<(i64, i64)>,
}

impl WireAttachments {
    /// New attachments at intentional terminations require removing the mark first.
    /// This checks coordinates as well as identity aliases and never changes the snapshot.
    pub fn check(&self, at: Point) -> Result<(), CommandError> {
        if self.blocked.contains(&(at.x_nm, at.y_nm)) { Err(CommandError::InvalidParams(WIRE_BLOCKED.into())) } else { Ok(()) }
    }
}

impl Project {
    /// Count all authored pin and wire-end markers against one project-wide budget.
    pub(crate) fn no_connect_count(&self) -> usize {
        self.components.values().map(|part| part.no_connects.len()).sum::<usize>()
            + self.sheets.iter().map(|sheet| sheet.no_connect_ends.len()).sum::<usize>()
    }

    /// Whether a bus entry's wire end sits on this sheet point, which connects a wire ending there.
    pub(crate) fn on_bus_entry(&self, at: Point) -> bool {
        self.bus_entry_wire_ends().any(|end| end == at)
    }

    /// Count explicit incident edges; geometric crossings alone never create an endpoint.
    pub fn wire_end_degree(&self, id: u64) -> usize {
        self.wires().iter().filter(|wire| wire.endpoints().contains(&WireEndpoint::Junction(id))).count()
    }

    /// Build endpoint degree once for a sheet scan rather than rescanning every wire per end.
    pub(crate) fn wire_end_degrees(&self) -> BTreeMap<u64, usize> {
        let mut degree = BTreeMap::new();
        for end in self.wires().iter().flat_map(|wire| wire.endpoints()) {
            if let WireEndpoint::Junction(id) = end {
                *degree.entry(id).or_insert(0usize) += 1;
            }
        }
        degree
    }

    /// Pickable physical wire ends on this sheet, independent of the net's naming or membership.
    pub fn wire_end_targets(&self) -> impl Iterator<Item = (WireTarget, Point)> + '_ {
        let degree = self.wire_end_degrees();
        self.junctions
            .iter()
            .filter(move |(id, _)| degree.get(id) == Some(&1))
            .map(|(&id, &at)| (WireTarget { junction: format!("junction-{id}") }, at))
    }

    /// Only exact contacts count here, not a name elsewhere on the same net.
    fn wire_named_contacts(&self, sheet: &crate::sheets::SchematicSheet) -> BTreeSet<(i64, i64)> {
        sheet
            .net_labels
            .iter()
            .filter(|label| label.style.contact())
            .map(|label| label.at)
            .chain(sheet.symbols.iter().filter_map(|symbol| self.power_terminal_marker(symbol).map(|(_, _, at)| at)))
            .chain(sheet.labels.iter().map(|label| label.at))
            .chain(sheet.subsheets.iter().flat_map(|block| self.sheet_pins(block).map(|pin| pin.at)))
            .chain(sheet.bus_entries.iter().map(|entry| entry.wire_end()))
            .map(|at| (at.x_nm, at.y_nm))
            .collect()
    }

    /// Whether a marked end is connected anyway, the condition ERC reports as
    /// `no_connect_not_dangling` and the canvas paints as a conflict: another wire shares the
    /// end, or a label, power port, sheet pin or bus entry wire end sits exactly on it.
    /// `degree` and `named` come from [`Self::wire_end_degrees`] and
    /// [`Self::wire_named_contacts`] for the same sheet.
    fn marked_wire_end_conflicts(degree: &BTreeMap<u64, usize>, named: &BTreeSet<(i64, i64)>, id: u64, at: Point) -> bool {
        degree.get(&id) != Some(&1) || named.contains(&(at.x_nm, at.y_nm))
    }

    /// Authored markers on this sheet with the same conflict decision ERC reports, so a mark that
    /// gained another wire or an exact named contact is flagged. Waivers do not affect it.
    pub fn wire_end_marks(&self) -> impl Iterator<Item = (WireTarget, Point, bool)> + '_ {
        let (degree, named) = if self.no_connect_ends.is_empty() {
            (BTreeMap::new(), BTreeSet::new())
        } else {
            (self.wire_end_degrees(), self.wire_named_contacts(self))
        };
        self.no_connect_ends.iter().filter_map(move |&id| {
            let at = *self.junctions.get(&id)?;
            Some((WireTarget { junction: format!("junction-{id}") }, at, Self::marked_wire_end_conflicts(&degree, &named, id, at)))
        })
    }

    /// Inspect either marker kind without changing coordinates or electrical connectivity.
    pub fn has_no_connect_attachment(&self, target: &Attachment) -> bool {
        match target {
            Attachment::Pin(target) => {
                target.ordinal().and_then(|id| self.components.get(&id)).is_some_and(|part| part.no_connects.contains_key(&target.terminal))
            }
            Attachment::WireEnd(target) => target.ordinal().is_some_and(|id| self.sheets.iter().any(|sheet| sheet.no_connect_ends.contains(&id))),
        }
    }

    /// Capture this sheet's no-connect attachment rule once for an edit or view target cache.
    /// The immutable policy uses exact model positions, including aliases of an endpoint.
    pub fn wire_attachment_policy(&self) -> WireAttachments {
        WireAttachments { blocked: self.no_connect_appearances().map(|(_, at)| (at.x_nm, at.y_nm)).collect() }
    }

    /// Every visible authored mark on the projected sheet, resolved from its current owner.
    /// Repeated drawings share a target identity but may supply more than one position.
    pub fn no_connect_appearances(&self) -> impl Iterator<Item = (Attachment, Point)> + '_ {
        let pins =
            self.symbols().iter().filter(|symbol| self.component(symbol).is_some_and(|part| !part.no_connects.is_empty())).flat_map(move |symbol| {
                symbol
                    .terminals()
                    .into_iter()
                    .zip(symbol.pins())
                    .filter(move |(pin, _)| self.has_no_connect(*pin))
                    .map(move |(pin, at)| (Attachment::Pin(Target { part: symbol.component_id(), terminal: pin.number().into() }), at))
            });
        let ends = self
            .no_connect_ends
            .iter()
            .filter_map(|&id| Some((Attachment::WireEnd(WireTarget { junction: format!("junction-{id}") }), *self.junctions.get(&id)?)));
        pins.chain(ends)
    }

    /// Clear validated sheet-local intent in a disposable candidate before group publication.
    /// Its owner and actual electrical connectivity are preserved.
    pub(crate) fn remove_no_connect_attachment(&mut self, target: &Attachment) {
        match target {
            Attachment::Pin(pin) => {
                if let Some(id) = pin.ordinal()
                    && let Some(part) = Arc::make_mut(&mut self.components).get_mut(&id)
                {
                    part.no_connects.remove(&pin.terminal);
                }
            }
            Attachment::WireEnd(end) => {
                if let Some(id) = end.ordinal() {
                    Arc::make_mut(&mut self.sheet_mut().no_connect_ends).remove(&id);
                }
            }
        }
    }

    /// Report each unmarked free end separately on one sheet directly without cloning the project.
    /// Marking an end suppresses only that warning; actual pin connectivity and other ERC/DRC rules
    /// remain authoritative. Findings `screen` covers are left out.
    pub(super) fn check_wire_no_connects_sheet(&self, sheet_index: usize, report: &mut Report, screen: &mut Screen) {
        let Some(sheet) = self.sheets.get(sheet_index) else { return };
        if sheet.junctions.is_empty() {
            return;
        }
        let sheet_target = SheetTarget { project: self.id(), sheet: sheet.sheet_id };
        let mut degree = BTreeMap::new();
        let mut owners = BTreeMap::new();
        for wire in sheet.wires.iter() {
            for end in wire.endpoints() {
                if let WireEndpoint::Junction(id) = end {
                    *degree.entry(id).or_insert(0usize) += 1;
                    owners.entry(id).or_insert_with(|| wire.id());
                }
            }
        }
        let named = self.wire_named_contacts(sheet);
        for (&id, &at) in sheet.junctions.iter() {
            check_wire_junction(self, sheet, sheet_target, &degree, &owners, &named, id, at, report, screen);
        }
    }

    /// Report each unmarked free end separately. Marking an end suppresses only that warning;
    /// actual pin connectivity and other ERC/DRC rules remain authoritative. A marked end that
    /// another wire, an exact named contact or a bus entry connects is a `no_connect_not_dangling`
    /// conflict.
    /// Findings `screen` covers are left out.
    pub(super) fn check_wire_no_connects(&self, report: &mut Report, screen: &mut Screen) {
        for sheet_index in 0..self.sheets.len() {
            self.check_wire_no_connects_sheet(sheet_index, report, screen);
        }
    }
}

/// Evaluate one wire junction's no-connect marker or dangling-wire status.
/// Shared by [`Project::check_wire_no_connects_sheet`] and [`WireEndsJob`] so sync and stepped
/// runs emit identical records in ascending junction-ID order.
#[allow(clippy::too_many_arguments)]
fn check_wire_junction(
    project: &Project,
    sheet: &crate::sheets::SchematicSheet,
    sheet_target: SheetTarget,
    degree: &BTreeMap<u64, usize>,
    owners: &BTreeMap<u64, String>,
    named: &BTreeSet<(i64, i64)>,
    id: u64,
    at: Point,
    report: &mut Report,
    screen: &mut Screen,
) {
    let marked = sheet.no_connect_ends.contains(&id);
    let connected = Project::marked_wire_end_conflicts(degree, named, id, at);
    if !marked && connected {
        return;
    }
    let Some(wire) = owners.get(&id) else { return };
    let target = WireTarget { junction: format!("junction-{id}") };
    let appearance = WireAppearance { sheet: sheet_target, wire: wire.clone(), at };
    let rule = if marked { connected.then_some("no_connect_not_dangling") } else { Some("dangling_wire") };
    if marked {
        report.total_markers += 1;
        if report.markers.len() + report.wire_markers.len() < MAX_FINDINGS {
            report.wire_markers.push(WireMarker { target: target.clone(), appearance: appearance.clone(), issues: rule.into_iter().collect() });
        }
    }
    if let Some(rule) = rule {
        let key = format!("{rule}/{}", target.junction);
        let circuit = || {
            let graph = project.borrowed_electrical_connectivity();
            let net = graph.net_index_for_endpoint(WireEndpoint::Junction(id));
            net.map(|net| waivers::counted(graph.net_names(net), waivers::pins_on_net(project, graph, net))).unwrap_or_default()
        };
        let finding = WireFinding { key: key.clone(), rule, severity: if marked { "error" } else { "warning" }, target, appearance };
        if screen.covers(&key, None, circuit, || waivers::Finding::WireEnd(finding.clone())) {
            return;
        }
        report.total_findings += 1;
        report.total_errors += usize::from(marked);
        if report.findings.len() + report.wire_findings.len() < MAX_FINDINGS {
            report.wire_findings.push(finding);
        }
    }
}

/// Element-budgeted wire-end and wire no-connect checker across all sheets.
/// Each [`Self::step`] processes at most `budget` wires, labels, symbols, subsheets, junctions,
/// or sheet advances, emitting bytes identical to [`Project::check_wire_no_connects`].
#[derive(Default)]
pub(super) struct WireEndsJob {
    sheet_index: usize,
    subphase: u8,
    wire_index: usize,
    net_label_index: usize,
    symbol_index: usize,
    label_index: usize,
    subsheet_index: usize,
    last_junction: Option<u64>,
    degree: BTreeMap<u64, usize>,
    owners: BTreeMap<u64, String>,
    named: BTreeSet<(i64, i64)>,
    entry_index: usize,
}

impl WireEndsJob {
    pub(super) fn step(&mut self, project: &Project, budget: usize, completed: &mut usize, report: &mut Report, screen: &mut Screen) -> bool {
        let mut remaining = budget.max(1);
        while remaining > 0 && self.sheet_index < project.sheets.len() {
            let sheet = &project.sheets[self.sheet_index];
            match self.subphase {
                0 => {
                    if self.wire_index < sheet.wires.len() {
                        let end = self.wire_index.saturating_add(remaining).min(sheet.wires.len());
                        for wire in &sheet.wires[self.wire_index..end] {
                            for endpoint in wire.endpoints() {
                                if let WireEndpoint::Junction(id) = endpoint {
                                    *self.degree.entry(id).or_insert(0usize) += 1;
                                    self.owners.entry(id).or_insert_with(|| wire.id());
                                }
                            }
                        }
                        let processed = end - self.wire_index;
                        self.wire_index = end;
                        *completed += processed;
                        remaining -= processed;
                    } else {
                        self.subphase = 1;
                    }
                }
                1 => {
                    if self.net_label_index < sheet.net_labels.len() {
                        let end = self.net_label_index.saturating_add(remaining).min(sheet.net_labels.len());
                        for label in &sheet.net_labels[self.net_label_index..end] {
                            if label.style.contact() {
                                self.named.insert((label.at.x_nm, label.at.y_nm));
                            }
                        }
                        let processed = end - self.net_label_index;
                        self.net_label_index = end;
                        *completed += processed;
                        remaining -= processed;
                    } else {
                        self.subphase = 2;
                    }
                }
                2 => {
                    if self.symbol_index < sheet.symbols.len() {
                        let end = self.symbol_index.saturating_add(remaining).min(sheet.symbols.len());
                        for symbol in &sheet.symbols[self.symbol_index..end] {
                            if let Some((_, _, at)) = project.power_terminal_marker(symbol) {
                                self.named.insert((at.x_nm, at.y_nm));
                            }
                        }
                        let processed = end - self.symbol_index;
                        self.symbol_index = end;
                        *completed += processed;
                        remaining -= processed;
                    } else {
                        self.subphase = 3;
                    }
                }
                3 => {
                    if self.label_index < sheet.labels.len() {
                        let end = self.label_index.saturating_add(remaining).min(sheet.labels.len());
                        for label in &sheet.labels[self.label_index..end] {
                            self.named.insert((label.at.x_nm, label.at.y_nm));
                        }
                        let processed = end - self.label_index;
                        self.label_index = end;
                        *completed += processed;
                        remaining -= processed;
                    } else {
                        self.subphase = 4;
                    }
                }
                4 => {
                    if self.subsheet_index < sheet.subsheets.len() {
                        let end = self.subsheet_index.saturating_add(remaining).min(sheet.subsheets.len());
                        for block in &sheet.subsheets[self.subsheet_index..end] {
                            for pin in project.sheet_pins(block) {
                                self.named.insert((pin.at.x_nm, pin.at.y_nm));
                            }
                        }
                        let processed = end - self.subsheet_index;
                        self.subsheet_index = end;
                        *completed += processed;
                        remaining -= processed;
                    } else {
                        self.subphase = 5;
                    }
                }
                5 => {
                    if let Some(entry) = sheet.bus_entries.get(self.entry_index) {
                        let at = entry.wire_end();
                        self.named.insert((at.x_nm, at.y_nm));
                        self.entry_index += 1;
                        *completed += 1;
                        remaining -= 1;
                    } else {
                        self.subphase = 6;
                    }
                }
                6 => {
                    let sheet_target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
                    let range = match self.last_junction {
                        None => sheet.junctions.range(..),
                        Some(last) => sheet.junctions.range((std::ops::Bound::Excluded(last), std::ops::Bound::Unbounded)),
                    };
                    let mut processed = 0usize;
                    for (&id, &at) in range.take(remaining) {
                        self.last_junction = Some(id);
                        processed += 1;
                        check_wire_junction(project, sheet, sheet_target, &self.degree, &self.owners, &self.named, id, at, report, screen);
                    }
                    *completed += processed;
                    remaining -= processed;
                    let more = processed > 0
                        && self.last_junction.is_some_and(|last| {
                            sheet.junctions.range((std::ops::Bound::Excluded(last), std::ops::Bound::Unbounded)).next().is_some()
                        });
                    if !more {
                        self.sheet_index += 1;
                        self.subphase = 0;
                        self.wire_index = 0;
                        self.net_label_index = 0;
                        self.symbol_index = 0;
                        self.label_index = 0;
                        self.subsheet_index = 0;
                        self.last_junction = None;
                        self.degree.clear();
                        self.owners.clear();
                        self.named.clear();
                        self.entry_index = 0;
                        if remaining > 0 {
                            remaining -= 1;
                            *completed += 1;
                        }
                    }
                }
                _ => break,
            }
        }
        self.sheet_index >= project.sheets.len()
    }
}

impl Project {
    /// Mark a live dangling endpoint or remove its existing intent in this candidate. Returns
    /// whether the candidate changed; an endpoint already in the requested state is unchanged.
    /// Marking needs a wire end of degree one that no bus entry touches and room under the
    /// project marker limit. New wire attachments are blocked while marked; retained saved
    /// conflicts remain inspectable.
    /// Errors leave the candidate unchanged.
    pub(super) fn mark_wire_end(&mut self, target: &WireTarget, marked: bool) -> Result<bool, CommandError> {
        let id = target.ordinal().ok_or_else(|| CommandError::InvalidParams("Invalid wire endpoint.".into()))?;
        let index = self
            .sheets
            .iter()
            .position(|sheet| sheet.junctions.contains_key(&id))
            .ok_or_else(|| CommandError::NotFound("Unknown wire endpoint.".into()))?;
        if self.sheets[index].no_connect_ends.contains(&id) == marked {
            return Ok(false);
        }
        let current = std::mem::replace(&mut self.sheet_index, index);
        // A bus entry connects the end it touches, so it is not dangling (#43).
        let touches_entry = self.junctions.get(&id).is_some_and(|&at| self.on_bus_entry(at));
        let checked = if marked && (self.wire_end_degree(id) != 1 || touches_entry) {
            Err(CommandError::InvalidParams("A wire no-connect mark requires a dangling wire end.".into()))
        } else if marked && self.no_connect_count() >= MAX_MARKERS {
            Err(CommandError::CapExceeded("No-connect marker limit reached.".into()))
        } else {
            let ends = Arc::make_mut(&mut self.sheet_mut().no_connect_ends);
            if marked {
                ends.insert(id);
            } else {
                ends.remove(&id);
            }
            Ok(true)
        };
        self.sheet_index = current;
        checked
    }
}

#[cfg(test)]
mod tests;
