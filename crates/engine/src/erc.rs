//! The shared electrical rules check (ERC): a fixed rule registry and its on-demand report.
//!
//! A run evaluates every registered rule, in registry order, on one immutable project snapshot
//! and stamps the result with that project's identity and revision. Running never changes the
//! project, its history or its revision. The session keeps the latest run so the schematic
//! editor and MCP read the same results; once the project changes, that run is reported as
//! stale and only a new run produces current results. The first rule reuses the existing
//! no-connect evaluator ([`Project::check_no_connects`]) unchanged, so its finding keys and the
//! `schematic.check_no_connects` response stay as they were. The second rule reports net name
//! conflicts ([`net_names`]) and leaves the name connectivity resolved untouched. The third
//! reports label names that differ only in case or are both local and global ([`label_names`]),
//! and, when its severity is raised from the default `ignore`, a global label used only once.
//! Severities a run uses are part of its report.

pub mod label_names;
pub mod net_names;

use crate::{CommandError, Project, Session, no_connect};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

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

/// One registered rule: a stable machine identity, a display title and its evaluator.
pub struct Rule {
    /// Stable rule identity; never reused for a different check.
    pub id: &'static str,
    /// Plain label for reports and the editor.
    pub title: &'static str,
    evaluate: fn(&Project, u64, &Severities) -> RuleResult,
}

impl Rule {
    /// Evaluate only this rule on `project`, stamped with `revision`, at default severities.
    /// Read-only.
    pub fn evaluate(&self, project: &Project, revision: u64) -> RuleResult {
        self.evaluate_with(project, revision, &Severities::default())
    }

    /// Evaluate only this rule with the given severities. Read-only.
    pub fn evaluate_with(&self, project: &Project, revision: u64, severities: &Severities) -> RuleResult {
        (self.evaluate)(project, revision, severities)
    }
}

/// The no-connect rule. `schematic.check_no_connects` evaluates it alone through the registry.
pub const NO_CONNECT: Rule = Rule { id: "no_connect", title: "No-connect and unconnected pins", evaluate: no_connect_rule };

/// The net name conflict rule: one net carrying more than one authored name.
pub const NET_NAMES: Rule = Rule { id: "net_names", title: "Net name conflicts", evaluate: net_names_rule };

/// The label name rules: names that differ only in case, and local/global name reuse.
pub const LABEL_NAMES: Rule = Rule { id: "label_names", title: "Label name conflicts", evaluate: label_names_rule };

/// The registry, in evaluation and report order. Later rules append here.
static RULES: &[Rule] = &[NO_CONNECT, NET_NAMES, LABEL_NAMES];

/// Every registered rule, in the order a run evaluates and reports them.
pub fn rules() -> &'static [Rule] {
    RULES
}

/// Reuse the existing focused evaluator; its report, keys and limits are unchanged.
fn no_connect_rule(project: &Project, revision: u64, _severities: &Severities) -> RuleResult {
    RuleResult::NoConnectCheck(project.check_no_connects(revision))
}

/// Report net name conflicts over the whole project; the revision is stamped on the run.
fn net_names_rule(project: &Project, _revision: u64, _severities: &Severities) -> RuleResult {
    RuleResult::NetNames(project.check_net_names())
}

/// Report label name conflicts over the whole project; the revision is stamped on the run.
fn label_names_rule(project: &Project, _revision: u64, severities: &Severities) -> RuleResult {
    RuleResult::LabelNames(project.check_label_names_with(severities))
}

/// The output of one rule, in that rule's existing result shape.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleResult {
    /// The no-connect evaluator's report, exactly as `schematic.check_no_connects` returns it.
    NoConnectCheck(no_connect::Report),
    /// Nets that carry more than one authored name.
    NetNames(net_names::Report),
    /// Label names that differ only in case, or are used by both local and global labels.
    LabelNames(label_names::Report),
}

impl RuleResult {
    /// Exact finding count for this rule, including findings beyond the detailed list.
    pub fn total_findings(&self) -> usize {
        match self {
            Self::NoConnectCheck(report) => report.total_findings,
            Self::NetNames(report) => report.total_findings,
            Self::LabelNames(report) => report.total_findings,
        }
    }

    /// Whether the detailed lists omit findings or markers that the totals count.
    pub fn truncated(&self) -> bool {
        match self {
            Self::NoConnectCheck(report) => report.truncated,
            Self::NetNames(report) => report.truncated,
            Self::LabelNames(report) => report.truncated,
        }
    }

    /// This result as the no-connect report, when it is the no-connect rule's result.
    pub fn no_connect(&self) -> Option<&no_connect::Report> {
        match self {
            Self::NoConnectCheck(report) => Some(report),
            Self::NetNames(_) | Self::LabelNames(_) => None,
        }
    }

    /// This result as the net-name report, when it is the net-name rule's result.
    pub fn net_names(&self) -> Option<&net_names::Report> {
        match self {
            Self::NetNames(report) => Some(report),
            Self::NoConnectCheck(_) | Self::LabelNames(_) => None,
        }
    }

    /// This result as the label-name report, when it is the label-name rule's result.
    pub fn label_names(&self) -> Option<&label_names::Report> {
        match self {
            Self::LabelNames(report) => Some(report),
            Self::NoConnectCheck(_) | Self::NetNames(_) => None,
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

/// One on-demand run over a single project snapshot. Runs on the same revision with equal
/// severities serialize identically: rules follow registry order and each rule orders its findings.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    /// The severities this run used, defaults included.
    pub severities: Severities,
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

    /// The net-name rule's report.
    pub fn net_names(&self) -> Option<&net_names::Report> {
        self.rules.iter().find_map(|run| run.result.net_names())
    }

    /// The label-name rule's report.
    pub fn label_names(&self) -> Option<&label_names::Report> {
        self.rules.iter().find_map(|run| run.result.label_names())
    }
}

/// Evaluate every registered rule on `project`, stamped with `revision`, at default
/// severities. Read-only.
pub fn run(project: &Project, revision: u64) -> Report {
    run_with(project, revision, Severities::default())
}

/// Evaluate every registered rule with the given severities. Read-only.
pub fn run_with(project: &Project, revision: u64, severities: Severities) -> Report {
    let rules = RULES
        .iter()
        .map(|rule| {
            let result = rule.evaluate_with(project, revision, &severities);
            RuleRun { rule: rule.id, title: rule.title, total_findings: result.total_findings(), truncated: result.truncated(), result }
        })
        .collect::<Vec<_>>();
    let total_findings = rules.iter().map(|run| run.total_findings).sum();
    Report { project: project.id(), revision, severities, rules, total_findings }
}

impl Session {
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

    /// Run the registry on the current revision with the optional `severities` parameter and
    /// keep the result. Changes no project state, history or revision; the caller has already
    /// checked scope, and the catalog has validated the parameter's shape.
    pub(crate) fn run_erc(&mut self, params: &Value) -> Result<(), CommandError> {
        let severities = match params.get("severities") {
            Some(value) => Severities::deserialize(value)
                .map_err(|_| CommandError::InvalidParams("`severities` must map configurable rules to ignore, warning or error".into()))?,
            None => Severities::default(),
        };
        let report = run_with(self.open_project()?, self.revision(), severities);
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
