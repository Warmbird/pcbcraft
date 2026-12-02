//! Differential-pair electrical rules check over explicit net-registry pair records.
//!
//! Pairs come strictly from `Project::net_registry.pairs` (stored positive and negative net
//! identities), never from net-name suffixes. This rule reports declared pairs with a missing
//! member net and explicit `pcbcraft-symbol/10` pin-polarity mismatches against a connected
//! pair member net; pin polarity is never inferred from pin names.

use crate::{
    Project, SheetTarget,
    nets::{AnchorKind, PairMemberResolver, PairMemberStatus},
    no_connect::Appearance,
    schematic::{DifferentialPolarity, SymbolPlacement},
};
use serde::Serialize;
use std::collections::BTreeMap;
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

/// Snapshot-qualified differential-pair ERC report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub total_pairs: usize,
    pub findings: Vec<Finding>,
    pub polarity_findings: Vec<PolarityFinding>,
    pub total_findings: usize,
    pub truncated: bool,
}

impl Report {
    /// Total detailed records retained across all differential-pair finding kinds.
    fn retained(&self) -> usize {
        self.findings.len() + self.polarity_findings.len()
    }

    /// Count every finding while retaining a bounded detailed prefix for UI and MCP consumers.
    fn push(&mut self, finding: Finding) {
        self.total_findings += 1;
        if self.retained() < MAX_FINDINGS {
            self.findings.push(finding);
        }
        self.truncated = self.total_findings > self.retained();
    }

