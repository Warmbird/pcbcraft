//! The shared electrical rules check (ERC): a fixed rule registry and its on-demand report.
//!
//! A run evaluates every registered rule, in registry order, on one immutable project snapshot
//! and stamps the result with that project's identity and revision. Running never changes the
//! project, its history or its revision. The session keeps the latest run so the schematic
//! editor and MCP read the same results; once the project changes, that run is reported as
//! stale and only a new run produces current results. The first rule reuses the existing
//! no-connect evaluator ([`Project::check_no_connects`]) unchanged, so its finding keys and the
//! `schematic.check_no_connects` response stay as they were. The second rule checks bus
//! names and bus entry assignments ([`Project::check_buses`]). The third rule reports
//! hierarchical labels on sheets without a parent sheet-symbol placement ([`hierarchy_pairing::check`]).
//! The fourth reports nets with input pins but no driver ([`undriven_input::check`]), and the fifth
//! nets whose drivers conflict ([`multiply_driven::check`]). The sixth checks per-net pin-type and
//! hierarchical-interface conflicts ([`Project::check_pin_conflicts`]). The seventh compares part
//! voltage ratings with declared net voltages ([`voltage_rating::check`]). The eighth compares
//! the signed DC potentials of polarized capacitor terminals ([`capacitor_polarity`]).
//! The ninth reports nets that carry more than one authored name ([`multiple_net_names::check`]).
//! The tenth checks open-collector or open-emitter nets without a pull resistor ([`missing_pull::check`]).
//! The eleventh reports duplicate and unannotated reference designators ([`references::check`]),
//! the twelfth checks multi-unit consistency ([`multi_unit::check`]), the thirteenth checks unit
//! placement ([`unit_placement::check`]), and the fourteenth checks parameter field value types
//! and unresolved title block references ([`parameter_checks::check`]).
//! A run leaves out findings that a waiver of the project accepts and lists them apart ([`waivers`]);
//! `schematic.check_no_connects` ignores waivers and still reports them.

use crate::{CommandError, Project, Session, buses, instances::Instances, no_connect, schematic::Connectivity};
use occurrences::Scope;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    future::{Future, poll_fn},
    sync::Arc,
    task::{Context, Poll, Waker},
};
use waivers::{Screen, StaleWaiver, Waived};

pub mod multi_unit;
mod occurrences;
pub mod parameter_checks;
pub mod references;
pub mod unit_placement;

mod budget;
pub mod capacitor_polarity;
pub mod conflict_table;
pub mod hierarchy_pairing;
pub mod missing_pull;
pub mod multiple_net_names;
pub mod multiply_driven;
mod net_pins;
pub mod pin_conflict;
pub mod power_tree;
pub mod undriven_input;
pub mod voltage_rating;
pub mod waivers;
pub use conflict_table::{ConflictPair, ConflictSeverity, ConflictTable, ConnectionKind, DefaultCell};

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
    kind: Kind,
}

impl Rule {
    /// Evaluate only this rule on `project`, stamped with `revision`, with every finding counted,
    /// waived or not. Read-only.
    pub fn evaluate(&self, project: &Project, revision: u64) -> RuleResult {
        self.screened(project, revision, &mut Screen::default())
    }

    /// Evaluate this rule, leaving out the findings `screen` covers. Read-only.
    pub(crate) fn screened(&self, project: &Project, revision: u64, screen: &mut Screen) -> RuleResult {
        self.screened_in_scope(project, revision, &Scope::default(), screen)
    }

    /// Evaluate this rule under `scope`, leaving out the findings `screen` covers. Read-only.
    fn screened_in_scope(&self, project: &Project, revision: u64, scope: &Scope<'_>, screen: &mut Screen) -> RuleResult {
        finish(self.evaluate_batched(project, revision, None, scope, screen, &mut Batch::default()))
    }

