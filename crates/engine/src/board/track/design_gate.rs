//! Design check of a planned copper edit against the board it was planned from.
//!
//! Planners check spacing as they go. Some findings only show on the whole board: copper joined
//! or cut by refilled zones, thermal spokes, solder-mask openings and long parallel runs. The gate
//! runs the ordinary design check on both boards, so an edit it lets through adds no finding.
use super::{
    host_fill::HostFill,
    straighten::{ZoneConnectivity, has_active_zones, zones_preserve_connectivity},
};
use crate::{
    CommandError, Project,
    board::{
        drc::{CheckJob, Kind, Report, Violation},
        fill::Fill,
        work::{Source, yield_unit},
    },
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Checker work units spent between two yields.
const CHECK_BUDGET: usize = 256;

/// A finding the planned board has and the starting board lacks.
pub(super) struct NewFinding {
    pub(super) kind: Kind,
    pub(super) message: String,
    /// Names of the objects involved; empty when the report lists no such finding.
    pub(super) items: Vec<String>,
}

/// Compares planned boards with one starting board, whose fill and report are made once.
pub(super) struct DesignGate<'a> {
    source: &'a Source,
    canceled: &'a AtomicBool,
    host: &'a HostFill,
    canceled_message: &'static str,
    fill: Option<Arc<Fill>>,
    baseline: Option<Report>,
}

impl<'a> DesignGate<'a> {
    /// Capture the starting board; nothing is calculated until the first comparison.
    pub(super) fn new(source: &'a Source, canceled: &'a AtomicBool, host: &'a HostFill, canceled_message: &'static str) -> Self {
        Self { source, canceled, host, canceled_message, fill: None, baseline: None }
    }

    /// What the design check finds on `next` and not on the starting board.
    ///
    /// # Errors
    /// `InvalidParams`, opening with `subject`, when refilled zones would connect other pads and
    /// vias than now, and `Unavailable` when the job is canceled.
    pub(super) async fn new_findings(&mut self, next: &Arc<Project>, subject: &str) -> Result<Vec<NewFinding>, CommandError> {
        let (snapshot, target) = (&self.source.snapshot, self.source.target);
        let mut filled = None;
        if has_active_zones(snapshot, target) {
            let (connectivity, after) =
                zones_preserve_connectivity(snapshot, target, next, &mut self.fill, self.canceled, self.host, self.canceled_message).await?;
            let change = match connectivity {
                ZoneConnectivity::Unchanged => None,
                ZoneConnectivity::Split => Some("disconnect copper joined by a filled zone"),
                ZoneConnectivity::Joined => Some("connect previously separate copper through a filled zone"),
                ZoneConnectivity::Changed => Some("change copper connectivity through a filled zone"),
            };
            if let Some(change) = change {
                return Err(CommandError::InvalidParams(format!("{subject} would {change}.")));
            }
            filled = after;
        }
        let before = match self.baseline.take() {
            Some(report) => report,
            None => self.report(snapshot.clone(), self.fill.clone()).await?,
        };
        let after = self.report(next.clone(), filled).await?;
        let added = added(&before, &after);
        self.baseline = Some(before);
        Ok(added)
    }

    /// The complete design check of one board with the fill already made for it.
    async fn report(&self, snapshot: Arc<Project>, fill: Option<Arc<Fill>>) -> Result<Report, CommandError> {
        let unavailable = || CommandError::Unavailable("Board unavailable.".into());
        let effective = snapshot.board_view(self.source.target).ok_or_else(unavailable)?.effective_rules();
        let source = Source { fill_authority: snapshot.fill_authority(), fill_slot_stamp: None, snapshot, effective, ..self.source.clone() };
        let mut job = CheckJob::planned(source, fill);
        while !job.step(CHECK_BUDGET) {
            yield_unit().await;
            if self.canceled.load(Ordering::Acquire) {
                return Err(CommandError::Unavailable(self.canceled_message.into()));
            }
        }
        job.take_report().ok_or_else(unavailable)
    }
}

/// Findings of `after` beyond those of `before`. A kind counts as worse when its number rises.
/// Parallel runs and mask bridges name their nets, so there a finding on other nets is new even
/// when another one went away.
fn added(before: &Report, after: &Report) -> Vec<NewFinding> {
    let by_nets = |kind: Kind| matches!(kind, Kind::ParallelRun | Kind::SolderMaskBridge);
    let identity = |finding: &Violation| {
        let nets = finding.nets.iter().map(|net| net.net).collect::<Vec<_>>();
        if by_nets(finding.kind) { (finding.kind, nets, Vec::new()) } else { (finding.kind, Vec::new(), finding.items.clone()) }
    };
    let complete = [before, after].iter().all(|report| report.violations.len() == report.total);
    let mut known = BTreeMap::<_, usize>::new();
    for finding in &before.violations {
        *known.entry(identity(finding)).or_default() += 1;
    }
    let mut unmatched = BTreeMap::<Kind, Vec<&Violation>>::new();
    for finding in &after.violations {
        match known.get_mut(&identity(finding)) {
            Some(count) if *count > 0 => *count -= 1,
            _ => unmatched.entry(finding.kind).or_default().push(finding),
        }
    }
    let mut found = Vec::new();
    for (&kind, &count) in &after.counts {
        let rose = count > before.counts.get(&kind).copied().unwrap_or_default();
        if !rose && !(by_nets(kind) && complete) {
            continue;
        }
        let listed = unmatched.remove(&kind).unwrap_or_default();
        if rose && listed.is_empty() {
            found.push(NewFinding { kind, message: format!("more {kind:?} findings than before"), items: Vec::new() });
        }
        found.extend(listed.into_iter().map(|finding| NewFinding { kind, message: finding.message.clone(), items: finding.items.clone() }));
    }
    found
}
