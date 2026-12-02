//! Label name conflicts: authored names that look alike but do not connect as intended.
//!
//! Two project-wide rules, independent of wiring:
//! - `case_only_names`: two or more authored names (local labels, global labels or power
//!   symbols) that are equal after Unicode lowercasing (`str::to_lowercase`) but differ in
//!   their bytes, such as `CLK` and `clk`. Names never connect by case, so these are usually
//!   a typing mistake.
//! - `local_global_same_name`: one name used by at least one local label and at least one
//!   global label. A local label only joins its own sheet, so the two may not be the same net.
//!
//! Bus labels and hierarchical interface labels do not participate, matching [`super::net_names`].
//! Both rules only report; they never change connectivity or which name a net shows.

use super::net_names::{self, MAX_FINDINGS, MAX_NAMES, MAX_PLACEMENTS, NameUse, Placement, Source};
use crate::Project;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Finding rule for names that differ only in letter case.
pub const CASE_ONLY: &str = "case_only_names";
/// Finding rule for one name used by both a local and a global label.
pub const LOCAL_GLOBAL: &str = "local_global_same_name";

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

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Candidate<'a> {
    CaseOnly(&'a str),
    LocalGlobal(&'a str),
}

/// Build one bounded `NameUse`, keeping at most `MAX_PLACEMENTS` in canonical placement order.
fn bounded_name_use<'a>(name: &str, placements: impl Iterator<Item = &'a Placement>, truncated: &mut bool) -> NameUse {
    let mut kept = Vec::new();
    let mut total_placements = 0;
    for placement in placements {
        total_placements += 1;
        net_names::push_bounded_placement(&mut kept, placement);
    }
    *truncated |= total_placements > MAX_PLACEMENTS;
    NameUse { name: name.to_owned(), placements: kept.into_iter().cloned().collect(), total_placements }
}

/// Report case-only and local/global name conflicts over every sheet, sorted by key.
pub(super) fn evaluate(project: &Project) -> Report {
    let (anchors, _) = net_names::authored_names(project);
    let mut by_name = BTreeMap::<&str, Vec<&Placement>>::new();
    for (name, placement) in anchors.values() {
        by_name.entry(name.as_str()).or_default().push(placement);
    }
    let mut folded = BTreeMap::<String, Vec<&str>>::new();
    for &name in by_name.keys() {
        folded.entry(name.to_lowercase()).or_default().push(name);
    }
    let mut kept = BTreeSet::new();
    let mut total_findings = 0;
    for (fold, names) in &folded {
        if names.len() > 1 {
            total_findings += 1;
            let key = format!("{CASE_ONLY}/{}", crate::nets::display::token(fold));
            kept.insert((key, Candidate::CaseOnly(fold.as_str())));
            if kept.len() > MAX_FINDINGS {
                kept.pop_last();
            }
        }
    }
    for (&name, placements) in &by_name {
        let (mut local, mut global) = (false, false);
        for at in placements {
            match at.source {
                Source::Local => local = true,
                Source::Global => global = true,
                Source::Power => {}
            }
            if local && global {
                break;
            }
        }
        if local && global {
            total_findings += 1;
            let key = format!("{LOCAL_GLOBAL}/{}", crate::nets::display::token(name));
            kept.insert((key, Candidate::LocalGlobal(name)));
            if kept.len() > MAX_FINDINGS {
                kept.pop_last();
            }
        }
    }
    let mut findings = Vec::with_capacity(kept.len());
    let mut truncated = total_findings > kept.len();
    for (key, candidate) in kept {
        match candidate {
            Candidate::CaseOnly(fold) => {
                let spellings = &folded[fold];
                let total_names = spellings.len();
                truncated |= total_names > MAX_NAMES;
                let mut names = Vec::with_capacity(total_names.min(MAX_NAMES));
                for &name in spellings.iter().take(MAX_NAMES) {
                    names.push(bounded_name_use(name, by_name[name].iter().copied(), &mut truncated));
                }
                findings.push(Finding { key, rule: CASE_ONLY, severity: "warning", names, total_names });
            }
            Candidate::LocalGlobal(name) => {
                let labels = by_name[name].iter().copied().filter(|at| at.source != Source::Power);
                let usage = bounded_name_use(name, labels, &mut truncated);
                findings.push(Finding { key, rule: LOCAL_GLOBAL, severity: "warning", names: vec![usage], total_names: 1 });
            }
        }
    }
    Report { findings, total_findings, truncated }
}

impl Project {
    /// Report names that differ only in case, and names used by both a local and a global
    /// label, over the whole project. Read-only.
    pub fn check_label_names(&self) -> Report {
        evaluate(self)
    }
}

#[cfg(test)]
mod tests;
