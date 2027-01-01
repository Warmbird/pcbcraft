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
//! The eleventh and twelfth rules ([`net_population`]) check single-pin and optionally passive-only nets.
//! The thirteenth checks case differences and local/global name reuse ([`Project::check_label_names`]),
//! and, when its severity is raised from the default `ignore`, a global label used only once.
//! The fourteenth checks part footprints against pinned copies, built-ins and active libraries ([`footprint`]).
//! A run leaves out findings that a waiver of the project accepts and lists them apart ([`waivers`]);
//! `schematic.check_no_connects` ignores waivers and still reports them.

use crate::{CommandError, Project, Session, buses, library::sources::Catalog, no_connect};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use waivers::{Screen, StaleWaiver, Waived};

mod budget;
pub mod capacitor_polarity;
pub mod conflict_table;
pub mod footprint;
pub mod hierarchy_pairing;
pub mod label_names;
pub mod missing_pull;
pub mod multiple_net_names;
pub mod multiply_driven;
mod net_pins;
pub mod net_population;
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

/// How a configurable finding rule is reported. `Ignore` skips it entirely.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    #[default]
    Ignore,
    Warning,
    Error,
}

impl Severity {
    /// The finding's severity text, or `None` when the rule is ignored.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Ignore => None,
            Self::Warning => Some("warning"),
            Self::Error => Some("error"),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "ignore" => Some(Self::Ignore),
            "warning" => Some(Self::Warning),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Severities for the configurable finding rules, given to `schematic.run_erc` as
/// `severities`. Each omitted rule keeps its default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Severities {
    /// A global label whose name no other global label or power symbol uses. Default: ignore.
    #[serde(default)]
    pub lone_global_label: Severity,
}

impl Severities {
    /// Validate and decode a `severities` JSON object: every entry must name a known configurable
    /// rule and map it to the string `"ignore"`, `"warning"` or `"error"`. Omitted rules keep
    /// their default.
    pub(crate) fn from_value(value: &Value) -> Result<Self, CommandError> {
        const ERROR: &str = "`severities` must map lone_global_label to ignore, warning or error";
        let Some(map) = value.as_object() else {
            return Err(CommandError::InvalidParams(ERROR.into()));
        };
        let mut severities = Self::default();
        for (key, level) in map {
            match key.as_str() {
                "lone_global_label" => {
                    severities.lone_global_label =
                        level.as_str().and_then(Severity::parse).ok_or_else(|| CommandError::InvalidParams(ERROR.into()))?;
                }
                _ => return Err(CommandError::InvalidParams(ERROR.into())),
            }
        }
        Ok(severities)
    }

    /// Read the optional `severities` parameter: absent means the defaults (every configurable
    /// rule ignored); a present value must name only known rules with `ignore`, `warning` or
    /// `error`, otherwise the call fails with `InvalidParams`.
    fn from_params(params: &Value) -> Result<Self, CommandError> {
        match params.get("severities") {
            Some(value) => Self::from_value(value),
            None => Ok(Self::default()),
        }
    }
}

/// Options shared by waiver screening, rule evaluation and report publication.
#[derive(Clone, Copy)]
struct Mode {
    strict: bool,
    severities: Severities,
}

/// One registered rule: a stable machine identity, a display title and its evaluator.
pub struct Rule {
    /// Stable rule identity; never reused for a different check.
    pub id: &'static str,
    /// Plain label for reports and the editor.
    pub title: &'static str,
    evaluate: fn(&Project, &Catalog, u64, Mode, &mut Screen) -> RuleResult,
}

impl Rule {
    /// Evaluate only this rule on `project` against `libraries`, stamped with `revision`, with
    /// every finding counted, waived or not. Read-only.
    pub fn evaluate(&self, project: &Project, libraries: &Catalog, revision: u64) -> RuleResult {
        self.evaluate_with(project, libraries, revision, &Severities::default())
    }

    /// Evaluate only this rule with the given severities in non-strict mode, without waivers.
    pub fn evaluate_with(&self, project: &Project, libraries: &Catalog, revision: u64, severities: &Severities) -> RuleResult {
        self.screened(project, libraries, revision, Mode { strict: false, severities: *severities }, &mut Screen::default())
    }