    /// Evaluate only this rule on `project` in resumable batches, stamped with `revision`,
    /// leaving out the findings `screen` covers.
    async fn evaluate_batched(
        &self,
        project: &Project,
        revision: u64,
        graph: Option<&Connectivity>,
        scope: &Scope<'_>,
        screen: &mut Screen<'_>,
        batch: &mut Batch,
    ) -> RuleResult {
        match self.kind {
            Kind::NoConnect => RuleResult::NoConnectCheck(project.screen_no_connects_batched(revision, graph, screen, batch).await),
            Kind::Bus => RuleResult::BusCheck(match graph {
                Some(graph) => project.check_buses_batched(Some(graph), screen, batch).await,
                None => project.check_buses(screen),
            }),
            Kind::HierarchyPairing => RuleResult::HierarchyPairing(hierarchy_pairing::screen(project, revision, screen)),
            Kind::UndrivenInput => RuleResult::UndrivenInputCheck(undriven_input::screen(project, revision, screen)),
            Kind::MultiplyDriven => RuleResult::MultiplyDrivenCheck(multiply_driven::screen(project, revision, screen)),
            Kind::PinConflict => RuleResult::PinConflictCheck(project.screen_pin_conflicts(revision, &ConflictTable::defaults(), screen)),
            Kind::VoltageRating => RuleResult::VoltageRating(voltage_rating::screen(project, revision, screen)),
            Kind::CapacitorPolarity => capacitor_polarity::evaluate(project, revision, screen),
            Kind::MultipleNetNames => RuleResult::MultipleNetNamesCheck(multiple_net_names::screen(project, revision, screen)),
            Kind::MissingPull => RuleResult::MissingPullCheck(missing_pull::screen(project, revision, screen)),
            Kind::ReferenceDesignators => RuleResult::ReferenceDesignators(references::check(project, revision, scope, screen, batch).await),
            Kind::MultiUnitConsistency => RuleResult::MultiUnitConsistency(multi_unit::check(project, revision, scope, screen, batch).await),
            Kind::UnitPlacement => RuleResult::UnitPlacement(unit_placement::check(project, revision, scope, screen, batch).await),
            Kind::Parameters => RuleResult::Parameters(parameter_checks::check(project, revision, scope, screen, batch).await),
        }
    }
}

enum Kind {
    NoConnect,
    Bus,
    HierarchyPairing,
    UndrivenInput,
    MultiplyDriven,
    PinConflict,
    VoltageRating,
    CapacitorPolarity,
    MultipleNetNames,
    MissingPull,
    ReferenceDesignators,
    MultiUnitConsistency,
    UnitPlacement,
    Parameters,
}

/// Bound incremental traversal between cancellation or frame boundaries.
#[derive(Default)]
pub(crate) struct Batch {
    items: usize,
}

impl Batch {
    /// Count one unit of work and yield after 64 items so cancellation and browser frames run.
    pub(crate) async fn item(&mut self) {
        self.items += 1;
        if self.items == 64 {
            self.items = 0;
            self.pause().await;
        }
    }

    /// Yield once to let the host check cancellation or resume on the next browser frame.
    pub(crate) async fn pause(&mut self) {
        let mut first = true;
        poll_fn(|cx| {
            if std::mem::take(&mut first) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
    }
}

/// These futures only pause between batches; no I/O or executor is required.
pub(crate) fn finish<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
    }
}

/// The no-connect rule. `schematic.check_no_connects` evaluates it alone through the registry.
pub const NO_CONNECT: Rule = Rule { id: "no_connect", title: "No-connect and unconnected pins", kind: Kind::NoConnect };

/// The reference designator rule: duplicate and unannotated references.
pub const REFERENCE_DESIGNATORS: Rule =
    Rule { id: "reference_designators", title: "Duplicate and unannotated references", kind: Kind::ReferenceDesignators };

/// The bus rule: unnamed buses, buses whose labels disagree, and entries that reach no single
/// member of their bus.
pub const BUS: Rule = Rule { id: "bus", title: "Bus names and entries", kind: Kind::Bus };

