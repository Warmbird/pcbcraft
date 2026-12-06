//! Differential-pair electrical rules check over explicit net-registry pair records.
//!
//! Pairs come strictly from `Project::net_registry.pairs` (stored positive and negative net
//! identities), never from net-name suffixes. This rule reports declared pairs with a missing
//! member net, explicit `pcbcraft-symbol/10` pin-polarity mismatches against a connected pair
//! member net (pin polarity is never inferred from pin names), and live nets shared across
//! multiple declared pairs.

use crate::{
    Project,
    nets::{Anchor, AnchorKind, PairMemberResolver, PairMemberStatus, Retirement, State},
    no_connect::Appearance,
    schematic::DifferentialPolarity,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::Bound::{Excluded, Unbounded},
};

mod appearances;
use uuid::Uuid;

/// Bound detailed finding records independently of pair count, matching no-connect ERC.
pub const MAX_FINDINGS: usize = 256;

/// Which member of a declared differential pair is missing or mismatched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberPolarity {
    Positive,
    Negative,
}

impl MemberPolarity {
    /// Canonical wire and report token for this differential-pair side.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Positive => "positive",
            Self::Negative => "negative",
        }
    }

    /// Whether an explicit symbol terminal polarity matches this differential-pair side.
    fn matches_pin(self, pin: DifferentialPolarity) -> bool {
        matches!((self, pin), (Self::Positive, DifferentialPolarity::Positive) | (Self::Negative, DifferentialPolarity::Negative))
    }

    /// Map an explicit symbol terminal polarity into the report polarity vocabulary.
    fn from_pin(pin: DifferentialPolarity) -> Self {
        match pin {
            DifferentialPolarity::Positive => Self::Positive,
            DifferentialPolarity::Negative => Self::Negative,
        }
    }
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

/// Stable identity of the declared pair, member net, part, and symbol pin in a polarity finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PolarityTarget {
    pub pair: Uuid,
    pub pair_name: String,
    pub net: Uuid,
    pub net_name: String,
    pub net_polarity: MemberPolarity,
    pub part: String,
    pub part_reference: String,
    pub terminal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin_name: Option<String>,
    pub pin_polarity: MemberPolarity,
}

/// One differential-pair pin-polarity mismatch finding.
/// Keys use rule, pair identity, member polarity, part identity, and terminal, never report order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PolarityFinding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub message: String,
    pub target: PolarityTarget,
    pub appearances: Vec<Appearance>,
}

/// One pair's use of a net that more than one pair uses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PairMembership {
    pub pair: Uuid,
    pub pair_name: String,
    pub polarity: MemberPolarity,
    /// The member identity the pair stores; differs from the shared net after a merge.
    pub member: Uuid,
}

/// One net used by two or more differential pairs. The key is `net_in_multiple_pairs/<net>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SharedNetFinding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub message: String,
    pub net: Uuid,
    pub net_name: String,
    /// Every pair using the net, in pair-ID then polarity order.
    pub pairs: Vec<PairMembership>,
}

/// The rule id of [`SharedNetFinding`].
pub const NET_IN_MULTIPLE_PAIRS: &str = "net_in_multiple_pairs";

/// Snapshot-qualified differential-pair ERC report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub total_pairs: usize,
    pub findings: Vec<Finding>,
    pub polarity_findings: Vec<PolarityFinding>,
    pub shared_net_findings: Vec<SharedNetFinding>,
    pub total_findings: usize,
    pub truncated: bool,
}

impl Report {
    /// Total detailed records retained across all differential-pair finding kinds.
    fn retained(&self) -> usize {
        self.findings.len() + self.polarity_findings.len() + self.shared_net_findings.len()
    }