    /// Evaluate this rule, leaving out the findings `screen` covers. Read-only.
    fn screened(&self, project: &Project, libraries: &Catalog, revision: u64, mode: Mode, screen: &mut Screen) -> RuleResult {
        (self.evaluate)(project, libraries, revision, mode, screen)
    }
}

/// The no-connect rule. `schematic.check_no_connects` evaluates it alone through the registry.
pub const NO_CONNECT: Rule = Rule { id: "no_connect", title: "No-connect and unconnected pins", evaluate: no_connect_rule };

/// The bus rule: unnamed buses, buses whose labels disagree, and entries that reach no single
/// member of their bus.
pub const BUS: Rule = Rule { id: "bus", title: "Bus names and entries", evaluate: bus_rule };

/// The hierarchy pairing rule: unmatched hierarchical labels on sheets without a parent placement.
pub const HIERARCHY_PAIRING: Rule = Rule { id: "hierarchy_pairing", title: "Unmatched hierarchical labels", evaluate: hierarchy_pairing_rule };

/// The per-net pin-type and hierarchical-interface conflict rule.
pub const PIN_CONFLICT: Rule = Rule { id: pin_conflict::RULE_ID, title: "Pin-type and interface conflicts", evaluate: pin_conflict_rule };

/// Warn once per resolved net containing inputs but no driver.
pub const UNDRIVEN_INPUT: Rule = Rule { id: undriven_input::RULE_ID, title: "Undriven input nets", evaluate: undriven_input_rule };

/// Report conflicting physical drivers once per resolved net.
pub const MULTIPLY_DRIVEN: Rule = Rule { id: multiply_driven::RULE_ID, title: "Conflicting drivers", evaluate: multiply_driven_rule };

/// The voltage rating rule: parts whose declared voltage is over the usable share of their rating.
pub const VOLTAGE_RATING: Rule = Rule { id: "voltage_rating", title: "Voltage ratings", evaluate: voltage_rating_rule };

/// Polarized capacitors with their positive terminal at the lower DC potential.
pub const CAPACITOR_POLARITY: Rule = Rule { id: capacitor_polarity::RULE_ID, title: "Capacitor polarity", evaluate: capacitor_polarity_rule };

/// Check that every board-eligible placed part has an assigned footprint that resolves from
/// pinned copies, built-in definitions or active libraries.
pub const FOOTPRINT: Rule = Rule { id: "footprint", title: "Part footprints", evaluate: footprint_rule };

/// Report nets that carry more than one authored name, once per resolved net.
pub const MULTIPLE_NET_NAMES: Rule = Rule { id: multiple_net_names::RULE_ID, title: "Nets with several names", evaluate: multiple_net_names_rule };

/// Warn once per resolved net with open-collector or open-emitter pins and no pull resistor.
pub const MISSING_PULL: Rule = Rule { id: missing_pull::RULE_ID, title: "Missing pull resistors", evaluate: missing_pull_rule };

/// Warn about wired or named nets reaching only one physical pin.
pub const SINGLE_PIN_NET: Rule = Rule {
    id: "single_pin_net",
    title: "Single-pin nets",
    evaluate: |project, _, revision, _, screen| RuleResult::SinglePinNetCheck(net_population::Check::Single.run(project, revision, screen)),
};

/// Opt-in warning for nets of two or more passive pins.
pub const PASSIVE_ONLY_NET: Rule = Rule {
    id: "passive_only_net",
    title: "Passive-only nets",
    evaluate: |project, _, revision, mode, screen| {
        RuleResult::PassiveOnlyNetCheck(net_population::Check::Passive { strict: mode.strict }.run(project, revision, screen))
    },
};

/// Warn about look-alike spellings and local/global label reuse.
pub const LABEL_NAMES: Rule = Rule { id: "label_names", title: "Label name conflicts", evaluate: label_names_rule };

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
    SINGLE_PIN_NET,
    PASSIVE_ONLY_NET,
    LABEL_NAMES,
    FOOTPRINT,
];

/// Every registered rule, in the order a run evaluates and reports them.
pub fn rules() -> &'static [Rule] {
    RULES
}

/// Reuse the existing focused evaluator; its report, keys and limits are unchanged.
fn no_connect_rule(project: &Project, _libraries: &Catalog, revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::NoConnectCheck(project.screen_no_connects(revision, screen))
}

