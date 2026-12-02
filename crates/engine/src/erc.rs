//! The shared electrical rules check (ERC): a fixed rule registry and its on-demand report.
//!
//! A run evaluates every registered rule, in registry order, on one immutable project snapshot
//! and stamps the result with that project's identity and revision. Running never changes the
//! project, its history or its revision. The session keeps the latest run so the schematic
//! editor and MCP read the same results; once the project changes, that run is reported as
//! stale and only a new run produces current results. The first rule reuses the existing
//! no-connect evaluator ([`Project::check_no_connects`]) unchanged, so its finding keys and the
//! `schematic.check_no_connects` response stay as they were.

use crate::{
    CommandError, Project, Session, SheetTarget, no_connect,
    schematic::{ElectricalType, Point, WireEndpoint},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Run every registered rule on the current revision and keep the result as the session's report.
pub const RUN: &str = "schematic.run_erc";
/// Read the session's latest report and whether it still matches the current revision.
pub const REPORT: &str = "schematic.erc_report";

/// One registered rule: a stable machine identity, a display title and its evaluator.
pub struct Rule {
    /// Stable rule identity; never reused for a different check.
    pub id: &'static str,
    /// Plain label for reports and the editor.
    pub title: &'static str,
    evaluate: fn(&Project, u64, &no_connect::PinConnectivity) -> RuleResult,
}

impl Rule {
    /// Evaluate only this rule on `project`, stamped with `revision`. Read-only.
    pub fn evaluate(&self, project: &Project, revision: u64) -> RuleResult {
        (self.evaluate)(project, revision, &no_connect::PinConnectivity::collect(project))
    }
}

/// The no-connect rule. `schematic.check_no_connects` evaluates it alone through the registry.
pub const NO_CONNECT: Rule = Rule { id: "no_connect", title: "No-connect and unconnected pins", evaluate: no_connect_rule };

/// Pin of effective type `no_connect` connected to any net (wire, stub, label or direct contact).
pub const NO_CONNECT_PIN_CONNECTED: Rule =
    Rule { id: "no_connect_pin_connected", title: "Connected no-connect pins", evaluate: no_connect_pin_connected_rule };

/// Wire whose connected wire network touches no pin, power object, net label or sheet interface.
pub const FLOATING_WIRE: Rule = Rule { id: "floating_wire", title: "Floating wires", evaluate: floating_wire_rule };

/// Local or global net label touching no wire, symbol pin, hierarchical label or sheet pin.
pub const FLOATING_NET_LABEL: Rule = Rule { id: "floating_net_label", title: "Floating net labels", evaluate: floating_net_label_rule };

/// Power symbol whose power terminal touches no wire, non-power pin, net label or sheet interface.
pub const FLOATING_POWER_OBJECT: Rule = Rule { id: "floating_power_object", title: "Floating power objects", evaluate: floating_power_object_rule };

/// The registry, in evaluation and report order. Later rules append here.
static RULES: &[Rule] = &[NO_CONNECT, NO_CONNECT_PIN_CONNECTED, FLOATING_WIRE, FLOATING_NET_LABEL, FLOATING_POWER_OBJECT];

/// Every registered rule, in the order a run evaluates and reports them.
pub fn rules() -> &'static [Rule] {
    RULES
}

/// Reuse the existing focused evaluator; its report, keys and limits are unchanged.
fn no_connect_rule(project: &Project, revision: u64, connectivity: &no_connect::PinConnectivity) -> RuleResult {
    RuleResult::NoConnectCheck(project.check_no_connects_with(revision, connectivity))
}

