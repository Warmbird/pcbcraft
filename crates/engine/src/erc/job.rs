//! A full ERC run as resumable snapshot work, for hosts that run it off the input path.
//!
//! The job reads one immutable project snapshot and evaluates the registry in the same order
//! as [`super::run`], one rule per step, so its report is identical to a direct run on the same
//! revision. It never touches the session: publication goes through [`Session::accept_erc`],
//! which keeps the report only while the session still holds the captured snapshot.

use super::{Live, RULES, Report, RuleRun, Severities, report, rule_run, screen_for};
use crate::{CommandError, Project, Session, board::work::Progress};
use serde_json::json;
use std::sync::Arc;

/// What a captured run read: the session, its opening, the revision and the snapshot itself.
#[derive(Clone, Debug)]
pub struct Source {
    snapshot: Arc<Project>,
    session: Arc<()>,
    opening: u64,
    revision: u64,
}

impl Source {
    /// The revision the run checks.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether `session` still holds exactly this snapshot. A different session, a reopened
    /// project (even with identical bytes), an edit, Undo or Redo all make the source old.
    pub fn is_current(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && session.snapshot().is_some_and(|project| Arc::ptr_eq(&project, &self.snapshot))
    }
}

/// A finished run, inseparable from the exact snapshot authority that produced it.
#[derive(Debug)]
pub struct Completed {
    source: Source,
    report: Report,
    live: Option<Live>,
}

impl Completed {
    /// Recover the incremental cache of a locally evaluated live check, if any.
    pub fn take_live(&mut self) -> Option<Live> {
        self.live.take()
    }

    /// Inspect findings without granting permission to replace them before publication.
    pub fn report(&self) -> &Report {
        &self.report
    }
}

/// One captured full or live ERC run. Dropping it abandons the run; unfinished work never yields a
/// partial report.
pub struct Job {
    source: Source,
    live: Option<Live>,
    strict: bool,
    severities: Severities,
    next: usize,
    rules: Vec<RuleRun>,
    screen: Option<super::Screen<'static>>,
    report: Option<Report>,
    finished: bool,
    capture: Option<super::transport::Capture>,
}

impl Session {
    /// Capture an ERC run of the open project with the same checks as `schematic.run_erc`,
    /// without evaluating any rule, changing the project or adding an undo step.
    fn capture_erc_job(&self, live: Option<Live>, strict: bool, severities: Severities) -> Result<Job, CommandError> {
        self.authorize_command(super::RUN)?;
        self.validate_project_command(super::RUN, &json!({"strict": strict, "severities": severities}))?;
        self.open_project()?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        Ok(Job {
            source: Source { snapshot, session: self.clearance_identity.clone(), opening: self.history_root_revision(), revision: self.revision() },
            live,
            strict,
            severities,
            next: 0,
            rules: Vec::with_capacity(RULES.len()),
            screen: None,
            report: None,
            finished: false,
            capture: None,
        })
    }

    /// Capture a full ERC run of the open project with the same checks as `schematic.run_erc`,
    /// without evaluating any rule, changing the project or adding an undo step.
    pub fn erc_job(&self) -> Result<Job, CommandError> {
        self.capture_erc_job(None, false, Severities::default())
    }

    /// Capture a full ERC run of the open project with the requested strict-mode setting,
    /// without evaluating any rule, changing the project or adding an undo step.
    pub fn erc_job_with_strict(&self, strict: bool) -> Result<Job, CommandError> {
        self.capture_erc_job(None, strict, Severities::default())
    }

    /// Capture a full ERC run of the open project with the requested strict-mode setting and
    /// severities, without evaluating any rule, changing the project or adding an undo step.
    pub fn erc_job_with(&self, strict: bool, severities: Severities) -> Result<Job, CommandError> {
        self.capture_erc_job(None, strict, severities)
    }

    /// Capture an incremental ERC run of the open project backed by `live`. Its report is
    /// byte-for-byte identical to [`Self::erc_job`], and [`Completed::take_live`] returns the updated
    /// incremental state once the run completes.
    pub fn erc_live_job(&self, live: Live) -> Result<Job, CommandError> {
        self.capture_erc_job(Some(live), false, Severities::default())
    }