    /// Count every polarity-mismatch finding while sharing the bounded detailed prefix.
    fn push_polarity(&mut self, finding: impl FnOnce() -> PolarityFinding) {
        self.total_findings += 1;
        if self.retained() < MAX_FINDINGS {
            self.polarity_findings.push(finding());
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

/// Resumable, bounded-batch differential-pair ERC evaluator over one immutable snapshot.
/// Shared by synchronous [`check`] and incremental/off-thread [`super::CheckJob`].
pub(super) struct CheckState {
    order: Option<Vec<usize>>,
    cursor: usize,
    resolver: PairMemberResolver,
    /// Per-`SymbolDefinition` (keyed by immutable `Arc` address) index of `pcbcraft-symbol/10`
    /// terminals that declare explicit `differential_polarity`, mapped to pin index and polarity.
    pins_by_definition: BTreeMap<usize, BTreeMap<String, (usize, DifferentialPolarity)>>,
    /// Lazily populated symbol location map, built at most once when a retained polarity mismatch
    /// needs navigation appearances.
    locations: Option<BTreeMap<u64, (SheetTarget, SymbolPlacement)>>,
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
            locations: None,
            report: Report {
                project: project.id(),
                revision,
                total_pairs: pairs.len(),
                findings: Vec::new(),
                polarity_findings: Vec::new(),
                total_findings: 0,
                truncated: false,
            },
        }
    }

    /// Advance bounded anchor-graph construction by at most `budget` steps; returns `true` when ready.
    pub(super) fn step_graph(&mut self, project: &Project, budget: usize) -> bool {
        self.resolver.step_graph(project, budget)
    }

    /// Evaluate at most `budget` declared pairs and return whether all pairs have been checked.
    pub(super) fn step(&mut self, project: &Project, budget: usize) -> bool {
        let pairs = &project.net_registry.pairs;
        let end = self.cursor.saturating_add(budget.max(1)).min(pairs.len());
        while self.cursor < end {
            let index = self.order.as_ref().map_or(self.cursor, |indices| indices[self.cursor]);
            self.cursor += 1;
            let pair = &pairs[index];
            let positive = self.resolver.resolve(project, pair.positive);
            let negative = self.resolver.resolve(project, pair.negative);
            if let Some(member_state) = missing_state(positive) {
                self.record_finding(project, pair, MemberPolarity::Positive, pair.positive, pair.negative, negative, member_state);
            }
            if let Some(member_state) = missing_state(negative) {
                self.record_finding(project, pair, MemberPolarity::Negative, pair.negative, pair.positive, positive, member_state);
            }
            self.check_member_polarity(project, pair, MemberPolarity::Positive, pair.positive, positive);
            self.check_member_polarity(project, pair, MemberPolarity::Negative, pair.negative, negative);
        }
        self.cursor >= pairs.len()
    }

    /// Check connected terminals on one active differential-pair member net against explicit
    /// `pcbcraft-symbol/10` terminal polarity markings in canonical `(component, terminal)` order.
    fn check_member_polarity(
        &mut self,
        project: &Project,
        pair: &crate::nets::Pair,
        net_polarity: MemberPolarity,
        net_id: Uuid,
        status: PairMemberStatus,
    ) {
        let PairMemberStatus::Active { network, generated_number } = status else {
            return;
        };
        let Some(anchors) = self.resolver.network_anchors(network) else {
            return;
        };
        let mut terminals: Vec<(u64, &str)> =
            anchors.iter().filter(|anchor| anchor.kind == AnchorKind::Terminal).map(|anchor| (anchor.object, anchor.terminal.as_str())).collect();
        if terminals.is_empty() {
            return;
        }
        terminals.sort_unstable();
        terminals.dedup();
        let mut cached_net_name: Option<String> = None;
        for (component, terminal) in terminals {
            let Some(part) = project.components.get(&component) else {
                continue;
            };
            if part.definition.format() != crate::library::SYMBOL_FORMAT_V10 {
                continue;
            }
            let def_key = std::sync::Arc::as_ptr(&part.definition) as usize;
            let pins = self.pins_by_definition.entry(def_key).or_insert_with(|| {
                part.definition
                    .pins()
                    .iter()
                    .enumerate()
                    .filter_map(|(index, pin)| pin.differential_polarity.map(|polarity| (pin.number.clone(), (index, polarity))))
                    .collect()
            });
            let Some(&(pin_index, declared)) = pins.get(terminal) else {
                continue;
            };
            if net_polarity.matches_pin(declared) {
                continue;
            }
            if self.report.retained() >= MAX_FINDINGS {
                self.report.total_findings += 1;
                self.report.truncated = true;
                continue;
            }
            let net_name = cached_net_name.get_or_insert_with(|| self.resolver.active_name(project, network, generated_number)).clone();
            let locations = self.locations.get_or_insert_with(|| {
                let mut map = BTreeMap::new();
                for sheet in project.sheets() {
                    let Some(view) = project.for_sheet(sheet.target) else { continue };
                    for symbol in view.symbols() {
                        map.insert(symbol.ordinal, (sheet.target, symbol.clone()));
                    }
                }
                map
            });
            let appearances = project
                .component_terminals(component, terminal)
                .filter_map(|reached| {
                    let (sheet, symbol) = locations.get(&reached.symbol)?;
                    let pin = symbol.unit_definition().pin_index(terminal)?;
                    Some(Appearance { sheet: *sheet, symbol: symbol.id(), at: *symbol.pins().get(pin)? })
                })
                .collect::<Vec<_>>();
            let pin = &part.definition.pins()[pin_index];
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
            self.report.push_polarity(|| PolarityFinding {
                key: format!("polarity_swapped/{}/{}/{part_id}/{}", pair.id, net_polarity.as_str(), pin.number),
                rule: "polarity_swapped",
                severity: "error",
                message,
                target: PolarityTarget {
                    pair: pair.id,
                    pair_name: pair.name.clone(),
                    net: net_id,
                    net_name,
                    net_polarity,
                    part: part_id,
                    part_reference,
                    terminal: pin.number.clone(),
                    pin_name: pin.name.clone(),
                    pin_polarity,
                },
                appearances,
            });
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

    /// Consume the completed evaluation state and return the final report.
    pub(super) fn into_report(self) -> Report {
        self.report
    }
}

/// Check every declared differential pair in canonical pair-ID order for missing members.
/// Read-only: never mutates the project, promotes nets, or infers pairs from net-name suffixes.
pub(super) fn check(project: &Project, revision: u64) -> Report {
    let mut state = CheckState::new(project, revision);
    if state.report.total_pairs > 0 {
        state.step(project, state.report.total_pairs);
    }
    state.into_report()
}