/// Evaluate one part for `no_connect_pin_connected`, returning the pin checks performed.
fn no_connect_pin_connected_part(
    project: &Project,
    part: &crate::PartInstance,
    connectivity: &no_connect::PinConnectivity,
    findings: &mut Vec<no_connect::Finding>,
    total_findings: &mut usize,
) -> usize {
    let pin_choices = project.pin_functions.owner(part.ordinal);
    let pins = part.definition.pins();
    for pin in pins {
        if crate::pin_functions::effective(pin_choices, pin).1 == ElectricalType::NoConnect && connectivity.connected(part.ordinal, &pin.number, true)
        {
            *total_findings += 1;
            if findings.len() < no_connect::MAX_FINDINGS {
                let target = no_connect::Target { part: part.id(), terminal: pin.number.clone() };
                findings.push(no_connect::Finding {
                    key: format!("{}/{}/{}", NO_CONNECT_PIN_CONNECTED.id, target.part, target.terminal),
                    rule: NO_CONNECT_PIN_CONNECTED.id,
                    severity: "error",
                    appearances: connectivity.appearances(project, part.ordinal, &pin.number),
                    target,
                });
            }
        }
    }
    pins.len()
}

/// Report every placed pin whose effective electrical type is `no_connect` and that is connected
/// to any net. The selected alternate, if any, determines the type. An intentional no-connect
/// marker never suppresses this error.
fn no_connect_pin_connected_rule(project: &Project, revision: u64, connectivity: &no_connect::PinConnectivity) -> RuleResult {
    let mut findings = Vec::new();
    let mut total_findings = 0;
    for part in project.components.values() {
        no_connect_pin_connected_part(project, part, connectivity, &mut findings, &mut total_findings);
    }
    let truncated = total_findings > findings.len();
    RuleResult::PinFindings(PinFindingsReport { project: project.id(), revision, findings, total_findings, truncated })
}

/// Report every wire whose connected wire network touches no symbol pin, power object,
/// net label, hierarchical label or sheet pin. No-connect markers never suppress this warning.
fn floating_wire_rule(project: &Project, revision: u64, _: &no_connect::PinConnectivity) -> RuleResult {
    let graph = project.borrowed_electrical_connectivity();
    let connected_endpoints: BTreeSet<_> =
        (0..graph.nets.len()).filter(|&index| graph.has_electrical_connection(index)).flat_map(|index| graph.endpoints(index)).collect();
    let mut findings = Vec::new();
    let mut total_findings = 0;
    for sheet in project.sheets() {
        let Some(view) = project.for_sheet(sheet.target) else { continue };
        for wire in view.wires() {
            if !connected_endpoints.contains(&wire.endpoints()[0]) {
                total_findings += 1;
                if findings.len() < no_connect::MAX_FINDINGS {
                    let object = wire.id();
                    let at = view
                        .wire_path(wire)
                        .first()
                        .copied()
                        .or_else(|| view.endpoint_position(wire.endpoints()[0]))
                        .unwrap_or(Point { x_nm: 0, y_nm: 0 });
                    findings.push(ObjectFinding {
                        key: format!("{}/{object}", FLOATING_WIRE.id),
                        rule: FLOATING_WIRE.id,
                        severity: "warning",
                        object,
                        kind: ObjectKind::Wire,
                        sheet: sheet.target,
                        at,
                    });
                }
            }
        }
    }
    let truncated = total_findings > findings.len();
    RuleResult::ObjectFindings(ObjectFindingsReport { project: project.id(), revision, findings, total_findings, truncated })
}

/// Exact point contacts on one sheet's drawn wire paths. Keys are (row, interval start),
/// where the row is the fixed coordinate of a horizontal or vertical segment.
#[derive(Default)]
struct WireContacts {
    horizontal: BTreeMap<(i64, i64), i64>,
    vertical: BTreeMap<(i64, i64), i64>,
}

impl WireContacts {
    /// Index the closed segments once, including the first point of a one-point route.
    /// Store prefix maximum ends per row so overlapping or nested intervals need one lookup.
    fn from_paths(paths: impl IntoIterator<Item = Vec<Point>>) -> Self {
        let mut index = Self::default();
        let mut add = |a: Point, b: Point| {
            if a.y_nm == b.y_nm {
                add_interval(&mut index.horizontal, a.y_nm, a.x_nm, b.x_nm);
            }
            if a.x_nm == b.x_nm {
                add_interval(&mut index.vertical, a.x_nm, a.y_nm, b.y_nm);
            }
        };
        for path in paths {
            if let Some(&first) = path.first() {
                add(first, first);
            }
            for ends in path.windows(2) {
                add(ends[0], ends[1]);
            }
        }
        for intervals in [&mut index.horizontal, &mut index.vertical] {
            let mut row = None;
            let mut end = i64::MIN;
            for (&(fixed, _), value) in intervals {
                if row != Some(fixed) {
                    row = Some(fixed);
                    end = i64::MIN;
                }
                end = end.max(*value);
                *value = end;
            }
        }
        index
    }