/// The hierarchy pairing rule: unmatched hierarchical labels on sheets without a parent placement.
pub const HIERARCHY_PAIRING: Rule = Rule { id: "hierarchy_pairing", title: "Unmatched hierarchical labels", kind: Kind::HierarchyPairing };

/// The multi-unit consistency rule: part, value, footprint and shared-pin agreement across units.
pub const MULTI_UNIT_CONSISTENCY: Rule = Rule { id: "multi_unit_consistency", title: "Multi-unit consistency", kind: Kind::MultiUnitConsistency };

/// The unit placement rule: a unit placed more than once, or a declared unit left unplaced.
pub const UNIT_PLACEMENT: Rule = Rule { id: "unit_placement", title: "Unit placement", kind: Kind::UnitPlacement };

/// The parameter rule: field values typed differently across one part's instances, and title
/// block references the frame renderer could not expand.
pub const PARAMETERS: Rule = Rule { id: "parameters", title: "Parameter types and references", kind: Kind::Parameters };

/// The per-net pin-type and hierarchical-interface conflict rule.
pub const PIN_CONFLICT: Rule = Rule { id: pin_conflict::RULE_ID, title: "Pin-type and interface conflicts", kind: Kind::PinConflict };

/// Warn once per resolved net containing inputs but no driver.
pub const UNDRIVEN_INPUT: Rule = Rule { id: undriven_input::RULE_ID, title: "Undriven input nets", kind: Kind::UndrivenInput };

/// Report conflicting physical drivers once per resolved net.
pub const MULTIPLY_DRIVEN: Rule = Rule { id: multiply_driven::RULE_ID, title: "Conflicting drivers", kind: Kind::MultiplyDriven };

/// The voltage rating rule: parts whose declared voltage is over the usable share of their rating.
pub const VOLTAGE_RATING: Rule = Rule { id: "voltage_rating", title: "Voltage ratings", kind: Kind::VoltageRating };

/// Polarized capacitors with their positive terminal at the lower DC potential.
pub const CAPACITOR_POLARITY: Rule = Rule { id: capacitor_polarity::RULE_ID, title: "Capacitor polarity", kind: Kind::CapacitorPolarity };

/// Report nets that carry more than one authored name, once per resolved net.
pub const MULTIPLE_NET_NAMES: Rule = Rule { id: multiple_net_names::RULE_ID, title: "Nets with several names", kind: Kind::MultipleNetNames };

/// Warn once per resolved net with open-collector or open-emitter pins and no pull resistor.
pub const MISSING_PULL: Rule = Rule { id: missing_pull::RULE_ID, title: "Missing pull resistors", kind: Kind::MissingPull };

/// The registry, in evaluation and report order. Later rules append here.
static RULES: &[Rule] = &[
    NO_CONNECT,
    BUS,
    HIERARCHY_PAIRING,
    UNDRIVEN_INPUT,
    MULTIPLY_DRIVEN,
    PIN_CONFLICT,
    VOLTAGE_RATING,
    CAPACITOR_POLARITY,
    MULTIPLE_NET_NAMES,
    MISSING_PULL,
    REFERENCE_DESIGNATORS,
    MULTI_UNIT_CONSISTENCY,
    UNIT_PLACEMENT,
    PARAMETERS,
];

/// Every registered rule, in the order a run evaluates and reports them.
pub fn rules() -> &'static [Rule] {
    RULES
}