/// Evaluate part footprint assignment and resolution.
fn footprint_rule(project: &Project, libraries: &Catalog, revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::FootprintCheck(footprint::screen(project, libraries, revision, screen))
}

/// Evaluate every sheet's buses and entries; the revision is stamped by the report.
fn bus_rule(project: &Project, _libraries: &Catalog, _revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::BusCheck(project.check_buses(screen))
}

/// Report hierarchical labels on sheets without a parent placement across the project.
fn hierarchy_pairing_rule(project: &Project, _libraries: &Catalog, revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::HierarchyPairing(hierarchy_pairing::screen(project, revision, screen))
}

/// Report nets with an input pin and no driver.
fn undriven_input_rule(project: &Project, _libraries: &Catalog, revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::UndrivenInputCheck(undriven_input::screen(project, revision, screen))
}

/// Report nets whose drivers conflict.
fn multiply_driven_rule(project: &Project, _libraries: &Catalog, revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::MultiplyDrivenCheck(multiply_driven::screen(project, revision, screen))
}

/// Evaluate per-net pin-type and hierarchical-interface conflicts against the default table.
fn pin_conflict_rule(project: &Project, _libraries: &Catalog, revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::PinConflictCheck(project.screen_pin_conflicts(revision, &ConflictTable::defaults(), screen))
}

/// Compare the parts of every category with a rating rule.
fn voltage_rating_rule(project: &Project, _libraries: &Catalog, revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::VoltageRating(voltage_rating::screen(project, revision, screen))
}

/// Compare the signed DC potentials of polarized capacitor terminals.
fn capacitor_polarity_rule(project: &Project, _libraries: &Catalog, revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    capacitor_polarity::evaluate(project, revision, screen)
}

/// Report nets with more than one authored name.
fn multiple_net_names_rule(project: &Project, _libraries: &Catalog, revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::MultipleNetNamesCheck(multiple_net_names::screen(project, revision, screen))
}

/// Report open outputs without a pull resistor.
fn missing_pull_rule(project: &Project, _libraries: &Catalog, revision: u64, _: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::MissingPullCheck(missing_pull::screen(project, revision, screen))
}