    /// A corner, overlapping path or reversed leg is still one contact. Never scan other rows.
    fn contains(&self, at: Point) -> bool {
        let on_row = |intervals: &BTreeMap<(i64, i64), i64>, row, at| {
            intervals.range((row, i64::MIN)..=(row, at)).next_back().is_some_and(|(_, &end)| at <= end)
        };
        on_row(&self.horizontal, at.y_nm, at.x_nm) || on_row(&self.vertical, at.x_nm, at.y_nm)
    }
}

/// Insert the largest end for this row/start; shorter duplicates cannot add contacts.
fn add_interval(intervals: &mut BTreeMap<(i64, i64), i64>, row: i64, a: i64, b: i64) {
    let end = a.max(b);
    intervals.entry((row, a.min(b))).and_modify(|old| *old = (*old).max(end)).or_insert(end);
}

/// Report every local or global net label that touches no wire, symbol pin, hierarchical label
/// or sheet pin on its sheet. Matching another floating label by name never clears this warning.
fn floating_net_label_rule(project: &Project, revision: u64, _: &no_connect::PinConnectivity) -> RuleResult {
    let mut findings = Vec::new();
    let mut total_findings = 0;
    for sheet in project.sheets() {
        let Some(view) = project.for_sheet(sheet.target) else { continue };
        if view.net_labels().is_empty() {
            continue;
        }
        let wire_endpoints: BTreeSet<u64> = view
            .wires()
            .iter()
            .flat_map(|wire| wire.endpoints())
            .filter_map(|end| match end {
                WireEndpoint::NetLabel(id) => Some(id),
                _ => None,
            })
            .collect();
        let routes = WireContacts::from_paths(view.wires().iter().map(|wire| view.wire_path(wire)));
        let contacts: BTreeSet<(i64, i64)> = view
            .symbols()
            .iter()
            .flat_map(|symbol| symbol.pins())
            .chain(view.hierarchical_labels().iter().map(|label| label.at))
            .chain(view.sheet_symbols().iter().flat_map(|block| view.sheet_pins(block).map(|pin| pin.at)))
            .map(|at| (at.x_nm, at.y_nm))
            .collect();
        let mut labels: Vec<_> = view.net_labels().iter().collect();
        labels.sort_by_key(|label| label.id);
        for label in labels {
            let connected = wire_endpoints.contains(&label.id) || contacts.contains(&(label.at.x_nm, label.at.y_nm)) || routes.contains(label.at);
            if !connected {
                total_findings += 1;
                if findings.len() < no_connect::MAX_FINDINGS {
                    let object = label.object_id();
                    findings.push(ObjectFinding {
                        key: format!("{}/{object}", FLOATING_NET_LABEL.id),
                        rule: FLOATING_NET_LABEL.id,
                        severity: "warning",
                        object,
                        kind: ObjectKind::NetLabel,
                        sheet: sheet.target,
                        at: label.at,
                    });
                }
            }
        }
    }
    let truncated = total_findings > findings.len();
    RuleResult::ObjectFindings(ObjectFindingsReport { project: project.id(), revision, findings, total_findings, truncated })
}

