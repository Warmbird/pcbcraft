//! Label name conflicts: authored names that look alike but do not connect as intended.
//!
//! Project-wide rules, independent of wiring:
//! - `case_only_names`: two or more authored names (labels or power symbols) that are equal
//!   after Unicode lowercasing (`str::to_lowercase`) but differ in their bytes, such as `CLK`
//!   and `clk`. Names never connect by case, so these are usually a typing mistake.
//! - `local_global_same_name`: one name used by at least one local label and at least one
//!   global label. A local label only joins its own sheet, so the two may not be the same net.
//! - `lone_global_label`: a global label whose exact name no other global label or power
//!   symbol in the project uses. Ignored by default; a run's
//!   [`Severities`] can report it as a warning or an error.
//!
//! All only report; they never change connectivity or which name a net shows.

use super::{
    Severities,
    net_names::{self, MAX_FINDINGS, MAX_NAMES, NameUse, Placement, Source},
};
use crate::Project;
use serde::Serialize;
use std::collections::BTreeMap;

/// Finding rule for names that differ only in letter case.
pub const CASE_ONLY: &str = "case_only_names";
/// Finding rule for one name used by both a local and a global label.
pub const LOCAL_GLOBAL: &str = "local_global_same_name";
/// Finding rule for a global label whose name is used nowhere else at global scope.
pub const LONE_GLOBAL: &str = "lone_global_label";

/// One label name conflict. Keys come from the names involved, never report ordering.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    /// Every name involved, in byte order, each with its placements.
    pub names: Vec<NameUse>,
    pub total_names: usize,
}

/// The label-name rules' results, in key order.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    /// Whether any list (findings, names or placements) omits entries its total counts.
    pub truncated: bool,
}

/// Build one bounded finding from names in byte order.
fn finding<'a>(
    (rule, severity): (&'static str, &'static str),
    key: &str,
    names: impl ExactSizeIterator<Item = (&'a str, Vec<&'a Placement>)>,
    truncated: &mut bool,
) -> Finding {
    let total_names = names.len();
    let names = names.take(MAX_NAMES).map(|(name, placements)| net_names::name_use(name, placements, truncated)).collect::<Vec<_>>();
    *truncated |= total_names > names.len();
    Finding { key: format!("{rule}/{}", crate::nets::display::token(key)), rule, severity, names, total_names }
}

/// Report case-only, local/global and (unless ignored) lone global label findings over every
/// sheet, sorted by key.
fn evaluate(project: &Project, severities: &Severities) -> Report {
    let anchors = net_names::authored_names(project);
    let mut by_name = BTreeMap::<&str, Vec<&Placement>>::new();
    for (name, placement) in anchors.values() {
        by_name.entry(name.as_str()).or_default().push(placement);
    }
    let mut findings = Vec::new();
    let mut truncated = false;
    let mut folded = BTreeMap::<String, Vec<&str>>::new();
    for name in by_name.keys() {
        folded.entry(name.to_lowercase()).or_default().push(name);
    }
    for (fold, names) in &folded {
        if names.len() > 1 {
            let uses = names.iter().map(|name| (*name, by_name[name].clone()));
            findings.push(finding((CASE_ONLY, "warning"), fold, uses, &mut truncated));
        }
    }
    let lone_severity = severities.lone_global_label.label();
    for (name, placements) in &by_name {
        let local = placements.iter().any(|at| at.source == Source::Local);
        let global = placements.iter().any(|at| at.source == Source::Global);
        if local && global {
            let labels = placements.iter().copied().filter(|at| at.source != Source::Power).collect();
            findings.push(finding((LOCAL_GLOBAL, "warning"), name, std::iter::once((*name, labels)), &mut truncated));
        }
        // A power symbol is also a global use. A second global use rules out a lone label.
        if let Some(severity) = lone_severity {
            let mut scoped = placements.iter().copied().filter(|at| at.source != Source::Local);
            if let Some(only) = scoped.next()
                && only.source == Source::Global
                && scoped.next().is_none()
            {
                findings.push(finding((LONE_GLOBAL, severity), name, std::iter::once((*name, vec![only])), &mut truncated));
            }
        }
    }
    findings.sort_by(|a, b| a.key.cmp(&b.key));
    let total_findings = findings.len();
    truncated |= total_findings > MAX_FINDINGS;
    findings.truncate(MAX_FINDINGS);
    Report { findings, total_findings, truncated }
}

impl Project {
    /// Report names that differ only in case, and names used by both a local and a global
    /// label, over the whole project, at default severities (lone global labels ignored).
    /// Read-only.
    pub fn check_label_names(&self) -> Report {
        self.check_label_names_with(&Severities::default())
    }

    /// The same check with the given severities for its configurable rules. Read-only.
    pub fn check_label_names_with(&self, severities: &Severities) -> Report {
        evaluate(self, severities)
    }
}

#[cfg(test)]
mod tests;
