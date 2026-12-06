//! The shared electrical rules check (ERC): a fixed rule registry and its on-demand report.
//!
//! A run evaluates every registered rule, in registry order, on one immutable project snapshot
//! and stamps the result with that project's identity and revision. Running never changes the
//! project, its history or its revision. The session keeps the latest run so the schematic
//! editor and MCP read the same results; once the project changes, that run is reported as
//! stale and only a new run produces current results. The first rule reuses the existing
//! no-connect evaluator ([`Project::check_no_connects`]) unchanged, so its finding keys and the
//! `schematic.check_no_connects` response stay as they were.

pub mod differential_pair;

pub use crate::board::work::Progress as CheckProgress;
use crate::{CommandError, Project, Session, no_connect};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;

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
    evaluate: fn(&Project, u64) -> RuleResult,
}

impl Rule {
    /// Evaluate only this rule on `project`, stamped with `revision`. Read-only.
    pub fn evaluate(&self, project: &Project, revision: u64) -> RuleResult {
        (self.evaluate)(project, revision)
    }
}

/// The no-connect rule. `schematic.check_no_connects` evaluates it alone through the registry.
pub const NO_CONNECT: Rule = Rule { id: "no_connect", title: "No-connect and unconnected pins", evaluate: no_connect_rule };
/// The differential-pair rule: checks explicit pairs declared in the persistent net registry.
pub const DIFFERENTIAL_PAIR: Rule = Rule { id: "differential_pair", title: "Differential pairs", evaluate: differential_pair_rule };

/// The registry, in evaluation and report order. Later rules append here.
static RULES: &[Rule] = &[NO_CONNECT, DIFFERENTIAL_PAIR];

/// Every registered rule, in the order a run evaluates and reports them.
pub fn rules() -> &'static [Rule] {
    RULES
}

/// Reuse the existing focused evaluator; its report, keys and limits are unchanged.
fn no_connect_rule(project: &Project, revision: u64) -> RuleResult {
    RuleResult::NoConnectCheck(project.check_no_connects(revision))
}

/// Check declared differential pairs for missing members, pin-polarity swaps, and shared nets without editing project state.
fn differential_pair_rule(project: &Project, revision: u64) -> RuleResult {
    RuleResult::DifferentialPairCheck(differential_pair::check(project, revision))
}

/// The output of one rule, in that rule's existing result shape.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleResult {
    /// The no-connect evaluator's report, exactly as `schematic.check_no_connects` returns it.
    NoConnectCheck(no_connect::Report),
    /// The differential-pair evaluator's report over explicit net-registry pairs.
    DifferentialPairCheck(differential_pair::Report),
}

impl RuleResult {
    /// Exact finding count for this rule, including findings beyond the detailed list.
    pub fn total_findings(&self) -> usize {
        match self {
            Self::NoConnectCheck(report) => report.total_findings,
            Self::DifferentialPairCheck(report) => report.total_findings,
        }
    }

    /// Whether the detailed lists omit findings or markers that the totals count.
    pub fn truncated(&self) -> bool {
        match self {
            Self::NoConnectCheck(report) => report.truncated,
            Self::DifferentialPairCheck(report) => report.truncated,
        }
    }

    /// This result as the no-connect report, when it is the no-connect rule's result.
    pub fn no_connect(&self) -> Option<&no_connect::Report> {
        match self {
            Self::NoConnectCheck(report) => Some(report),
            Self::DifferentialPairCheck(_) => None,
        }
    }