/// Report every placed power symbol whose power terminal touches no wire, non-power symbol pin,
/// net label, hierarchical label or sheet pin on its sheet. Matching another floating power
/// symbol by global net name or marking it no-connect never clears this warning.
fn floating_power_object_rule(project: &Project, revision: u64, _: &no_connect::PinConnectivity) -> RuleResult {
    let mut findings = Vec::new();
    let mut total_findings = 0;
    for sheet in project.sheets() {
        let Some(view) = project.for_sheet(sheet.target) else { continue };
        let mut power_symbols: Vec<_> = view
            .symbols()
            .iter()
            .filter_map(|symbol| {
                let number = symbol.definition.power_terminal()?;
                let index = symbol.unit_definition().pin_index(number)?;
                let terminal = *symbol.terminals().get(index)?;
                let at = *symbol.pins().get(index)?;
                Some((symbol.ordinal, symbol.id(), terminal, at))
            })
            .collect();
        if power_symbols.is_empty() {
            continue;
        }
        power_symbols.sort_by_key(|(ordinal, _, _, _)| *ordinal);
        let wire_terminals: BTreeSet<_> = view
            .wires()
            .iter()
            .flat_map(|wire| wire.endpoints())
            .filter_map(|end| match end {
                WireEndpoint::Terminal(terminal) => Some(terminal),
                _ => None,
            })
            .collect();
        let routes = WireContacts::from_paths(view.wires().iter().map(|wire| view.wire_path(wire)));
        let contacts: BTreeSet<(i64, i64)> = view
            .symbols()
            .iter()
            .filter(|symbol| symbol.definition.power_terminal().is_none())
            .flat_map(|symbol| symbol.pins())
            .chain(view.net_labels().iter().map(|label| label.at))
            .chain(view.hierarchical_labels().iter().map(|label| label.at))
            .chain(view.sheet_symbols().iter().flat_map(|block| view.sheet_pins(block).map(|pin| pin.at)))
            .map(|at| (at.x_nm, at.y_nm))
            .collect();
        for (_, object, terminal, at) in power_symbols {
            let connected = wire_terminals.contains(&terminal) || contacts.contains(&(at.x_nm, at.y_nm)) || routes.contains(at);
            if !connected {
                total_findings += 1;
                if findings.len() < no_connect::MAX_FINDINGS {
                    findings.push(ObjectFinding {
                        key: format!("{}/{object}", FLOATING_POWER_OBJECT.id),
                        rule: FLOATING_POWER_OBJECT.id,
                        severity: "warning",
                        object,
                        kind: ObjectKind::PowerObject,
                        sheet: sheet.target,
                        at,
                    });
                }
            }
        }
    }
    let truncated = total_findings > findings.len();
    RuleResult::ObjectFindings(ObjectFindingsReport { project: project.id(), revision, findings, total_findings, truncated })
}

/// The kind of schematic object addressed by an object-level ERC finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Wire,
    NetLabel,
    PowerObject,
}

/// One object-addressed ERC finding, keyed by `<rule>/<object>` with its sheet and position.
#[derive(Clone, Debug, Serialize)]
pub struct ObjectFinding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub object: String,
    pub kind: ObjectKind,
    pub sheet: SheetTarget,
    pub at: Point,
}

/// Bounded object-addressed findings from a single ERC rule on one project snapshot.
#[derive(Clone, Debug, Serialize)]
pub struct ObjectFindingsReport {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<ObjectFinding>,
    pub total_findings: usize,
    pub truncated: bool,
}

/// Bounded pin-addressed findings from a single ERC rule on one project snapshot.
#[derive(Clone, Debug, Serialize)]
pub struct PinFindingsReport {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<no_connect::Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

/// The output of one rule, in that rule's existing result shape.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleResult {
    /// The no-connect evaluator's report, exactly as `schematic.check_no_connects` returns it.
    NoConnectCheck(no_connect::Report),
    /// Pin-addressed findings from a single ERC rule.
    PinFindings(PinFindingsReport),
    /// Object-addressed findings from a single ERC rule.
    ObjectFindings(ObjectFindingsReport),
}

impl RuleResult {
    /// Exact finding count for this rule, including findings beyond the detailed list.
    pub fn total_findings(&self) -> usize {
        match self {
            Self::NoConnectCheck(report) => report.total_findings,
            Self::PinFindings(report) => report.total_findings,
            Self::ObjectFindings(report) => report.total_findings,
        }
    }

