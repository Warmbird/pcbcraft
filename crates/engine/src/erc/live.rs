//! The registry kept current across edits, with the same report as a full run.

use super::{NO_CONNECT, RULES, Report, Rule, RuleResult, RuleRun, Screen, Severities, entry, report, rule_run, screen_for};
use crate::{Project, no_connect};

/// Runs the registry after each edit. A rule with incremental support recomputes only what the
/// edit can reach; every other rule is evaluated in full. Each report is byte-for-byte the
/// report of [`super::run`] on the same snapshot and revision.
#[derive(Clone, Debug, Default)]
pub struct Live {
    no_connect: no_connect::Live,
}

impl Live {
    /// Evaluate one registered rule using incremental state where supported, or in full.
    pub(super) fn evaluate_rule(
        &mut self,
        rule: &Rule,
        project: &Project,
        revision: u64,
        strict: bool,
        severities: &Severities,
        screen: &mut Screen,
    ) -> RuleRun {
        if rule.id == NO_CONNECT.id {
            entry(rule, RuleResult::NoConnectCheck(self.no_connect.screen(project, revision, screen)))
        } else {
            rule_run(rule, project, revision, strict, severities, screen)
        }
    }

    /// The report for `project` at `revision`. Read-only; changes no project, history or revision.
    pub fn run(&mut self, project: &Project, revision: u64) -> Report {
        self.run_with(project, revision, false, Severities::default())
    }

    /// The report for `project` at `revision`, optionally checking passive-only nets as well.
    /// Read-only; changes no project, history or revision.
    pub fn run_with_strict(&mut self, project: &Project, revision: u64, strict: bool) -> Report {
        self.run_with(project, revision, strict, Severities::default())
    }

    /// The report for `project` at `revision` with the given strict mode and severities.
    /// Read-only; changes no project, history or revision.
    pub fn run_with(&mut self, project: &Project, revision: u64, strict: bool, severities: Severities) -> Report {
        let mut screen = screen_for(project, strict, &severities);
        let rules = RULES.iter().map(|rule| self.evaluate_rule(rule, project, revision, strict, &severities, &mut screen)).collect();
        report(project, revision, strict, severities, rules, screen)
    }

    /// Forget every kept result, so the next run is a full one.
    pub fn reset(&mut self) {
        self.no_connect.reset();
    }

    /// How the no-connect rule's checks ran: in full or on an edit's affected set.
    pub fn no_connect_runs(&self) -> no_connect::Runs {
        self.no_connect.runs()
    }
}

#[cfg(test)]
mod tests;