    /// Count every finding while retaining a bounded detailed prefix for UI and MCP consumers.
    fn push(&mut self, finding: Finding) {
        self.total_findings += 1;
        if self.retained() < MAX_FINDINGS {
            self.findings.push(finding);
        }
        self.truncated = self.total_findings > self.retained();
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

/// One active member. Anchor keys sort terminal lengths first; the report instead orders
/// logical terminals lexically, so gathering and draining are separate resumable passes.
struct MemberScan {
    side: MemberPolarity,
    net: Uuid,
    network: usize,
    generated_number: Option<u32>,
    name: Option<String>,
    last_anchor: Option<Anchor>,
    gathered: bool,
    terminals: BTreeSet<(u64, String)>,
}

#[derive(Default)]
struct MarkedPins {
    inspected: usize,
    by_number: BTreeMap<String, (usize, DifferentialPolarity)>,
}

/// One resumable unique-successor continuation walk and cache backfill for a retired pair member.
struct ContinuationWalk {
    polarity: MemberPolarity,
    member: Uuid,
    current: Uuid,
    path: Vec<Uuid>,
    target: Option<Option<Uuid>>,
}

impl ContinuationWalk {
    fn new(polarity: MemberPolarity, member: Uuid) -> Self {
        Self { polarity, member, current: member, path: Vec::new(), target: None }
    }

    fn resolved(polarity: MemberPolarity, member: Uuid) -> Self {
        Self { polarity, member, current: member, path: Vec::new(), target: Some(Some(member)) }
    }
}

/// Resumable, bounded-batch differential-pair ERC evaluator over one immutable snapshot.
/// Shared by synchronous [`check`] and incremental/off-thread [`super::CheckJob`].
pub(super) struct CheckState {
    order: Option<Vec<usize>>,
    cursor: usize,
    resolver: PairMemberResolver,
    /// Per-`SymbolDefinition` (keyed by immutable `Arc` address) index of `pcbcraft-symbol/10`
    /// terminals that declare explicit `differential_polarity`, mapped to pin index and polarity.
    pins_by_definition: BTreeMap<usize, MarkedPins>,
    continuations: VecDeque<ContinuationWalk>,
    members: VecDeque<MemberScan>,
    appearances: appearances::Collector,
    /// Memoized merge/resolution continuation targets so converging chains are walked once.
    current_net_cache: BTreeMap<Uuid, Option<Uuid>>,
    /// Memberships grouped by resolved current net in canonical `(pair.id, polarity)` order.
    shared_users: BTreeMap<Uuid, Vec<PairMembership>>,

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
            pins_by_definition: BTreeMap::new(),
            continuations: VecDeque::new(),
            members: VecDeque::new(),
            appearances: appearances::Collector::default(),
            current_net_cache: BTreeMap::new(),
            shared_users: BTreeMap::new(),
            report: Report {
                project: project.id(),
                revision,
                total_pairs: pairs.len(),
                findings: Vec::new(),
                polarity_findings: Vec::new(),
                shared_net_findings: Vec::new(),
                total_findings: 0,
                truncated: false,
            },
        }
    }

    /// Advance bounded anchor-graph construction by at most `budget` steps; returns `true` when ready.
    pub(super) fn step_graph(&mut self, project: &Project, budget: usize) -> bool {
        self.resolver.step_graph(project, budget)
    }

    /// Charge each pair, continuation hop/cache write, member anchor, logical or definition pin,
    /// and appearance step to the budget.
    pub(super) fn step(&mut self, project: &Project, budget: usize) -> bool {
        let pairs = &project.net_registry.pairs;
        for _ in 0..budget.max(1) {
            if self.cursor == pairs.len() {
                if self.appearances.step(project, &mut self.report.polarity_findings) && self.step_shared(project) {
                    return true;
                }
                continue;
            }
            let index = self.order.as_ref().map_or(self.cursor, |indices| indices[self.cursor]);
            if let Some(mut walk) = self.continuations.pop_front() {
                if !self.step_continuation(project, &pairs[index], &mut walk) {
                    self.continuations.push_front(walk);
                } else if self.continuations.is_empty() && self.members.is_empty() {
                    self.cursor += 1;
                }
                continue;
            }
            if let Some(mut member) = self.members.pop_front() {
                if !self.step_member(project, &pairs[index], &mut member) {
                    self.members.push_front(member);
                } else if self.members.is_empty() {
                    self.cursor += 1;
                }
                continue;
            }
            let pair = &pairs[index];
            let positive = self.resolver.resolve(project, pair.positive);
            let negative = self.resolver.resolve(project, pair.negative);
            if let Some(member_state) = missing_state(positive) {
                self.record_finding(project, pair, MemberPolarity::Positive, pair.positive, pair.negative, negative, member_state);
            }
            if let Some(member_state) = missing_state(negative) {
                self.record_finding(project, pair, MemberPolarity::Negative, pair.negative, pair.positive, positive, member_state);
            }
            for (side, net, status) in [(MemberPolarity::Positive, pair.positive, positive), (MemberPolarity::Negative, pair.negative, negative)] {
                if pairs.len() >= 2 {
                    match status {
                        PairMemberStatus::Active { .. } if self.continuations.is_empty() => {
                            self.record_shared_user(pair, side, net, net);
                        }
                        PairMemberStatus::Active { .. } => {
                            self.continuations.push_back(ContinuationWalk::resolved(side, net));
                        }
                        PairMemberStatus::RetiredMerged | PairMemberStatus::RetiredResolution => {
                            self.continuations.push_back(ContinuationWalk::new(side, net));
                        }
                        PairMemberStatus::RetiredRemoved | PairMemberStatus::Ambiguous | PairMemberStatus::Missing => {}
                    }
                }
                if let PairMemberStatus::Active { network, generated_number } = status {
                    self.members.push_back(MemberScan {
                        side,
                        net,
                        network,
                        generated_number,
                        name: None,
                        last_anchor: None,
                        gathered: false,
                        terminals: BTreeSet::new(),
                    });
                }
            }
            if self.continuations.is_empty() && self.members.is_empty() {
                self.cursor += 1;
            }
        }
        false
    }