    /// Whether the detailed lists omit findings or markers that the totals count.
    pub fn truncated(&self) -> bool {
        match self {
            Self::NoConnectCheck(report) => report.truncated,
            Self::PinFindings(report) => report.truncated,
            Self::ObjectFindings(report) => report.truncated,
        }
    }

    /// This result as the no-connect report, when it is the no-connect rule's result.
    pub fn no_connect(&self) -> Option<&no_connect::Report> {
        match self {
            Self::NoConnectCheck(report) => Some(report),
            Self::PinFindings(_) | Self::ObjectFindings(_) => None,
        }
    }

    /// This result as a pin-findings report, when it comes from a pin-level rule.
    pub fn pin_findings(&self) -> Option<&PinFindingsReport> {
        match self {
            Self::PinFindings(report) => Some(report),
            Self::NoConnectCheck(_) | Self::ObjectFindings(_) => None,
        }
    }

    /// This result as an object-findings report, when it comes from an object-level rule.
    pub fn object_findings(&self) -> Option<&ObjectFindingsReport> {
        match self {
            Self::ObjectFindings(report) => Some(report),
            Self::NoConnectCheck(_) | Self::PinFindings(_) => None,
        }
    }
}

/// One rule's entry in a report.
#[derive(Clone, Debug, Serialize)]
pub struct RuleRun {
    pub rule: &'static str,
    pub title: &'static str,
    pub total_findings: usize,
    pub truncated: bool,
    pub result: RuleResult,
}

/// One on-demand run over a single project snapshot. Two runs on the same revision serialize
/// to identical bytes: rules follow registry order and each rule orders its own findings.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub rules: Vec<RuleRun>,
    pub total_findings: usize,
}

/// Whether a report describes the project as it is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The report ran on the current project and revision.
    Current,
    /// The project changed after the run; its findings must not be used until a rerun.
    Stale,
}

impl Report {
    /// Current only for the same project at the same revision. Session revisions never repeat,
    /// so a project edit, or an Undo or Redo of one, after the run always makes it stale.
    pub fn status(&self, project: uuid::Uuid, revision: u64) -> Status {
        if self.project == project && self.revision == revision { Status::Current } else { Status::Stale }
    }

    /// The no-connect rule's report, which the schematic findings list navigates.
    pub fn no_connect(&self) -> Option<&no_connect::Report> {
        self.rules.iter().find_map(|run| run.result.no_connect())
    }

    /// Every pin-addressed finding across all pin-findings rules, in registry order.
    pub fn pin_findings(&self) -> impl Iterator<Item = &no_connect::Finding> {
        self.rules.iter().filter_map(|run| run.result.pin_findings()).flat_map(|report| report.findings.iter())
    }

    /// The findings report for one registered pin-findings rule by its stable id.
    pub fn rule_pin_findings(&self, rule_id: &str) -> Option<&PinFindingsReport> {
        self.rules.iter().find(|run| run.rule == rule_id).and_then(|run| run.result.pin_findings())
    }

    /// Every object-addressed finding across all object-findings rules, in registry order.
    pub fn object_findings(&self) -> impl Iterator<Item = &ObjectFinding> {
        self.rules.iter().filter_map(|run| run.result.object_findings()).flat_map(|report| report.findings.iter())
    }

    /// The findings report for one registered object-findings rule by its stable id.
    pub fn rule_object_findings(&self, rule_id: &str) -> Option<&ObjectFindingsReport> {
        self.rules.iter().find(|run| run.rule == rule_id).and_then(|run| run.result.object_findings())
    }

    /// Whether any rule in this report omitted detailed items that its totals count.
    pub fn truncated(&self) -> bool {
        self.rules.iter().any(|run| run.truncated)
    }
}

/// Runtime authority for a deferred or background ERC run, independent of open views or boards.
#[derive(Clone, Debug)]
pub struct ErcSource {
    snapshot: Arc<Project>,
    session: Arc<()>,
    opening: u64,
    revision: u64,
}

