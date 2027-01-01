//! Differential-pair electrical rules check over explicit net-registry pair records.
//!
//! Pairs come strictly from `Project::net_registry.pairs` (stored positive and negative net
//! identities), never from net-name suffixes. This rule reports declared pairs with a missing
//! member net, explicit `pcbcraft-symbol/14` fixed-function pin-polarity mismatches against a
//! connected pair member net, and independent wrong fixed-function physical partner errors.
//! Pin polarity and physical partners are never inferred from pin names or invalid metadata.

use super::waivers::{self, Screen};
use crate::{
    Project,
    nets::{Anchor, AnchorKind, PairMemberResolver, PairMemberStatus, PolarityPolicy},
    no_connect::Appearance,
    schematic::DifferentialPolarity,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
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

/// Stable identity of the declared pair, member net, part, and symbol pin in a polarity or
/// fixed-function physical partner finding.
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_partner_terminal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_partner_terminal: Option<String>,
}

/// One differential-pair pin-polarity swap or wrong physical partner finding.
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
    /// Every listed or truncated finding; individually waived findings are reported in `erc::Report::waived`.
    pub total_findings: usize,
    /// How many of `total_findings` are errors rather than warnings or informational findings.
    pub total_errors: usize,
    /// Allowed reversals, including any beyond the detail limit. They do not count as warnings.
    pub total_information: usize,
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
        self.total_errors += 1;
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
    by_component: BTreeMap<u64, BTreeSet<String>>,
}

struct PairScan {
    positive: Option<MemberScan>,
    negative: Option<MemberScan>,
}

#[derive(Default)]
struct MarkedPins {
    scanned: usize,
    validated: usize,
    raw: BTreeMap<String, (usize, Option<String>, Option<DifferentialPolarity>)>,
    incoming: BTreeMap<String, usize>,
    valid: BTreeMap<String, (usize, String, DifferentialPolarity)>,
}

