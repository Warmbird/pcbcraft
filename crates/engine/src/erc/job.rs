//! A full ERC run as resumable snapshot work, for hosts that run it off the input path.
//!
//! The job reads one immutable project snapshot and evaluates the registry in the same order
//! as [`super::run`], one rule per step, so its report is identical to a direct run on the same
//! revision. It never touches the session: publication goes through [`Session::accept_erc`],
//! which keeps the report only while the session still holds the captured snapshot.

use super::{Live, RULES, Report, RuleRun, report, rule_run};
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

/// One captured ERC run (full, or incremental when created with [`Session::erc_live_job`]).
/// Dropping it abandons the run; unfinished work never yields a partial report or cache.
pub struct Job {
    source: Source,
    live: Option<Live>,
    next: usize,
    rules: Vec<RuleRun>,
    report: Option<Report>,
    finished: bool,
}

impl Session {
    /// Capture an ERC run of the open project with the same checks as `schematic.run_erc`,
    /// without evaluating any rule, changing the project or adding an undo step.
    fn capture_erc_job(&self, live: Option<Live>) -> Result<Job, CommandError> {
        self.authorize_command(super::RUN)?;
        self.validate_project_command(super::RUN, &json!({}))?;
        self.open_project()?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        Ok(Job {
            source: Source { snapshot, session: self.clearance_identity.clone(), opening: self.history_root_revision(), revision: self.revision() },
            live,
            next: 0,
            rules: Vec::with_capacity(RULES.len()),
            report: None,
            finished: false,
        })
    }

    /// Capture a full ERC run of the open project with the same checks as `schematic.run_erc`,
    /// without evaluating any rule, changing the project or adding an undo step.
    pub fn erc_job(&self) -> Result<Job, CommandError> {
        self.capture_erc_job(None)
    }

    /// Capture an incremental ERC run of the open project backed by `live`. Its report is
    /// byte-for-byte identical to [`Self::erc_job`], and [`Job::take_live`] returns the updated
    /// incremental state once the run completes.
    pub fn erc_live_job(&self, live: Live) -> Result<Job, CommandError> {
        self.capture_erc_job(Some(live))
    }

    /// Keep a finished background run as the session's ERC report, exactly as `schematic.run_erc`
    /// would have. Returns `false` and keeps the previous report when the session no longer holds
    /// the snapshot the run read, so an old revision's findings never become current.
    pub fn accept_erc(&mut self, source: &Source, report: Report) -> bool {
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
            let entry = match self.live.as_mut() {
                Some(live) => live.evaluate_rule(rule, &self.source.snapshot, self.source.revision),
                None => rule_run(rule, &self.source.snapshot, self.source.revision),
            };
            self.rules.push(entry);
            self.next += 1;
            return false;
        }
        self.report = Some(report(&self.source.snapshot, self.source.revision, std::mem::take(&mut self.rules)));
        self.finished = true;
        true
    }

    /// Take the finished report once; an unfinished job has none.
    pub fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }

    /// Take the updated incremental state once a live job finishes; an unfinished or full job
    /// yields `None`.
    pub fn take_live(&mut self) -> Option<Live> {
        self.finished.then(|| self.live.take()).flatten()
    }
}

#[cfg(test)]
mod tests;