impl ErcSource {
    /// Revision captured when the check started.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Reject a different session, project close/reopen, or any edit/Undo/Redo since capture.
    pub fn is_current(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && session.snapshot().is_some_and(|p| Arc::ptr_eq(&p, &self.snapshot))
    }
}

/// Bounded progress snapshot for an in-flight ERC job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErcProgress {
    pub revision: u64,
    pub stage: &'static str,
    pub completed: usize,
    pub total: usize,
}

impl ErcProgress {
    /// Normalized completion fraction in `0.0..=1.0`.
    pub fn fraction(self) -> f32 {
        if self.total == 0 { 1.0 } else { (self.completed as f32 / self.total as f32).clamp(0.0, 1.0) }
    }
}

enum RuleEvalState {
    NoConnect { next: Option<u64>, done: usize, report: no_connect::Report },
    NoConnectPinConnected { next: Option<u64>, done: usize, findings: Vec<no_connect::Finding>, total_findings: usize },
    Direct,
}

enum Phase {
    PrepareGraph,
    IndexUnits { next: Option<(u64, String)>, done: usize },
    EvalRule { index: usize, state: RuleEvalState },
    Done,
}

/// Resumable, cancellable ERC evaluation over one immutable project snapshot.
/// Uses the same per-part rule evaluators as [`run`], so batched and synchronous runs produce
/// byte-identical reports without touching session state until explicitly published.
pub struct ErcJob {
    source: ErcSource,
    phase: Phase,
    connectivity: Option<no_connect::PinConnectivity>,
    results: Vec<RuleRun>,
    report: Option<Report>,
    rule_pin_visits: usize,
    total_units: usize,
    total_components: usize,
}

impl ErcJob {
    fn new(source: ErcSource) -> Self {
        let total_units = source.snapshot.units.len();
        let total_components = source.snapshot.components.len();
        Self {
            source,
            phase: Phase::PrepareGraph,
            connectivity: None,
            results: Vec::with_capacity(RULES.len()),
            report: None,
            rule_pin_visits: 0,
            total_units,
            total_components,
        }
    }

    /// Initialize resumable evaluation state for the registered rule at `index`.
    fn rule_state(project: &Project, revision: u64, index: usize) -> RuleEvalState {
        let rule = &RULES[index];
        if rule.id == NO_CONNECT.id {
            RuleEvalState::NoConnect { next: None, done: 0, report: project.empty_no_connect_report(revision) }
        } else if rule.id == NO_CONNECT_PIN_CONNECTED.id {
            RuleEvalState::NoConnectPinConnected { next: None, done: 0, findings: Vec::new(), total_findings: 0 }
        } else {
            RuleEvalState::Direct
        }
    }

    /// Transition to the next registered rule or finalize the combined ERC report.
    fn advance_rule(&mut self, next_index: usize) {
        if next_index < RULES.len() {
            let state = Self::rule_state(&self.source.snapshot, self.source.revision, next_index);
            self.phase = Phase::EvalRule { index: next_index, state };
        } else {
            let rules = std::mem::take(&mut self.results);
            let total_findings = rules.iter().map(|run| run.total_findings).sum();
            self.report = Some(Report { project: self.source.snapshot.id(), revision: self.source.revision, rules, total_findings });
            self.phase = Phase::Done;
        }
    }

    /// Captured snapshot authority for staleness checks while work is in flight.
    pub fn source(&self) -> &ErcSource {
        &self.source
    }

    /// Total pin visits performed so far across index construction and rule checks.
    pub fn pin_visits(&self) -> usize {
        self.connectivity.as_ref().map_or(0, no_connect::PinConnectivity::pin_visits) + self.rule_pin_visits
    }

    /// Current bounded stage progress.
    pub fn progress(&self) -> ErcProgress {
        let total = 1 + self.total_units + self.total_components * RULES.len();
        let (stage, completed) = match &self.phase {
            Phase::PrepareGraph => ("Building electrical graph", 0),
            Phase::IndexUnits { done, .. } => ("Indexing placed pins", 1 + *done),
            Phase::EvalRule { index, state } => {
                let done = match state {
                    RuleEvalState::NoConnect { done, .. } | RuleEvalState::NoConnectPinConnected { done, .. } => *done,
                    RuleEvalState::Direct => 0,
                };
                (RULES[*index].title, 1 + self.total_units + index * self.total_components + done)
            }
            Phase::Done => ("Done", total),
        };
        ErcProgress { revision: self.source.revision, stage, completed: completed.min(total), total }
    }