    /// Consume one candidate net after ordinary member findings have claimed their detail slots.
    fn step_shared(&mut self, project: &Project) -> bool {
        let Some((net, memberships)) = self.shared_users.pop_first() else { return true };
        if memberships.first().zip(memberships.last()).is_some_and(|(a, b)| a.pair != b.pair)
            && let PairMemberStatus::Active { network, generated_number } = self.resolver.resolve(project, net)
        {
            self.report.total_findings += 1;
            if self.report.retained() < MAX_FINDINGS {
                let name = self.resolver.active_name(project, network, generated_number);
                self.report.shared_net_findings.push(shared_finding(net, &name, memberships));
            }
            self.report.truncated = self.report.total_findings > self.report.retained();
        }
        self.shared_users.is_empty()
    }

    /// Record one pair member under its resolved current net in canonical `(pair.id, polarity)` order.
    fn record_shared_user(&mut self, pair: &crate::nets::Pair, polarity: MemberPolarity, member: Uuid, current: Uuid) {
        self.shared_users.entry(current).or_default().push(PairMembership { pair: pair.id, pair_name: pair.name.clone(), polarity, member });
    }

    /// Advance one unique-successor continuation hop or one cache backfill update for a retired
    /// pair member; returns `true` when this walk has finished and recorded any live target.
    fn step_continuation(&mut self, project: &Project, pair: &crate::nets::Pair, walk: &mut ContinuationWalk) -> bool {
        if let Some(target) = walk.target {
            if let Some(visited) = walk.path.pop() {
                self.current_net_cache.insert(visited, target);
                return false;
            }
            if let Some(net) = target {
                self.record_shared_user(pair, walk.polarity, walk.member, net);
            }
            return true;
        }
        if let Some(&target) = self.current_net_cache.get(&walk.current) {
            walk.target = Some(target);
            if walk.path.is_empty() {
                if let Some(net) = target {
                    self.record_shared_user(pair, walk.polarity, walk.member, net);
                }
                return true;
            }
            return false;
        }
        // Mark an unfinished identity unresolved to also stop cycles.
        self.current_net_cache.insert(walk.current, None);
        walk.path.push(walk.current);
        match project.net_registry.record(walk.current).map(|record| &record.state) {
            Some(State::Active {}) => walk.target = Some(Some(walk.current)),
            Some(State::Retired { reason: Retirement::Merged | Retirement::Resolution, successors, .. }) if successors.len() == 1 => {
                walk.current = successors[0];
            }
            _ => walk.target = Some(None),
        }
        false
    }

    /// Gather one anchor, extend one shared definition index, or consume one canonical terminal.
    fn step_member(&mut self, project: &Project, pair: &crate::nets::Pair, member: &mut MemberScan) -> bool {
        if !member.gathered {
            let anchor = self.resolver.network_anchors(member.network).and_then(|anchors| match &member.last_anchor {
                Some(last) => anchors.range((Excluded(last), Unbounded)).next(),
                None => anchors.first(),
            });
            if let Some(anchor) = anchor {
                if anchor.kind == AnchorKind::Terminal {
                    member.terminals.insert((anchor.object, anchor.terminal.clone()));
                }
                member.last_anchor = Some(anchor.clone());
            } else {
                member.gathered = true;
            }
            return false;
        }
        let Some((component, terminal)) = member.terminals.first() else { return true };
        let component = *component;
        let Some(part) = project.components.get(&component).filter(|part| part.definition.format() == crate::library::SYMBOL_FORMAT_V10) else {
            member.terminals.pop_first();
            return false;
        };
        let pins = self.pins_by_definition.entry(std::sync::Arc::as_ptr(&part.definition) as usize).or_default();
        if let Some(pin) = part.definition.pins().get(pins.inspected) {
            if let Some(declared) = pin.differential_polarity {
                pins.by_number.insert(pin.number.clone(), (pins.inspected, declared));
            }
            pins.inspected += 1;
            return false;
        }
        let mismatch = pins.by_number.get(terminal).copied().filter(|(_, polarity)| !member.side.matches_pin(*polarity));
        member.terminals.pop_first();
        if let Some((pin_index, declared)) = mismatch {
            self.report.total_findings += 1;
            if self.report.retained() == MAX_FINDINGS {
                self.report.truncated = true;
                return false;
            }
            let pin = &part.definition.pins()[pin_index];
            self.appearances.request(component, &pin.number, self.report.polarity_findings.len());
            let net_name = member.name.get_or_insert_with(|| self.resolver.active_name(project, member.network, member.generated_number)).clone();
            self.report.polarity_findings.push(Self::polarity_finding(pair, member, part, pin, declared, net_name));
        }
        false
    }