/// Compare resolved label spellings across sheets.
fn label_names_rule(project: &Project, _libraries: &Catalog, _revision: u64, mode: Mode, screen: &mut Screen) -> RuleResult {
    RuleResult::LabelNames(label_names::evaluate(project, &mode.severities, screen))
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
    /// Missing or unresolved part footprints.
    FootprintCheck(footprint::Report),
    /// Nets that carry more than one authored name.
    MultipleNetNamesCheck(multiple_net_names::Report),
    /// Open-collector and open-emitter nets without a pull resistor.
    MissingPullCheck(missing_pull::Report),
    /// Wired or named nets with one physical pin.
    SinglePinNetCheck(net_population::Report),
    /// Passive-only nets in strict mode.
    PassiveOnlyNetCheck(net_population::Report),
    /// Label-name findings: case differences, local/global reuse and optional lone global labels.
    LabelNames(label_names::Report),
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
            Self::FootprintCheck(report) => report.total_findings,
            Self::MultipleNetNamesCheck(report) => report.total_findings,
            Self::MissingPullCheck(report) => report.total_findings,
            Self::SinglePinNetCheck(report) | Self::PassiveOnlyNetCheck(report) => report.total_findings,
            Self::LabelNames(report) => report.total_findings,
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
            Self::FootprintCheck(report) => report.total_findings,
            Self::MultipleNetNamesCheck(report) => report.total_errors,
            Self::MissingPullCheck(_) | Self::SinglePinNetCheck(_) | Self::PassiveOnlyNetCheck(_) => 0,
            Self::LabelNames(report) => report.total_errors,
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
            Self::FootprintCheck(report) => report.truncated,
            Self::MultipleNetNamesCheck(report) => report.truncated,
            Self::MissingPullCheck(report) => report.truncated,
            Self::SinglePinNetCheck(report) | Self::PassiveOnlyNetCheck(report) => report.truncated,
            Self::LabelNames(report) => report.truncated,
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

    /// This result as the label-name report, when it is that rule's result.
    pub fn label_names(&self) -> Option<&label_names::Report> {
        match self {
            Self::LabelNames(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the footprint report, when it is the footprint rule's result.
    pub fn footprint(&self) -> Option<&footprint::Report> {
        match self {
            Self::FootprintCheck(report) => Some(report),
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

/// One on-demand run over a single project snapshot. Two runs on the same revision with unchanged
/// libraries, strict mode and severities serialize to identical bytes: rules follow registry order and
/// each rule orders its own findings.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub strict: bool,
    /// The severities this run used, defaults included.
    pub severities: Severities,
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

    /// The label-name rule's report, if present in this run.
    pub fn label_names(&self) -> Option<&label_names::Report> {
        self.rules.iter().find_map(|run| run.result.label_names())
    }

    /// The multiple-net-names rule's report, which the schematic findings list navigates.
    pub fn multiple_net_names(&self) -> Option<&multiple_net_names::Report> {
        self.rules.iter().find_map(|run| run.result.multiple_net_names())
    }

    /// The single-pin rule's report.
    pub fn single_pin_net(&self) -> Option<&net_population::Report> {
        self.rules.iter().find_map(|run| match &run.result {
            RuleResult::SinglePinNetCheck(report) => Some(report),
            _ => None,
        })
    }

    /// The passive-only rule's report, disabled unless strict mode was requested.
    pub fn passive_only_net(&self) -> Option<&net_population::Report> {
        self.rules.iter().find_map(|run| match &run.result {
            RuleResult::PassiveOnlyNetCheck(report) => Some(report),
            _ => None,
        })
    }

    /// The footprint rule's report, which lists missing or unresolved part footprints.
    pub fn footprint(&self) -> Option<&footprint::Report> {
        self.rules.iter().find_map(|run| run.result.footprint())
    }
}

/// Session-side cache pairing the immutable report with the library catalog generation it ran against.
#[derive(Clone, Debug)]
pub(crate) struct Cached {
    report: Arc<Report>,
    library_identity: Arc<()>,
    library_generation: u64,
}

/// Immutable project and library catalog authority captured when an ERC job starts.
/// A background result may publish only while [`Self::is_current`] still holds.
#[derive(Clone, Debug)]
pub struct Source {
    snapshot: Arc<Project>,
    session: Arc<()>,
    opening: u64,
    revision: u64,
    library_identity: Arc<()>,
    library_generation: u64,
}

impl Source {
    /// True only while `session` still holds the exact same opening, project snapshot,
    /// revision, and library catalog identity and generation.
    pub fn is_current(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && session.project.as_ref().is_some_and(|project| Arc::ptr_eq(&self.snapshot, project))
            && Arc::ptr_eq(&self.library_identity, &session.libraries.cache_identity())
            && self.library_generation == session.libraries.generation()
    }
}

/// Bounded progress snapshot for interactive ERC scheduling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub stage: &'static str,
    pub completed: usize,
    pub total: usize,
}

/// Resumable ERC evaluation over one immutable project and catalog snapshot.
/// Reports every registered rule in registry order and emits bytes identical to [`run_with`].
pub struct RunJob {
    source: Source,
    mode: Mode,
    phase: u8,
    screen: Screen,
    footprint_screen: Screen,
    no_connect: Option<no_connect::CheckJob>,
    footprint: footprint::CheckJob,
    report: Option<Report>,
}

impl RunJob {
    /// Immutable project and catalog authority captured when this job was created.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Coarse progress across all registered rules.
    pub fn progress(&self) -> Progress {
        let (nc_done, nc_total) = self.no_connect.as_ref().map_or((0, 0), no_connect::CheckJob::progress);
        let (fp_done, fp_total) = self.footprint.progress();
        let total = (nc_total + fp_total).max(1);
        let completed = (nc_done + fp_done).min(total);
        let stage = match self.phase {
            0 => NO_CONNECT.title,
            1 => FOOTPRINT.title,
            _ => "Finishing electrical rules check",
        };
        Progress { stage, completed, total }
    }

    /// Advance no-connect or footprint work by `budget` units (at least one). Yield once
    /// more before finalization so callers can cancel by dropping the job. The final call
    /// ignores `budget`: bus entries can initialize the entire named connectivity graph,
    /// hierarchy pairing sorts unmatched labels, and other registry checks scan the nets.
    /// With wire or pin-marker waivers the whole no-connect rule also runs in that final
    /// call, since checking those waivers can scan every pin before truncating the report.
    pub fn step(&mut self, budget: usize) -> bool {
        let budget = budget.max(1);
        match self.phase {
            0 => {
                if self.no_connect.as_mut().is_none_or(|job| job.step(budget, &mut self.screen)) {
                    self.phase = 1;
                }
                false
            }
            1 => {
                if self.footprint.step(budget, &mut self.footprint_screen) {
                    self.phase = 2;
                }
                false
            }
            2 => {
                if let Some(fp) = self.footprint.take_report() {
                    self.report = Some(run_registry(
                        &self.source.snapshot,
                        &self.footprint.libraries,
                        self.source.revision,
                        self.mode,
                        std::mem::take(&mut self.screen),
                        self.no_connect.as_mut().and_then(no_connect::CheckJob::take_report),
                        Some((fp, std::mem::take(&mut self.footprint_screen))),
                    ));
                }
                self.phase = 3;
                true
            }
            _ => true,
        }
    }

    /// Take the completed report once [`Self::step`] has returned `true`.
    pub fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }
}

/// Evaluate every registered rule on `project` against `libraries`, stamped with `revision`, and
/// apply its waivers. Read-only.
pub fn run(project: &Project, libraries: &Catalog, revision: u64) -> Report {
    run_with_strict(project, libraries, revision, false)
}

/// Run the registry, optionally checking passive-only nets as well.
pub fn run_with_strict(project: &Project, libraries: &Catalog, revision: u64, strict: bool) -> Report {
    run_with(project, libraries, revision, strict, Severities::default())
}

/// Evaluate the registry with the given strict mode and severities, applying project waivers.
pub fn run_with(project: &Project, libraries: &Catalog, revision: u64, strict: bool, severities: Severities) -> Report {
    let mode = Mode { strict, severities };
    run_registry(project, libraries, revision, mode, run_screen(project, mode), None, None)
}

/// Leave waivers for disabled opt-in rules out instead of calling them stale.
fn run_screen(project: &Project, mode: Mode) -> Screen {
    Screen::filtered(project.erc_waivers(), |id| {
        let matches = |rule: &str| id.key.strip_prefix(rule).is_some_and(|rest| rest.starts_with('/'));
        (mode.strict || !matches(PASSIVE_ONLY_NET.id))
            && (mode.severities.lone_global_label != Severity::Ignore || !matches(label_names::LONE_GLOBAL))
    })
}

/// Consume stepped results in registry order. If no-connect was stepped it already used
/// `screen`; otherwise evaluate it here. Splice in footprint waivers at that rule's turn.
fn run_registry(
    project: &Project,
    libraries: &Catalog,
    revision: u64,
    mode: Mode,
    mut screen: Screen,
    mut no_connect: Option<no_connect::Report>,
    mut footprint: Option<(footprint::Report, Screen)>,
) -> Report {
    let rules = RULES
        .iter()
        .map(|rule| {
            let result = if rule.id == NO_CONNECT.id
                && let Some(report) = no_connect.take()
            {
                RuleResult::NoConnectCheck(report)
            } else if rule.id == FOOTPRINT.id
                && let Some((report, tail)) = footprint.take()
            {
                screen.merge_tail(tail);
                RuleResult::FootprintCheck(report)
            } else {
                rule.screened(project, libraries, revision, mode, &mut screen)
            };
            RuleRun { rule: rule.id, title: rule.title, total_findings: result.total_findings(), truncated: result.truncated(), result }
        })
        .collect::<Vec<_>>();
    let total_findings = rules.iter().map(|run| run.total_findings).sum();
    let (waived, stale_waivers) = screen.finish();
    let Mode { strict, severities } = mode;
    let mut report =
        Report { project: project.id(), revision, strict, severities, rules, total_findings, waived, waived_truncated: false, stale_waivers };
    budget::fit(&mut report, budget::MAX_FRAME_BYTES);
    report
}

impl Session {
    /// The latest report of this project and its status against the current revision and
    /// libraries, if any. Opening, creating, importing or undoing into another project hides any
    /// other project's report as not run; edits to the same project or library changes keep its
    /// last run as stale.
    pub fn erc_report(&self) -> Option<(Arc<Report>, Status)> {
        let cached = self.erc.as_ref()?;
        let project = self.project()?;
        if cached.report.project != project.id() {
            return None;
        }
        let status = if cached.report.status(project.id(), self.revision()) == Status::Current
            && Arc::ptr_eq(&cached.library_identity, &self.libraries.cache_identity())
            && cached.library_generation == self.libraries.generation()
        {
            Status::Current
        } else {
            Status::Stale
        };
        Some((cached.report.clone(), status))
    }

    /// Capture the current immutable project and catalog snapshots and prepare waiver screens.
    /// Callers can cancel between steps, not during synchronous finalization (see
    /// [`RunJob::step`]). Never mutates authored project data, history or revision.
    pub fn erc_run_job(&self, strict: bool) -> Result<RunJob, CommandError> {
        self.erc_run_job_with(strict, Severities::default())
    }

    /// Prepare a stepped run with the same strict mode and severities as [`run_with`].
    pub fn erc_run_job_with(&self, strict: bool, severities: Severities) -> Result<RunJob, CommandError> {
        self.open_project()?;
        let snapshot = self.project.clone().ok_or_else(|| CommandError::Unavailable("No open project".into()))?;
        let libraries = self.libraries.clone();
        let revision = self.revision();
        let source = Source {
            snapshot: snapshot.clone(),
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision,
            library_identity: libraries.cache_identity(),
            library_generation: libraries.generation(),
        };
        let mode = Mode { strict, severities };
        let screen = run_screen(&snapshot, mode);
        let footprint_screen = Screen::filtered(snapshot.erc_waivers(), |id| {
            id.sheet.is_none() && (id.key.starts_with("missing_footprint/") || id.key.starts_with("footprint_not_found/"))
        });
        let no_connect = no_connect::CheckJob::for_stepping(snapshot.clone(), revision);
        Ok(RunJob {
            source,
            mode,
            phase: u8::from(no_connect.is_none()),
            screen,
            footprint_screen,
            no_connect,
            footprint: footprint::CheckJob::new(snapshot, libraries, revision),
            report: None,
        })
    }

    /// Publish a completed background ERC report only while its captured project and library
    /// authority remain current. Returns `false` and leaves the session cache untouched if any
    /// edit, reopen, undo/redo or library change intervened.
    pub fn publish_erc_report(&mut self, source: &Source, report: Report) -> bool {
        if !source.is_current(self) {
            return false;
        }
        self.erc = Some(Cached {
            report: Arc::new(report),
            library_identity: source.library_identity.clone(),
            library_generation: source.library_generation,
        });
        true
    }

    /// Run the registry on the current revision and libraries and keep the result. Changes no
    /// project state, history or revision; the caller has already checked scope and parameters.
    pub(crate) fn run_erc(&mut self, params: &Value) -> Result<(), CommandError> {
        let strict = match params.get("strict") {
            Some(value) => value.as_bool().ok_or_else(|| CommandError::InvalidParams("`strict` must be a boolean".into()))?,
            None => false,
        };
        let severities = Severities::from_params(params)?;
        let report = run_with(self.open_project()?, &self.libraries, self.revision(), strict, severities);
        self.erc = Some(Cached {
            report: Arc::new(report),
            library_identity: self.libraries.cache_identity(),
            library_generation: self.libraries.generation(),
        });
        Ok(())
    }

    /// Answer both ERC commands from the kept report. Only a current report carries findings;
    /// a stale one names the revision it ran on, the strict mode and severities it used, and the
    /// rerun command and parameters needed to repeat that run, and nothing else.
    pub(crate) fn erc_reply(&self) -> Result<Value, CommandError> {
        self.open_project()?;
        Ok(match self.erc_report() {
            None => json!({"revision": self.revision(), "status": "not_run", "rerun": RUN}),
            Some((report, Status::Stale)) => {
                json!({
                    "revision": self.revision(),
                    "status": Status::Stale,
                    "report_revision": report.revision,
                    "strict": report.strict,
                    "severities": report.severities,
                    "rerun": RUN,
                    "rerun_params": {"strict": report.strict, "severities": report.severities},
                })
            }
            Some((report, Status::Current)) => json!(budget::current(&report)),
        })
    }
}

#[cfg(test)]
mod tests;