    /// Capture an incremental ERC run with the requested strict-mode setting and severities.
    pub fn erc_live_job_with(&self, live: Live, strict: bool, severities: Severities) -> Result<Job, CommandError> {
        self.capture_erc_job(Some(live), strict, severities)
    }

    /// Keep a finished background run as the session's ERC report, exactly as `schematic.run_erc`
    /// would have. Returns `false` and keeps the previous report when the session no longer holds
    /// the snapshot the run read, so an old revision's findings never become current.
    pub fn accept_erc(&mut self, completed: Completed) -> bool {
        let Completed { source, report, .. } = completed;
        if !source.is_current(self) || report.revision != source.revision || report.project != source.snapshot.id() {
            return false;
        }
        self.erc = Some(Arc::new(report));
        true
    }
}

impl Job {
    /// The snapshot authority captured when the job was created.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// The rule being evaluated next, with one unit per rule and one for the finished report.
    pub fn progress(&self) -> Progress {
        let stage = if self.finished { "Complete" } else { RULES.get(self.next).map_or("Finishing report", |rule| rule.title) };
        Progress { stage, completed: self.next + usize::from(self.finished), total: RULES.len() + 1 }
    }

    /// Evaluate the next rule, or assemble the report after the last one. A rule is one
    /// indivisible unit, so any nonzero budget does exactly one unit and a host can stop
    /// between rules; a zero budget does nothing. Returns whether the report is ready.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.finished {
            return true;
        }
        if budget == 0 {
            return false;
        }
        if let Some(rule) = RULES.get(self.next) {
            let screen = self.screen.get_or_insert_with(|| screen_for(&self.source.snapshot, self.strict, &self.severities));
            let entry = match self.live.as_mut() {
                Some(live) => live.evaluate_rule(rule, &self.source.snapshot, self.source.revision, self.strict, &self.severities, screen),
                None => rule_run(rule, &self.source.snapshot, self.source.revision, self.strict, &self.severities, screen),
            };
            self.rules.push(entry);
            self.next += 1;
            return false;
        }
        let screen = self.screen.take().unwrap_or_default();
        self.report =
            Some(report(&self.source.snapshot, self.source.revision, self.strict, self.severities, std::mem::take(&mut self.rules), screen));
        self.finished = true;
        true
    }

    /// Prepare one batch of a disposable browser worker request. Never evaluates a rule.
    pub fn worker_batch(&mut self) -> Result<Option<String>, String> {
        if self.finished || self.next != 0 {
            return Err("ERC job already evaluated".into());
        }
        let capture = self.capture.get_or_insert_with(|| super::transport::Capture::new(self.source.snapshot.clone()));
        capture.step(self.source.revision, self.strict, self.severities)
    }

    /// Translate same-build worker progress without running a foreground evaluator.
    pub fn worker_progress(&self, completed: usize) -> Progress {
        let stage = RULES.get(completed).map_or("Finishing report", |rule| rule.title);
        Progress { stage, completed: completed.min(RULES.len()), total: RULES.len() + 1 }
    }

    /// Consume this job's single-use, same-build worker response. Another job's response is
    /// invalid even when its project and revision happen to match.
    pub fn worker_completed(&mut self, response: &str) -> Result<Completed, String> {
        let Some(super::transport::Capture::Sent(id)) = self.capture.take() else { return Err("No dispatched ERC worker".into()) };
        if self.finished || self.next != 0 {
            return Err("ERC job already evaluated".into());
        }
        let report = super::transport::decode(response, id, &self.source.snapshot, self.source.revision, self.strict, self.severities)?;
        self.finished = true;
        self.next = RULES.len();
        Ok(Completed { source: self.source.clone(), report, live: None })
    }

    /// Take a publishable result once, preserving the original run's authority.
    pub fn take_completed(&mut self) -> Option<Completed> {
        self.report.take().map(|report| Completed { source: self.source.clone(), report, live: self.live.take() })
    }

    /// Take the finished report for inspection only, surrendering publication authority.
    pub fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }
}

#[cfg(test)]
mod tests;
