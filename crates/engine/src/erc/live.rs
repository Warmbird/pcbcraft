//! The registry kept current across edits, with the same report as a full run.

use super::{NO_CONNECT, RULES, Report, Rule, RuleResult, RuleRun, report, rule_entry, rule_run};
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
    pub(super) fn evaluate_rule(&mut self, rule: &Rule, project: &Project, revision: u64) -> RuleRun {
        if rule.id == NO_CONNECT.id {
            rule_entry(rule, RuleResult::NoConnectCheck(self.no_connect.check(project, revision)))
        } else {
            rule_run(rule, project, revision)
        }
    }

    /// The report for `project` at `revision`. Read-only; changes no project, history or revision.
    pub fn run(&mut self, project: &Project, revision: u64) -> Report {
        let rules = RULES.iter().map(|rule| self.evaluate_rule(rule, project, revision)).collect();
        report(project, revision, rules)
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