/// The output of one rule, in that rule's existing result shape.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleResult {
    /// The no-connect evaluator's report, exactly as `schematic.check_no_connects` returns it.
    NoConnectCheck(no_connect::Report),
    /// The bus rule's findings.
    BusCheck(buses::Report),
    /// Unmatched hierarchical label findings for sheets without a parent placement.
    HierarchyPairing(hierarchy_pairing::Report),
    /// Input nets without a driving terminal.
    UndrivenInputCheck(undriven_input::Report),
    /// Conflicting physical drivers.
    MultiplyDrivenCheck(multiply_driven::Report),
    /// The per-net pin-type and hierarchical-interface conflict report.
    PinConflictCheck(pin_conflict::Report),
    /// Parts over their voltage limit, and parts that could not be compared.
    VoltageRating(voltage_rating::Report),
    /// Reversed polarized capacitors, and polarized parts that could not be checked.
    CapacitorPolarity(capacitor_polarity::Report),
    /// Nets that carry more than one authored name.
    MultipleNetNamesCheck(multiple_net_names::Report),
    /// Open-collector and open-emitter nets without a pull resistor.
    MissingPullCheck(missing_pull::Report),
    /// Duplicate and unannotated references.
    ReferenceDesignators(references::Report),
    /// Multi-unit part, value, footprint and shared-pin consistency findings.
    MultiUnitConsistency(multi_unit::Report),
    /// Duplicate and unplaced unit findings.
    UnitPlacement(unit_placement::Report),
    /// Parameter type mismatch and unresolved reference findings.
    Parameters(parameter_checks::Report),
}

impl RuleResult {
    /// Exact finding count for this rule, including findings beyond the detailed list.
    pub fn total_findings(&self) -> usize {
        match self {
            Self::NoConnectCheck(report) => report.total_findings,
            Self::BusCheck(report) => report.total_findings,
            Self::HierarchyPairing(report) => report.total_findings,
            Self::UndrivenInputCheck(report) => report.total_findings,
            Self::MultiplyDrivenCheck(report) => report.total_findings,
            Self::PinConflictCheck(report) => report.total_findings,
            Self::VoltageRating(report) => report.total_findings,
            Self::CapacitorPolarity(report) => report.total_findings,
            Self::MultipleNetNamesCheck(report) => report.total_findings,
            Self::MissingPullCheck(report) => report.total_findings,
            Self::ReferenceDesignators(report) => report.total_findings,
            Self::MultiUnitConsistency(report) => report.total_findings,
            Self::UnitPlacement(report) => report.total_findings,
            Self::Parameters(report) => report.total_findings,
        }
    }

    /// How many of [`Self::total_findings`] are errors rather than warnings, including findings
    /// beyond the detailed list. Every unmatched hierarchical label is an error.
    pub fn total_errors(&self) -> usize {
        match self {
            Self::NoConnectCheck(report) => report.total_errors,
            Self::BusCheck(report) => report.total_errors,
            Self::HierarchyPairing(report) => report.total_findings,
            Self::UndrivenInputCheck(_) => 0,
            Self::MultiplyDrivenCheck(report) => report.total_errors,
            Self::PinConflictCheck(report) => report.error_count,
            Self::VoltageRating(report) => report.total_errors,
            Self::CapacitorPolarity(report) => report.total_findings,
            Self::MultipleNetNamesCheck(report) => report.total_errors,
            Self::MissingPullCheck(_) => 0,
            Self::ReferenceDesignators(report) => report.total_findings,
            Self::MultiUnitConsistency(report) => report.total_findings,
            Self::UnitPlacement(report) => report.total_errors,
            Self::Parameters(_) => 0,
        }
    }

    /// Whether the detailed lists omit findings or markers that the totals count.
    pub fn truncated(&self) -> bool {
        match self {
            Self::NoConnectCheck(report) => report.truncated,
            Self::BusCheck(report) => report.truncated,
            Self::HierarchyPairing(report) => report.truncated,
            Self::UndrivenInputCheck(report) => report.truncated,
            Self::MultiplyDrivenCheck(report) => report.truncated,
            Self::PinConflictCheck(report) => report.truncated,
            Self::VoltageRating(report) => report.truncated,
            Self::CapacitorPolarity(report) => report.truncated,
            Self::MultipleNetNamesCheck(report) => report.truncated,
            Self::MissingPullCheck(report) => report.truncated,
            Self::ReferenceDesignators(report) => report.truncated,
            Self::MultiUnitConsistency(report) => report.truncated,
            Self::UnitPlacement(report) => report.truncated,
            Self::Parameters(report) => report.truncated,
        }
    }

