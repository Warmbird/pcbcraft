//! Differential-pair electrical rules check over explicit net-registry pair records.
//!
//! Pairs come strictly from `Project::net_registry.pairs` (stored positive and negative net
//! identities), never from net-name suffixes. This rule reports declared pairs with a missing
//! member net; pin-polarity and shared-net rules build on the same report structure.

use super::waivers::{self, Screen};
use crate::{
    Project,
    nets::{PairMemberResolver, PairMemberStatus},
};
use serde::Serialize;
use uuid::Uuid;

/// Bound detailed finding records independently of pair count, matching no-connect ERC.
pub const MAX_FINDINGS: usize = 256;

/// Which member of a declared differential pair is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberPolarity {
    Positive,
    Negative,
}

/// Why a member net identity has no current authoritative network in the schematic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberState {
    /// The net was removed from the schematic and retired.
    RetiredRemoved,
    /// The net was merged into another network and retired.
    RetiredMerged,
    /// The net was retired by explicit ambiguity resolution.
    RetiredResolution,
    /// The net split without a unique continuation and awaits resolution.
    Ambiguous,
    /// The net identity is absent or does not resolve to a current meaningful network.
    Missing,
}

/// Stable identity of the declared pair and member involved in a finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Target {
    pub pair: Uuid,
    pub pair_name: String,
    pub missing_polarity: MemberPolarity,
    pub missing_net: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub present_net: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub present_net_name: Option<String>,
}

/// One differential-pair finding. Keys use rule and pair identity, never report ordering.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub message: String,
    pub target: Target,
    pub member_state: MemberState,
}

/// Snapshot-qualified differential-pair ERC report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub total_pairs: usize,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

impl Report {
    /// Count every finding while retaining a bounded detailed prefix for UI and MCP consumers.
    fn push(&mut self, finding: Finding) {
        self.total_findings += 1;
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(finding);
        }
        self.truncated = self.total_findings > self.findings.len();
    }
}

/// Map a non-active member resolution to its reported missing-member state.
fn missing_state(status: PairMemberStatus) -> Option<MemberState> {
    match status {
        PairMemberStatus::Active { .. } => None,
        PairMemberStatus::RetiredRemoved => Some(MemberState::RetiredRemoved),
        PairMemberStatus::RetiredMerged => Some(MemberState::RetiredMerged),
        PairMemberStatus::RetiredResolution => Some(MemberState::RetiredResolution),
        PairMemberStatus::Ambiguous => Some(MemberState::Ambiguous),
        PairMemberStatus::Missing => Some(MemberState::Missing),
    }
}

/// Resumable, bounded-batch differential-pair ERC evaluator over one immutable snapshot.
/// Shared by synchronous [`check`] and incremental/off-thread [`super::CheckJob`].
pub(super) struct CheckState {
    order: Option<Vec<usize>>,
    cursor: usize,
    resolver: PairMemberResolver,
    report: Report,
}

impl CheckState {
    /// Prepare incremental evaluation without scanning or sorting already-canonical pair lists.
    pub(super) fn new(project: &Project, revision: u64) -> Self {
        let pairs = &project.net_registry.pairs;
        let already_sorted = pairs.windows(2).all(|window| window[0].id <= window[1].id);
        let order = (!already_sorted).then(|| {
            let mut indices: Vec<usize> = (0..pairs.len()).collect();
            indices.sort_by_key(|&index| pairs[index].id);
            indices
        });
        Self {
            order,
            cursor: 0,
            resolver: PairMemberResolver::new(),
            report: Report { project: project.id(), revision, total_pairs: pairs.len(), findings: Vec::new(), total_findings: 0, truncated: false },
        }
    }

    /// Advance bounded anchor-graph construction by at most `budget` steps; returns `true` when ready.
    pub(super) fn step_graph(&mut self, project: &Project, budget: usize) -> bool {
        self.resolver.step_graph(project, budget)
    }

    /// Evaluate at most `budget` declared pairs and return whether all pairs have been checked.
    pub(super) fn step(&mut self, project: &Project, budget: usize, screen: &mut Screen) -> bool {
        let pairs = &project.net_registry.pairs;
        let end = self.cursor.saturating_add(budget.max(1)).min(pairs.len());
        while self.cursor < end {
            let index = self.order.as_ref().map_or(self.cursor, |indices| indices[self.cursor]);
            self.cursor += 1;
            let pair = &pairs[index];
            let positive = self.resolver.resolve(project, pair.positive);
            let negative = self.resolver.resolve(project, pair.negative);
            if let Some(member_state) = missing_state(positive) {
                self.record_finding(project, pair, MemberPolarity::Positive, pair.positive, pair.negative, negative, member_state, screen);
            }
            if let Some(member_state) = missing_state(negative) {
                self.record_finding(project, pair, MemberPolarity::Negative, pair.negative, pair.positive, positive, member_state, screen);
            }
        }
        self.cursor >= pairs.len()
    }