    /// This result as the differential-pair report, when it is the differential-pair rule's result.
    pub fn differential_pair(&self) -> Option<&differential_pair::Report> {
        match self {
            Self::DifferentialPairCheck(report) => Some(report),
            Self::NoConnectCheck(_) => None,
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

    /// The differential-pair rule's report, if evaluated in this run.
    pub fn differential_pair(&self) -> Option<&differential_pair::Report> {
        self.rules.iter().find_map(|run| run.result.differential_pair())
    }
}

/// Evaluate every registered rule on `project`, stamped with `revision`. Read-only.
pub fn run(project: &Project, revision: u64) -> Report {
    let rules = RULES
        .iter()
        .map(|rule| {
            let result = rule.evaluate(project, revision);
            RuleRun { rule: rule.id, title: rule.title, total_findings: result.total_findings(), truncated: result.truncated(), result }
        })
        .collect::<Vec<_>>();
    let total_findings = rules.iter().map(|run| run.total_findings).sum();
    Report { project: project.id(), revision, rules, total_findings }
}

/// Snapshot-qualified runtime authority for an off-thread or incremental ERC check.
#[derive(Clone, Debug)]
pub struct CheckSource {
    snapshot: Arc<Project>,
    session: Arc<()>,
    opening: u64,
    revision: u64,
}

impl CheckSource {
    /// Revision captured when the check was prepared.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Reject a different session, project reopening, closing, or any edit/Undo/Redo since capture.
    pub fn is_current(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && session.snapshot().is_some_and(|project| Arc::ptr_eq(&project, &self.snapshot))
    }
}

/// Resumable, cancellable ERC job over one immutable project snapshot.
/// Produces the exact same [`Report`] as [`run`] while allowing bounded stepping off the UI thread.
pub struct CheckJob {
    source: CheckSource,
    phase: u8,
    no_connect: Option<RuleRun>,
    differential_pair: Option<differential_pair::CheckState>,
    report: Option<Report>,
}

impl CheckJob {
    /// Start a deferred job over one captured snapshot without running any rule yet.
    fn new(source: CheckSource) -> Self {
        Self { source, phase: 0, no_connect: None, differential_pair: None, report: None }
    }

    /// Snapshot/opening/revision authority required before publishing the completed report.
    pub fn source(&self) -> &CheckSource {
        &self.source
    }

    /// Current stage and bounded progress for live editor feedback.
    pub fn progress(&self) -> CheckProgress {
        match self.phase {
            0 => CheckProgress { stage: "Checking no-connects", completed: 0, total: 1 },
            1 => CheckProgress { stage: "Resolving net graph", completed: 0, total: 1 },
            2 => {
                let (completed, total) = self.differential_pair.as_ref().map_or((0, 0), differential_pair::CheckState::progress);
                CheckProgress { stage: "Checking differential pairs", completed, total: total.max(1) }
            }
            _ => CheckProgress { stage: "Complete", completed: 1, total: 1 },
        }
    }

    /// Advance one bounded slice of ERC work; returns `true` when the complete report is ready.
    pub fn step(&mut self, budget: usize) -> bool {
        match self.phase {
            0 => {
                let result = NO_CONNECT.evaluate(&self.source.snapshot, self.source.revision);
                self.no_connect = Some(RuleRun {
                    rule: NO_CONNECT.id,
                    title: NO_CONNECT.title,
                    total_findings: result.total_findings(),
                    truncated: result.truncated(),
                    result,
                });
                self.differential_pair = Some(differential_pair::CheckState::new(&self.source.snapshot, self.source.revision));
                self.phase = if !self.source.snapshot.net_registry.pairs.is_empty()
                    && crate::nets::PairMemberResolver::has_active_pair_member(&self.source.snapshot)
                {
                    1
                } else {
                    2
                };
                false
            }
            1 => {
                let ready = self.differential_pair.as_mut().is_none_or(|state| state.step_graph(&self.source.snapshot, budget.max(1)));
                if ready {
                    self.phase = 2;
                }
                false
            }
            2 => {
                let finished = self.differential_pair.as_mut().is_none_or(|state| state.step(&self.source.snapshot, budget.max(1)));
                if finished {
                    // Phase 0 always fills the no-connect run; restart cleanly rather than panic if not.
                    let Some(nc_run) = self.no_connect.take() else {
                        self.phase = 0;
                        return false;
                    };
                    let dp_report = self
                        .differential_pair
                        .take()
                        .map(differential_pair::CheckState::into_report)
                        .unwrap_or_else(|| differential_pair::check(&self.source.snapshot, self.source.revision));
                    let dp_result = RuleResult::DifferentialPairCheck(dp_report);
                    let dp_run = RuleRun {
                        rule: DIFFERENTIAL_PAIR.id,
                        title: DIFFERENTIAL_PAIR.title,
                        total_findings: dp_result.total_findings(),
                        truncated: dp_result.truncated(),
                        result: dp_result,
                    };
                    let total_findings = nc_run.total_findings + dp_run.total_findings;
                    self.report = Some(Report {
                        project: self.source.snapshot.id(),
                        revision: self.source.revision,
                        rules: vec![nc_run, dp_run],
                        total_findings,
                    });
                    self.phase = 3;
                    true
                } else {
                    false
                }
            }
            _ => true,
        }
    }

    /// Take the finished report once `step` has returned `true`.
    pub fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }
}

impl Session {
    /// Capture the current immutable snapshot for an off-thread or incremental ERC check.
    /// Validates command scope and parameters without cloning connectivity or traversing nets.
    pub fn prepare_erc_job(&self, params: &Value) -> Result<CheckJob, CommandError> {
        self.validate_project_command(RUN, params)?;
        self.open_project()?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        Ok(CheckJob::new(CheckSource {
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
        }))
    }

    /// Atomically publish a completed deferred ERC report only if its captured snapshot, opening,
    /// and revision still match this session.
    pub fn publish_erc_report(&mut self, source: &CheckSource, report: Report) -> bool {
        if !source.is_current(self) || report.project != source.snapshot.id() || report.revision != source.revision {
            return false;
        }
        self.erc = Some(Arc::new(report));
        true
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