    /// This result as the no-connect report, when it is the no-connect rule's result.
    pub fn no_connect(&self) -> Option<&no_connect::Report> {
        match self {
            Self::NoConnectCheck(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the bus report, when it is the bus rule's result.
    pub fn bus(&self) -> Option<&buses::Report> {
        match self {
            Self::BusCheck(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the hierarchy pairing report, when it is that rule's result.
    pub fn hierarchy_pairing(&self) -> Option<&hierarchy_pairing::Report> {
        match self {
            Self::HierarchyPairing(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the unit placement report, when it is that rule's result.
    pub fn unit_placement(&self) -> Option<&unit_placement::Report> {
        match self {
            Self::UnitPlacement(report) => Some(report),
            _ => None,
        }
    }

    /// Return the driver contention report for this rule only.
    pub fn multiply_driven(&self) -> Option<&multiply_driven::Report> {
        match self {
            Self::MultiplyDrivenCheck(report) => Some(report),
            _ => None,
        }
    }

    /// Return the undriven-input report for this rule only.
    pub fn undriven_input(&self) -> Option<&undriven_input::Report> {
        match self {
            Self::UndrivenInputCheck(report) => Some(report),
            _ => None,
        }
    }

    /// Return the missing-pull report for this rule only.
    pub fn missing_pull(&self) -> Option<&missing_pull::Report> {
        match self {
            Self::MissingPullCheck(report) => Some(report),
            _ => None,
        }
    }

    /// Return the pin-conflict report for this rule only.
    pub fn pin_conflict(&self) -> Option<&pin_conflict::Report> {
        match self {
            Self::PinConflictCheck(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the voltage rating report, when it is that rule's result.
    pub fn voltage_rating(&self) -> Option<&voltage_rating::Report> {
        match self {
            Self::VoltageRating(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the multiple-net-names report, when it is that rule's result.
    pub fn multiple_net_names(&self) -> Option<&multiple_net_names::Report> {
        match self {
            Self::MultipleNetNamesCheck(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the reference designator report.
    pub fn reference_designators(&self) -> Option<&references::Report> {
        match self {
            Self::ReferenceDesignators(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the multi-unit consistency report, when it is that rule's result.
    pub fn multi_unit_consistency(&self) -> Option<&multi_unit::Report> {
        match self {
            Self::MultiUnitConsistency(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the parameter report, when it is that rule's result.
    pub fn parameters(&self) -> Option<&parameter_checks::Report> {
        match self {
            Self::Parameters(report) => Some(report),
            _ => None,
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
    /// Findings that count: those a waiver covers are only in `waived`.
    pub total_findings: usize,
    /// Accepted findings with their reasons, in rule order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub waived: Vec<Waived>,
    /// Whether `waived` leaves out entries, or places of a pin, to keep the report within one reply.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub waived_truncated: bool,
    /// Waivers whose finding changed or is gone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stale_waivers: Vec<StaleWaiver>,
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

    /// How many findings of every rule are errors; the rest of `total_findings` are warnings.
    pub fn total_errors(&self) -> usize {
        self.rules.iter().map(|run| run.result.total_errors()).sum()
    }

    /// The no-connect rule's report, which the schematic findings list navigates.
    pub fn no_connect(&self) -> Option<&no_connect::Report> {
        self.rules.iter().find_map(|run| run.result.no_connect())
    }

    /// The bus rule's report.
    pub fn bus(&self) -> Option<&buses::Report> {
        self.rules.iter().find_map(|run| run.result.bus())
    }

    /// The hierarchy pairing rule's report, which the schematic findings list navigates.
    pub fn hierarchy_pairing(&self) -> Option<&hierarchy_pairing::Report> {
        self.rules.iter().find_map(|run| run.result.hierarchy_pairing())
    }

    /// The unit placement rule's report, which the schematic findings list navigates.
    pub fn unit_placement(&self) -> Option<&unit_placement::Report> {
        self.rules.iter().find_map(|run| run.result.unit_placement())
    }

    /// The driver contention report, if present in this run.
    pub fn multiply_driven(&self) -> Option<&multiply_driven::Report> {
        self.rules.iter().find_map(|run| run.result.multiply_driven())
    }

    /// The undriven-input rule's report, if present in this run.
    pub fn undriven_input(&self) -> Option<&undriven_input::Report> {
        self.rules.iter().find_map(|run| run.result.undriven_input())
    }

    /// The missing-pull rule's report, if present in this run.
    pub fn missing_pull(&self) -> Option<&missing_pull::Report> {
        self.rules.iter().find_map(|run| run.result.missing_pull())
    }

    /// The pin-conflict rule's report.
    pub fn pin_conflict(&self) -> Option<&pin_conflict::Report> {
        self.rules.iter().find_map(|run| run.result.pin_conflict())
    }

    /// Reversed capacitors and those whose orientation could not be checked.
    pub fn capacitor_polarity(&self) -> Option<&capacitor_polarity::Report> {
        self.rules.iter().find_map(|run| match &run.result {
            RuleResult::CapacitorPolarity(report) => Some(report),
            _ => None,
        })
    }

    /// The voltage rating rule's report, which the schematic findings list navigates.
    pub fn voltage_rating(&self) -> Option<&voltage_rating::Report> {
        self.rules.iter().find_map(|run| run.result.voltage_rating())
    }

    /// The multiple-net-names rule's report, which the schematic findings list navigates.
    pub fn multiple_net_names(&self) -> Option<&multiple_net_names::Report> {
        self.rules.iter().find_map(|run| run.result.multiple_net_names())
    }

    /// The reference designator rule's report, which the schematic findings list navigates.
    pub fn reference_designators(&self) -> Option<&references::Report> {
        self.rules.iter().find_map(|run| run.result.reference_designators())
    }

    /// The multi-unit consistency rule's report, which the schematic findings list navigates.
    pub fn multi_unit_consistency(&self) -> Option<&multi_unit::Report> {
        self.rules.iter().find_map(|run| run.result.multi_unit_consistency())
    }

    /// The parameter rule's report, which the schematic findings list navigates.
    pub fn parameters(&self) -> Option<&parameter_checks::Report> {
        self.rules.iter().find_map(|run| run.result.parameters())
    }
}

/// Evaluate every registered rule on `project`, stamped with `revision`, and apply its waivers.
/// Read-only.
pub fn run(project: &Project, revision: u64) -> Report {
    finish(run_batched(project, revision, None, None, Batch::default()))
}

/// Evaluate every registered rule in registry order with cooperative batch yields, applying the
/// project's waivers.
async fn run_batched(project: &Project, revision: u64, graph: Option<&Connectivity>, records: Option<&Instances>, mut batch: Batch) -> Report {
    let scope = Scope::new(project, records, &mut batch).await;
    let mut screen = Screen::new(project.erc_waivers());
    let mut rules = Vec::with_capacity(RULES.len());
    for rule in RULES {
        batch.pause().await;
        let result = rule.evaluate_batched(project, revision, graph, &scope, &mut screen, &mut batch).await;
        rules.push(RuleRun { rule: rule.id, title: rule.title, total_findings: result.total_findings(), truncated: result.truncated(), result });
    }
    let total_findings = rules.iter().map(|run| run.total_findings).sum();
    let waived_truncated = screen.waived_truncated();
    let (waived, stale_waivers) = screen.finish();
    let mut report = Report { project: project.id(), revision, rules, total_findings, waived, waived_truncated, stale_waivers };
    budget::fit(&mut report, budget::MAX_FRAME_BYTES);
    report
}

/// Immutable command input; cloning the snapshot handle never copies authored project data.
pub struct Input {
    project: Arc<Project>,
    instances: Option<Arc<Instances>>,
    opening: u64,
    revision: u64,
}

impl Input {
    /// Evaluate the registry in resumable batches. Dropping the future leaves the session untouched.
    pub async fn compute(self) -> Prepared {
        // Driver and conflict rules also read generated net names. Give a cold worker its
        // own complete graph so none of the rules can enter the editor's lazy initializer.
        let mut batch = Batch::default();
        let private;
        let project = if self.project.named_graph.get().is_some() {
            self.project.as_ref()
        } else {
            let mut graph = self.project.build_topology_batched(None, &mut batch).await;
            crate::nets::display::assign_batched(&self.project, &mut graph, &mut batch).await;
            private = Project { named_graph: Arc::new(graph.into()), ..self.project.as_ref().clone() };
            &private
        };
        let report = Arc::new(run_batched(project, self.revision, project.named_graph.get(), self.instances.as_deref(), batch).await);
        Prepared { input: self, report }
    }
}

/// A complete result that can be adopted only by its original project opening and revision.
pub struct Prepared {
    input: Input,
    report: Arc<Report>,
}

impl Prepared {
    /// Construct the same reply as a synchronous command. Live hosts can do this on their worker.
    pub fn reply(&self) -> Value {
        current_reply(&self.report)
    }

    /// Revalidate the captured input at adoption. Never change authored state, history or revision.
    pub fn publish(self, session: &mut Session) -> bool {
        if session.history_root_revision() != self.input.opening
            || session.revision() != self.input.revision
            || session.erc_channels().map(Arc::as_ptr) != self.input.instances.as_ref().map(Arc::as_ptr)
            || !session.project.as_ref().is_some_and(|project| Arc::ptr_eq(project, &self.input.project))
        {
            return false;
        }
        session.erc = Some(self.report);
        true
    }
}

fn current_reply(report: &Report) -> Value {
    json!(budget::current(report))
}

impl Session {
    /// Use a [`Project::repeat_sheet`] expansion for the reference and multi-unit rules on
    /// this revision. Both interactive and synchronous runs use the same records. Other rules
    /// still check the drawing. Passing `None` or an unrelated edit returns to native scope;
    /// waiver-only edits revalidate and keep the active expansion for the rerun.
    /// This is analysis input only: no change to the project, history, or saved instances.
    pub fn set_erc_instances(&mut self, records: Option<Instances>) -> Result<(), CommandError> {
        self.authorize_command(RUN)?;
        let project = self.open_project()?;
        let records = records.filter(|records| records != &project.sheet_instances());
        if let Some(records) = &records {
            project.validate_channel_bindings(records, false).map_err(CommandError::Unavailable)?;
        }
        self.erc_instances = records.map(|records| (self.revision(), Arc::new(records)));
        self.erc = None;
        Ok(())
    }

    pub(super) fn erc_channels(&self) -> Option<&Arc<Instances>> {
        self.erc_instances.as_ref().filter(|(revision, _)| *revision == self.revision()).map(|(_, records)| records)
    }

    /// Validate the same command and capture its input without evaluating or publishing anything.
    pub fn prepare_erc(&self, params: &Value) -> Result<Input, CommandError> {
        self.authorize_command(RUN)?;
        self.refuse_stale(RUN, params)?;
        self.validate_project_command(RUN, params)?;
        self.open_project()?;
        let project = self.snapshot().ok_or_else(|| CommandError::Unavailable("Create or open a project first.".into()))?;
        Ok(Input { project, instances: self.erc_channels().cloned(), opening: self.history_root_revision(), revision: self.revision() })
    }

    /// The latest report of this project and its status against the current revision, if any.
    /// Opening, creating, importing or undoing into another project hides any other project's
    /// report as not run; edits to the same project keep its last run as stale.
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
        let report = finish(run_batched(self.open_project()?, self.revision(), None, self.erc_channels().map(Arc::as_ref), Batch::default()));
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
            Some((report, Status::Current)) => current_reply(&report),
        })
    }
}

#[cfg(test)]
mod tests;