    /// Advance by at most `budget` unit/pin work items; returns `true` when the report is ready.
    pub fn step(&mut self, budget: usize) -> bool {
        let budget = budget.max(1);
        let mut spent = 0usize;
        loop {
            match &mut self.phase {
                Phase::PrepareGraph => {
                    self.connectivity = Some(no_connect::PinConnectivity::prepare(&self.source.snapshot));
                    self.phase = Phase::IndexUnits { next: None, done: 0 };
                    spent += 1;
                    if spent >= budget {
                        return false;
                    }
                }
                Phase::IndexUnits { next, done } => {
                    let Some(connectivity) = self.connectivity.as_mut() else {
                        self.phase = Phase::PrepareGraph;
                        continue;
                    };
                    let project = &self.source.snapshot;
                    let start = match next.as_ref() {
                        None => Bound::Unbounded,
                        Some(prev) => Bound::Excluded(prev.clone()),
                    };
                    for ((component, unit_id), &symbol_ordinal) in project.units.range((start, Bound::Unbounded)) {
                        let work = connectivity.index_unit(project, *component, unit_id, symbol_ordinal).max(1);
                        *next = Some((*component, unit_id.clone()));
                        *done += 1;
                        spent += work;
                        if spent >= budget {
                            return false;
                        }
                    }
                    self.advance_rule(0);
                    if spent >= budget {
                        return false;
                    }
                }
                Phase::EvalRule { index, state } => {
                    let rule_index = *index;
                    let project = &self.source.snapshot;
                    let revision = self.source.revision;
                    let Some(connectivity) = self.connectivity.as_ref() else {
                        self.phase = Phase::PrepareGraph;
                        continue;
                    };
                    match state {
                        RuleEvalState::NoConnect { next, done, report } => {
                            let start = match *next {
                                None => Bound::Unbounded,
                                Some(prev) => Bound::Excluded(prev),
                            };
                            for (&ordinal, part) in project.components.range((start, Bound::Unbounded)) {
                                let work = project.check_no_connects_part(part, connectivity, report);
                                self.rule_pin_visits += work;
                                *next = Some(ordinal);
                                *done += 1;
                                spent += work.max(1);
                                if spent >= budget {
                                    return false;
                                }
                            }
                            project.finalize_no_connect_report(report);
                            let finished = std::mem::replace(report, project.empty_no_connect_report(revision));
                            let result = RuleResult::NoConnectCheck(finished);
                            let rule = &RULES[rule_index];
                            self.results.push(RuleRun {
                                rule: rule.id,
                                title: rule.title,
                                total_findings: result.total_findings(),
                                truncated: result.truncated(),
                                result,
                            });
                        }
                        RuleEvalState::NoConnectPinConnected { next, done, findings, total_findings } => {
                            let start = match *next {
                                None => Bound::Unbounded,
                                Some(prev) => Bound::Excluded(prev),
                            };
                            for (&ordinal, part) in project.components.range((start, Bound::Unbounded)) {
                                let work = no_connect_pin_connected_part(project, part, connectivity, findings, total_findings);
                                self.rule_pin_visits += work;
                                *next = Some(ordinal);
                                *done += 1;
                                spent += work.max(1);
                                if spent >= budget {
                                    return false;
                                }
                            }
                            let finished_findings = std::mem::take(findings);
                            let total = *total_findings;
                            let truncated = total > finished_findings.len();
                            let result = RuleResult::PinFindings(PinFindingsReport {
                                project: project.id(),
                                revision,
                                findings: finished_findings,
                                total_findings: total,
                                truncated,
                            });
                            let rule = &RULES[rule_index];
                            self.results.push(RuleRun {
                                rule: rule.id,
                                title: rule.title,
                                total_findings: result.total_findings(),
                                truncated: result.truncated(),
                                result,
                            });
                        }
                        RuleEvalState::Direct => {
                            let rule = &RULES[rule_index];
                            let result = (rule.evaluate)(project, revision, connectivity);
                            self.results.push(RuleRun {
                                rule: rule.id,
                                title: rule.title,
                                total_findings: result.total_findings(),
                                truncated: result.truncated(),
                                result,
                            });
                            spent += 1;
                        }
                    }
                    self.advance_rule(rule_index + 1);
                    if matches!(self.phase, Phase::Done) {
                        return true;
                    }
                    if spent >= budget {
                        return false;
                    }
                }
                Phase::Done => return true,
            }
        }
    }