    fn polarity_finding(
        pair: &crate::nets::Pair,
        member: &MemberScan,
        part: &crate::PartInstance,
        pin: &crate::schematic::PinDefinition,
        declared: DifferentialPolarity,
        net_name: String,
    ) -> PolarityFinding {
        let net_polarity = member.side;
        let pin_polarity = MemberPolarity::from_pin(declared);
        let part_id = part.id();
        let part_reference = part.reference().to_owned();
        let message = match &pin.name {
            Some(pin_name) => format!(
                "Differential pair {} polarity swapped: {} net {net_name} connects to {} pin {} ({pin_name}) of {part_reference}.",
                pair.name,
                net_polarity.as_str(),
                pin_polarity.as_str(),
                pin.number,
            ),
            None => format!(
                "Differential pair {} polarity swapped: {} net {net_name} connects to {} pin {} of {part_reference}.",
                pair.name,
                net_polarity.as_str(),
                pin_polarity.as_str(),
                pin.number,
            ),
        };
        PolarityFinding {
            key: format!("polarity_swapped/{}/{}/{part_id}/{}", pair.id, net_polarity.as_str(), pin.number),
            rule: "polarity_swapped",
            severity: "error",
            message,
            target: PolarityTarget {
                pair: pair.id,
                pair_name: pair.name.clone(),
                net: member.net,
                net_name,
                net_polarity,
                part: part_id,
                part_reference,
                terminal: pin.number.clone(),
                pin_name: pin.name.clone(),
                pin_polarity,
            },
            appearances: Vec::new(),
        }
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
    ) {
        if self.report.retained() >= MAX_FINDINGS {
            self.report.total_findings += 1;
            self.report.truncated = true;
            return;
        }
        let (present_net, present_net_name) = match other_status {
            PairMemberStatus::Active { network, generated_number } => {
                (Some(other_net), Some(self.resolver.active_name(project, network, generated_number)))
            }
            _ => (None, None),
        };
        let (rule, missing_label, other_label) = match missing_polarity {
            MemberPolarity::Positive => ("missing_positive_net", "positive", "negative"),
            MemberPolarity::Negative => ("missing_negative_net", "negative", "positive"),
        };
        let message = match &present_net_name {
            Some(name) => format!("Missing {missing_label} net for differential pair {} ({other_label} net {name}).", pair.name),
            None => format!("Missing {missing_label} net for differential pair {}.", pair.name),
        };
        self.report.push(Finding {
            key: format!("{rule}/{}", pair.id),
            rule,
            severity: "error",
            message,
            target: Target { pair: pair.id, pair_name: pair.name.clone(), missing_polarity, missing_net, present_net, present_net_name },
            member_state,
        });
    }

    /// Checked pairs and total declared pairs for incremental progress reporting.
    pub(super) fn progress(&self) -> (usize, usize) {
        (self.cursor, self.report.total_pairs)
    }

    #[cfg(test)]
    pub(super) fn polarity_work(&self) -> (usize, usize, usize) {
        (self.report.total_findings, self.appearances.inspected, self.appearances.transformed)
    }

    /// Consume the completed evaluation state and return the final report.
    pub(super) fn into_report(self) -> Report {
        self.report
    }
}

/// Check every declared differential pair in canonical pair-ID order for missing members, pin-polarity mismatches and shared nets.
/// Read-only: never mutates the project, promotes nets, or infers pairs from net-name suffixes.
pub(super) fn check(project: &Project, revision: u64) -> Report {
    let mut state = CheckState::new(project, revision);
    while !state.step(project, 1024) {}
    state.into_report()
}

/// Build the shared error for a resolved net and its ordered memberships.
fn shared_finding(net: Uuid, name: &str, pairs: Vec<PairMembership>) -> SharedNetFinding {
    let uses = pairs.iter().map(|membership| format!("{} ({})", membership.pair_name, membership.polarity.as_str())).collect::<Vec<_>>();
    let listed = match uses.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => uses.join(""),
    };
    SharedNetFinding {
        key: format!("{NET_IN_MULTIPLE_PAIRS}/{net}"),
        rule: NET_IN_MULTIPLE_PAIRS,
        severity: "error",
        message: format!("Net {name} belongs to more than one differential pair: {listed}."),
        net,
        net_name: name.to_owned(),
        pairs,
    }
}