    /// Count every finding accurately while avoiding string/name formatting beyond `MAX_FINDINGS`.
    #[allow(clippy::too_many_arguments)]
    fn record_finding(
        &mut self,
        project: &Project,
        pair: &crate::nets::Pair,
        missing_polarity: MemberPolarity,
        missing_net: Uuid,
        other_net: Uuid,
        other_status: PairMemberStatus,
        member_state: MemberState,
        screen: &mut Screen,
    ) {
        if !screen.watches() && self.report.findings.len() >= MAX_FINDINGS {
            self.report.total_findings += 1;
            self.report.truncated = true;
            return;
        }
        let (rule, missing_label, other_label) = match missing_polarity {
            MemberPolarity::Positive => ("missing_positive_net", "positive", "negative"),
            MemberPolarity::Negative => ("missing_negative_net", "negative", "positive"),
        };
        let key = format!("{rule}/{}", pair.id);
        let state_label = match member_state {
            MemberState::RetiredRemoved => "retired_removed",
            MemberState::RetiredMerged => "retired_merged",
            MemberState::RetiredResolution => "retired_resolution",
            MemberState::Ambiguous => "ambiguous",
            MemberState::Missing => "missing",
        };
        let present = |resolver: &mut PairMemberResolver| match other_status {
            PairMemberStatus::Active { network, generated_number } => {
                (Some(other_net), Some(resolver.active_name(project, network, generated_number)))
            }
            _ => (None, None),
        };
        let build = |key: String, (present_net, present_net_name): (Option<Uuid>, Option<String>)| {
            let message = match &present_net_name {
                Some(name) => format!("Missing {missing_label} net for differential pair {} ({other_label} net {name}).", pair.name),
                None => format!("Missing {missing_label} net for differential pair {}.", pair.name),
            };
            Finding {
                key,
                rule,
                severity: "error",
                message,
                target: Target { pair: pair.id, pair_name: pair.name.clone(), missing_polarity, missing_net, present_net, present_net_name },
                member_state,
            }
        };
        if screen.watches() {
            let resolver = &mut self.resolver;
            let mut present_cache: Option<(Option<Uuid>, Option<String>)> = None;
            let circuit = || {
                let (present_net, present_net_name) = present_cache.get_or_insert_with(|| present(resolver));
                vec![
                    pair.id.to_string(),
                    missing_label.to_owned(),
                    missing_net.to_string(),
                    state_label.to_owned(),
                    present_net.map(|id| id.to_string()).unwrap_or_default(),
                    present_net_name.clone().unwrap_or_default(),
                ]
            };
            if screen.covers(&key, None, circuit, || {
                let present_val = present_cache.take().unwrap_or_else(|| present(resolver));
                waivers::Finding::DifferentialPair(build(key.clone(), present_val))
            }) {
                return;
            }
            if self.report.findings.len() >= MAX_FINDINGS {
                self.report.total_findings += 1;
                self.report.truncated = true;
                return;
            }
            let present_val = present_cache.unwrap_or_else(|| present(resolver));
            self.report.push(build(key, present_val));
            return;
        }
        let present_val = present(&mut self.resolver);
        self.report.push(build(key, present_val));
    }

    /// Checked pairs and total declared pairs for incremental progress reporting.
    pub(super) fn progress(&self) -> (usize, usize) {
        (self.cursor, self.report.total_pairs)
    }

    /// Consume the completed evaluation state and return the final report.
    pub(super) fn into_report(self) -> Report {
        self.report
    }
}

/// Check every declared differential pair in canonical pair-ID order for missing members.
/// Read-only: never mutates the project, promotes nets, or infers pairs from net-name suffixes.
#[cfg(test)]
pub(super) fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// The same check, leaving out the findings `screen` covers.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let mut state = CheckState::new(project, revision);
    if state.report.total_pairs > 0 {
        state.step(project, state.report.total_pairs, screen);
    }
    state.into_report()
}