    /// Run to completion off the editor thread, stopping cooperatively if `cancelled` is set.
    pub fn run_cancellable(mut self, cancelled: &AtomicBool) -> Option<Report> {
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }
            if self.step(256) {
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                return self.take_report();
            }
        }
    }

    /// Take the finished report once [`Self::step`] returns `true`.
    pub fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }
}

/// Evaluate every registered rule on `project`, stamped with `revision`. Read-only.
pub fn run(project: &Project, revision: u64) -> Report {
    let connectivity = no_connect::PinConnectivity::collect(project);
    let rules = RULES
        .iter()
        .map(|rule| {
            let result = (rule.evaluate)(project, revision, &connectivity);
            RuleRun { rule: rule.id, title: rule.title, total_findings: result.total_findings(), truncated: result.truncated(), result }
        })
        .collect::<Vec<_>>();
    let total_findings = rules.iter().map(|run| run.total_findings).sum();
    Report { project: project.id(), revision, rules, total_findings }
}

impl Session {
    /// Validate scope and parameters synchronously and capture an immutable snapshot job that
    /// can evaluate ERC off the editor thread without touching session state.
    pub fn prepare_erc(&self, params: &Value) -> Result<ErcJob, CommandError> {
        self.authorize_command(RUN)?;
        self.refuse_stale(RUN, params)?;
        self.validate_project_command(RUN, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        Ok(ErcJob::new(ErcSource {
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
        }))
    }

    /// Publish a completed ERC report atomically only if the captured opening and revision are
    /// still current. Stale or unauthorized sessions refuse without touching kept state.
    pub fn publish_erc(&mut self, source: &ErcSource, report: Arc<Report>) -> Result<Value, CommandError> {
        self.authorize_command(RUN)?;
        if !source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        self.erc = Some(report);
        self.erc_reply()
    }

    /// The latest report of this project and its status against the current revision, if any.
    /// Opening, creating, importing, closing or stepping to another project discards the
    /// previous report; edits to the same project keep it, as stale.
    pub fn erc_report(&self) -> Option<(Arc<Report>, Status)> {
        let report = self.erc.clone()?;
        let project = self.project()?;
        if report.project != project.id() {
            return None;
        }
        let status = report.status(project.id(), self.revision());
        Some((report, status))
    }

    /// Run the registry on the current revision and keep the result. Changes no project state,
    /// history or revision; the caller has already checked scope and parameters.
    pub(crate) fn run_erc(&mut self) -> Result<(), CommandError> {
        let report = run(self.open_project()?, self.revision());
        self.erc = Some(Arc::new(report));
        Ok(())
    }

    /// Answer both ERC commands from the kept report. Only a current report carries findings;
    /// a stale one names the revision it ran on and the rerun command, and nothing else.
    pub(crate) fn erc_reply(&self) -> Result<Value, CommandError> {
        self.open_project()?;
        Ok(match self.erc_report() {
            None => json!({"revision": self.revision(), "status": "not_run", "rerun": RUN}),
            Some((report, Status::Stale)) => {
                json!({"revision": self.revision(), "status": Status::Stale, "report_revision": report.revision, "rerun": RUN})
            }
            Some((report, Status::Current)) => json!({"revision": self.revision(), "status": Status::Current, "erc_report": report}),
        })
    }
}

#[cfg(test)]
mod tests;