/// Resumable, bounded-batch differential-pair ERC evaluator over one immutable snapshot.
/// Shared by synchronous [`screen`] and incremental/off-thread [`super::CheckJob`].
pub(super) struct CheckState {
    order: Option<Vec<usize>>,
    cursor: usize,
    resolver: PairMemberResolver,
    /// Per-`SymbolDefinition` (keyed by immutable `Arc` address) index of valid, reciprocal,
    /// opposite-role `pcbcraft-symbol/14` fixed-function differential terminals.
    pins_by_definition: BTreeMap<usize, MarkedPins>,
    active_pair: Option<PairScan>,
    appearances: appearances::Collector,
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
            active_pair: None,
            appearances: appearances::Collector::default(),
            report: Report {
                project: project.id(),
                revision,
                total_pairs: pairs.len(),
                findings: Vec::new(),
                polarity_findings: Vec::new(),
                total_findings: 0,
                total_errors: 0,
                total_information: 0,
                truncated: false,
            },
        }
    }

    /// Advance bounded anchor-graph construction by at most `budget` steps; returns `true` when ready.
    pub(super) fn step_graph(&mut self, project: &Project, budget: usize) -> bool {
        self.resolver.step_graph(project, budget)
    }

    /// Charge each pair, member anchor, logical or definition pin, and appearance step to the budget.
    pub(super) fn step(&mut self, project: &Project, budget: usize, screen: &mut Screen) -> bool {
        let pairs = &project.net_registry.pairs;
        for _ in 0..budget.max(1) {
            if self.cursor == pairs.len() {
                if self.appearances.step(project, &mut self.report.polarity_findings, screen.waived_mut()) {
                    return true;
                }
                continue;
            }
            let index = self.order.as_ref().map_or(self.cursor, |indices| indices[self.cursor]);
            if let Some(mut pair_scan) = self.active_pair.take() {
                if !self.step_pair(project, &pairs[index], &mut pair_scan, screen) {
                    self.active_pair = Some(pair_scan);
                } else {
                    self.cursor += 1;
                }
                continue;
            }
            let pair = &pairs[index];
            let positive = self.resolver.resolve(project, pair.positive);
            let negative = self.resolver.resolve(project, pair.negative);
            if let Some(member_state) = missing_state(positive) {
                self.record_finding(project, pair, MemberPolarity::Positive, pair.positive, pair.negative, negative, member_state, screen);
            }
            if let Some(member_state) = missing_state(negative) {
                self.record_finding(project, pair, MemberPolarity::Negative, pair.negative, pair.positive, positive, member_state, screen);
            }
            let make_member = |side: MemberPolarity, net: Uuid, status: PairMemberStatus| match status {
                PairMemberStatus::Active { network, generated_number } => Some(MemberScan {
                    side,
                    net,
                    network,
                    generated_number,
                    name: None,
                    last_anchor: None,
                    gathered: false,
                    terminals: BTreeSet::new(),
                    by_component: BTreeMap::new(),
                }),
                _ => None,
            };
            let pos = make_member(MemberPolarity::Positive, pair.positive, positive);
            let neg = make_member(MemberPolarity::Negative, pair.negative, negative);
            if pos.is_some() || neg.is_some() {
                self.active_pair = Some(PairScan { positive: pos, negative: neg });
            } else {
                self.cursor += 1;
            }
        }
        false
    }

    fn gather_one_anchor(&mut self, member: &mut MemberScan) {
        let anchor = self.resolver.network_anchors(member.network).and_then(|anchors| match &member.last_anchor {
            Some(last) => anchors.range((Excluded(last), Unbounded)).next(),
            None => anchors.first(),
        });
        if let Some(anchor) = anchor {
            if anchor.kind == AnchorKind::Terminal {
                member.terminals.insert((anchor.object, anchor.terminal.clone()));
                member.by_component.entry(anchor.object).or_default().insert(anchor.terminal.clone());
            }
            member.last_anchor = Some(anchor.clone());
        } else {
            member.gathered = true;
        }
    }

    /// Gather both active members' terminals first, then inspect each terminal in canonical order.
    fn step_pair(&mut self, project: &Project, pair: &crate::nets::Pair, pair_scan: &mut PairScan, screen: &mut Screen) -> bool {
        if let Some(pos) = pair_scan.positive.as_mut()
            && !pos.gathered
        {
            self.gather_one_anchor(pos);
            return false;
        }
        if let Some(neg) = pair_scan.negative.as_mut()
            && !neg.gathered
        {
            self.gather_one_anchor(neg);
            return false;
        }
        if let Some(pos) = pair_scan.positive.as_mut()
            && !pos.terminals.is_empty()
        {
            self.step_member_terminal(project, pair, pos, pair_scan.negative.as_mut(), screen);
            return false;
        }
        if let Some(neg) = pair_scan.negative.as_mut()
            && !neg.terminals.is_empty()
        {
            self.step_member_terminal(project, pair, neg, pair_scan.positive.as_mut(), screen);
            return false;
        }
        true
    }

    /// Extend one shared definition index or consume one canonical terminal for polarity and partner checks.
    fn step_member_terminal(
        &mut self,
        project: &Project,
        pair: &crate::nets::Pair,
        member: &mut MemberScan,
        mut other: Option<&mut MemberScan>,
        screen: &mut Screen,
    ) {
        let Some((component, terminal)) = member.terminals.first() else { return };
        let component = *component;
        let Some(part) = project.components.get(&component).filter(|part| part.definition.format() == crate::library::SYMBOL_FORMAT_V14) else {
            member.terminals.pop_first();
            return;
        };
        let def_pins = part.definition.pins();
        let pins = self.pins_by_definition.entry(std::sync::Arc::as_ptr(&part.definition) as usize).or_default();
        if let Some(pin) = def_pins.get(pins.scanned) {
            pins.raw.insert(pin.number.clone(), (pins.scanned, pin.partner_terminal_id.clone(), pin.role));
            if let Some(partner) = &pin.partner_terminal_id {
                *pins.incoming.entry(partner.clone()).or_default() += 1;
            }
            pins.scanned += 1;
            return;
        }
        if let Some(pin) = def_pins.get(pins.validated) {
            if let (Some(partner_id), Some(role)) = (&pin.partner_terminal_id, pin.role)
                && pin.alternates.is_empty()
                && partner_id != &pin.number
                && pins.incoming.get(partner_id).copied().unwrap_or(0) == 1
                && pins.incoming.get(&pin.number).copied().unwrap_or(0) == 1
                && let Some((partner_index, Some(back_partner), Some(partner_role))) = pins.raw.get(partner_id)
                && def_pins.get(*partner_index).is_some_and(|partner| partner.alternates.is_empty())
                && back_partner == &pin.number
                && *partner_role == role.opposite()
            {
                pins.valid.insert(pin.number.clone(), (pins.validated, partner_id.clone(), role));
            }
            pins.validated += 1;
            return;
        }
        // An unmarked, multifunction, or broken link cannot establish a physical mismatch. Discard
        // at most one such candidate per step, once per component and side, before choosing a witness.
        if let Some(candidates) = other.as_mut().and_then(|scan| scan.by_component.get_mut(&component))
            && candidates.first().is_some_and(|id| !pins.valid.contains_key(id))
        {
            candidates.pop_first();
            return;
        }
        let valid_entry = pins.valid.get(terminal).cloned();
        member.terminals.pop_first();
        let Some((pin_index, partner_id, declared)) = valid_entry else { return };
        let pin = &def_pins[pin_index];
        let part_id = part.id();

        // 1. Polarity swap check (severity governed by pair polarity_policy).
        if !member.side.matches_pin(declared) {
            let policy = pair.effective_polarity_policy();
            let severity = match policy {
                PolarityPolicy::Unspecified => "warning",
                PolarityPolicy::Required => "error",
                PolarityPolicy::InversionAllowed => "information",
            };
            let key = format!("polarity_swapped/{}/{}/{part_id}/{}", pair.id, member.side.as_str(), pin.number);
            let waived = if screen.watches() {
                let net_name = member.name.get_or_insert_with(|| self.resolver.active_name(project, member.network, member.generated_number)).clone();
                let circuit = || {
                    vec![
                        pair.id.to_string(),
                        member.side.as_str().to_owned(),
                        member.net.to_string(),
                        part_id.clone(),
                        pin.number.clone(),
                        partner_id.clone(),
                        declared.as_str().to_owned(),
                    ]
                };
                screen.covers(&key, None, circuit, || {
                    waivers::Finding::DifferentialPairPolarity(Self::polarity_finding(
                        pair,
                        member,
                        part,
                        pin,
                        declared,
                        net_name.clone(),
                        policy,
                        severity,
                    ))
                })
            } else {
                false
            };
            if waived {
                self.appearances.request(component, &pin.number, appearances::Target::Waived(screen.waived_len() - 1));
            } else {
                self.report.total_findings += 1;
                self.report.total_errors += usize::from(severity == "error");
                self.report.total_information += usize::from(severity == "information");
                if self.report.retained() == MAX_FINDINGS {
                    self.report.truncated = true;
                } else {
                    self.appearances.request(component, &pin.number, appearances::Target::Report(self.report.polarity_findings.len()));
                    let net_name =
                        member.name.get_or_insert_with(|| self.resolver.active_name(project, member.network, member.generated_number)).clone();
                    self.report.polarity_findings.push(Self::polarity_finding(pair, member, part, pin, declared, net_name, policy, severity));
                }
            }
        }

        // 2. Independent wrong fixed-function physical partner error under every policy.
        if let Some(other_member) = other
            && let Some(other_pins) = other_member.by_component.get(&component)
            && !other_pins.contains(&partner_id)
            && let Some(actual_partner) = other_pins.first().cloned()
        {
            let key = format!("wrong_physical_partner/{}/{}/{part_id}/{}", pair.id, member.side.as_str(), pin.number);
            let partner_pin = pins.raw.get(&partner_id).map(|&(idx, _, _)| &def_pins[idx]);
            let actual_pin = pins.raw.get(&actual_partner).map(|&(idx, _, _)| &def_pins[idx]);
            let waived = if screen.watches() {
                let net_name = member.name.get_or_insert_with(|| self.resolver.active_name(project, member.network, member.generated_number)).clone();
                let other_net_name = other_member
                    .name
                    .get_or_insert_with(|| self.resolver.active_name(project, other_member.network, other_member.generated_number))
                    .clone();
                let circuit = || {
                    vec![
                        pair.id.to_string(),
                        member.side.as_str().to_owned(),
                        member.net.to_string(),
                        other_member.net.to_string(),
                        part_id.clone(),
                        pin.number.clone(),
                        partner_id.clone(),
                        actual_partner.clone(),
                    ]
                };
                screen.covers(&key, None, circuit, || {
                    waivers::Finding::DifferentialPairPolarity(Self::wrong_partner_finding(
                        pair,
                        member,
                        other_member.side,
                        &other_net_name,
                        part,
                        pin,
                        declared,
                        &partner_id,
                        partner_pin,
                        &actual_partner,
                        actual_pin,
                        net_name.clone(),
                    ))
                })
            } else {
                false
            };
            if waived {
                self.appearances.request(component, &pin.number, appearances::Target::Waived(screen.waived_len() - 1));
            } else {
                self.report.total_findings += 1;
                self.report.total_errors += 1;
                if self.report.retained() == MAX_FINDINGS {
                    self.report.truncated = true;
                } else {
                    self.appearances.request(component, &pin.number, appearances::Target::Report(self.report.polarity_findings.len()));
                    let net_name =
                        member.name.get_or_insert_with(|| self.resolver.active_name(project, member.network, member.generated_number)).clone();
                    let other_net_name = other_member
                        .name
                        .get_or_insert_with(|| self.resolver.active_name(project, other_member.network, other_member.generated_number))
                        .clone();
                    self.report.polarity_findings.push(Self::wrong_partner_finding(
                        pair,
                        member,
                        other_member.side,
                        &other_net_name,
                        part,
                        pin,
                        declared,
                        &partner_id,
                        partner_pin,
                        &actual_partner,
                        actual_pin,
                        net_name,
                    ));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn polarity_finding(
        pair: &crate::nets::Pair,
        member: &MemberScan,
        part: &crate::PartInstance,
        pin: &crate::schematic::PinDefinition,
        declared: DifferentialPolarity,
        net_name: String,
        policy: PolarityPolicy,
        severity: &'static str,
    ) -> PolarityFinding {
        let net_polarity = member.side;
        let pin_polarity = MemberPolarity::from_pin(declared);
        let part_id = part.id();
        let part_reference = part.reference().to_owned();
        let pin_label = match &pin.name {
            Some(pin_name) => format!("{} ({pin_name})", pin.number),
            None => pin.number.clone(),
        };
        let suffix = match policy {
            PolarityPolicy::Unspecified => " (policy unspecified)",
            PolarityPolicy::Required => "",
            PolarityPolicy::InversionAllowed => ". The pair allows inversion",
        };
        let message = format!(
            "Differential pair {} polarity swapped: {} net {net_name} connects to {} pin {pin_label} of {part_reference}{suffix}.",
            pair.name,
            net_polarity.as_str(),
            pin_polarity.as_str(),
        );
        PolarityFinding {
            key: format!("polarity_swapped/{}/{}/{part_id}/{}", pair.id, net_polarity.as_str(), pin.number),
            rule: "polarity_swapped",
            severity,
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
                expected_partner_terminal: None,
                actual_partner_terminal: None,
            },
            appearances: Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn wrong_partner_finding(
        pair: &crate::nets::Pair,
        member: &MemberScan,
        other_side: MemberPolarity,
        other_net_name: &str,
        part: &crate::PartInstance,
        pin: &crate::schematic::PinDefinition,
        declared: DifferentialPolarity,
        partner_id: &str,
        partner_pin: Option<&crate::schematic::PinDefinition>,
        actual_partner: &str,
        actual_pin: Option<&crate::schematic::PinDefinition>,
        net_name: String,
    ) -> PolarityFinding {
        let net_polarity = member.side;
        let pin_polarity = MemberPolarity::from_pin(declared);
        let part_id = part.id();
        let part_reference = part.reference().to_owned();
        let fmt_pin = |id: &str, def: Option<&crate::schematic::PinDefinition>| match def.and_then(|p| p.name.as_deref()) {
            Some(pin_name) => format!("{id} ({pin_name})"),
            None => id.to_owned(),
        };
        let pin_label = fmt_pin(&pin.number, Some(pin));
        let partner_label = fmt_pin(partner_id, partner_pin);
        let actual_label = fmt_pin(actual_partner, actual_pin);
        let message = format!(
            "Differential pair {} wrong physical partner: {} net {net_name} connects to pin {pin_label} of {part_reference} (partner pin {partner_label}), while {} net {other_net_name} connects to pin {actual_label}.",
            pair.name,
            net_polarity.as_str(),
            other_side.as_str(),
        );
        PolarityFinding {
            key: format!("wrong_physical_partner/{}/{}/{part_id}/{}", pair.id, net_polarity.as_str(), pin.number),
            rule: "wrong_physical_partner",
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
                expected_partner_terminal: Some(partner_id.to_owned()),
                actual_partner_terminal: Some(actual_partner.to_owned()),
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
        screen: &mut Screen,
    ) {
        if !screen.watches() && self.report.retained() >= MAX_FINDINGS {
            self.report.total_findings += 1;
            self.report.total_errors += 1;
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
            let (present_net, present_net_name) = present(&mut self.resolver);
            let circuit = || {
                vec![
                    pair.id.to_string(),
                    missing_label.to_owned(),
                    missing_net.to_string(),
                    state_label.to_owned(),
                    present_net.map(|id| id.to_string()).unwrap_or_default(),
                    present_net_name.clone().unwrap_or_default(),
                ]
            };
            if screen.covers(&key, None, circuit, || waivers::Finding::DifferentialPair(build(key.clone(), (present_net, present_net_name.clone()))))
            {
                return;
            }
            self.report.push(build(key, (present_net, present_net_name)));
            return;
        }
        let present_val = present(&mut self.resolver);
        self.report.push(build(key, present_val));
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

/// Check every declared differential pair in canonical pair-ID order for missing members,
/// polarity swaps, and wrong fixed-function physical partners, leaving out findings `screen` covers.
/// Read-only: never mutates the project, promotes nets, or infers pairs from net-name suffixes.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let mut state = CheckState::new(project, revision);
    while !state.step(project, 1024, screen) {}
    state.into_report()
}
