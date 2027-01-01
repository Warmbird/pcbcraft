//! Authored minimum and maximum routed lengths of single nets, shared by the synchronous checker
//! and the resumable job.
//!
//! Each active or ambiguous net whose electrical intent sets a length limit is measured between
//! its two pads by [`crate::board::route_length::measure_two_pad_net_in`], the path measurement
//! that `pcb.measure_routes` reports and matching groups compare. Routed track and arc length is
//! compared; via barrels are reported beside it but not compared. A limit that cannot be checked
//! (a net with other than two pads, unrouted or ambiguous copper, an ambiguous net identity or a
//! net missing from the board) is reported as unchecked with the reason, never passed.

use super::{Findings, Kind, Point, Violation};
use crate::{
    board::{
        clearance::BoardGeometry,
        fill::Fill,
        power::voltage_drop::graph::{BoardCopper, BoardCopperIndex},
        route_length::{MemberLength, measure_two_pad_net_in},
        view::{BoardView, NetCounterparts},
    },
    nets::{NetAddress, intent::LengthKind},
};
use serde::Serialize;
use std::sync::Arc;
use uuid::Uuid;

/// The record family that owns length limits, as `rules.kinds` names it.
const OWNER: &str = "electrical_intent";
const BASIS: &str = "Two-pad track and swept arc centerlines, excluding via barrels";

/// The authored length limit a `net_length` or `net_length_unchecked` finding is about, with the
/// lengths that were measured.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LengthFinding {
    /// Which authored limit: its owner, kind and net.
    pub rule: LengthRule,
    /// Same compared path as `pcb.measure_routes`, not the whole-net copper total.
    pub basis: &'static str,
    /// Sum of crossed barrel heights, when known. Not part of `length_nm`.
    pub barrel_length_nm: Option<i64>,
    /// The authored limit.
    pub limit_nm: i64,
    /// Routed track and arc length between the net's two pads; `None` when unchecked.
    pub length_nm: Option<i64>,
    /// `length_nm` plus the via barrels the path crosses; `None` when unchecked or when a barrel's
    /// layer distance is unspecified in the stackup.
    pub with_vias_nm: Option<i64>,
    /// `length_nm` minus `limit_nm`: positive over a maximum, negative under a minimum; `None`
    /// when unchecked.
    pub deviation_nm: Option<i64>,
}

/// Identifies one authored length limit: the record family that owns it, its rule kind and the
/// net it is authored on. `target` has the form `electrical_intent.inspect` and
/// `electrical_intent.set` take, so a client can read or edit the limit directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LengthRule {
    /// Always `electrical_intent`.
    pub owner: &'static str,
    /// `min_length_nm` or `max_length_nm`.
    pub kind: LengthKind,
    /// The net the limit is authored on.
    pub target: LengthTarget,
}

/// The owner of a length limit. Only a net carries one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LengthTarget {
    /// One persistent net of the project's registry.
    Net {
        /// The net's project-qualified address.
        address: NetAddress,
    },
}

impl LengthRule {
    /// The editor shows only the message, not the structured finding.
    fn selector(self) -> String {
        let LengthTarget::Net { address } = self.target;
        format!("{}.{} on {}/{:?}:{}/{}", self.owner, self.kind.as_str(), address.project, address.scope.kind, address.scope.id, address.net)
    }
}

/// Shared per-board inputs built once when at least one net carries a length limit.
struct PreparedLengthInputs {
    copper: BoardCopperIndex,
    counterparts: NetCounterparts,
}

/// Resumable pass over every active or ambiguous net with an authored length limit, shared by
/// the synchronous checker and [`super::CheckJob`].
///
/// A board whose nets carry no length limit does no copper indexing or net-correspondence work
/// and finishes on the first step. Otherwise the lookup tables are built once and each step
/// measures at most `budget` limited nets in registry order (minimum before maximum), reusing
/// the caller's prepared [`BoardGeometry`] and captured zone fill.
pub(super) struct LengthCheck {
    limited: Vec<crate::board::rules::NetLengths>,
    next: usize,
    prepared: Option<PreparedLengthInputs>,
}

impl LengthCheck {
    /// Collect limited active and ambiguous nets in registry order and prepare shared lookup
    /// tables when at least one net has a length limit.
    pub(super) fn new(view: BoardView<'_>, geometry: &BoardGeometry, effective: &crate::board::rules::Effective) -> Self {
        let limited = effective.net_lengths.clone();
        let prepared = (!limited.is_empty())
            .then(|| PreparedLengthInputs { copper: BoardCopperIndex::new(view, geometry), counterparts: view.net_counterparts() });
        Self { limited, next: 0, prepared }
    }

    /// Limited nets this pass inspects, for progress reporting.
    pub(super) fn len(&self) -> usize {
        self.limited.len()
    }

    /// Limited nets already inspected, for progress reporting.
    pub(super) fn done(&self) -> usize {
        self.next.min(self.limited.len())
    }

    /// Measure at most `budget` limited nets using the caller's prepared `geometry` and captured
    /// zone `fill`, returning `true` once every limited net has been checked. A zero budget does
    /// no work. Findings and their order do not depend on the budget.
    pub(super) fn step(
        &mut self,
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        fill: Option<&Arc<Fill>>,
        budget: usize,
        found: &mut Findings,
    ) -> bool {
        if budget == 0 {
            return false;
        }
        if self.next >= self.limited.len() {
            return true;
        }
        let Some(prepared) = &self.prepared else {
            return true;
        };
        let project = view.project();
        let copper = BoardCopper::from_prepared(view, geometry, fill.cloned(), &prepared.copper);
        let end = self.next.saturating_add(budget).min(self.limited.len());
        for entry in &self.limited[self.next..end] {
            let address = entry.address;
            let measured = measure_two_pad_net_in(project, view, Ok(&copper), &prepared.counterparts, address.net);
            for &(kind, limit_nm) in &entry.limits {
                let rule = LengthRule { owner: OWNER, kind, target: LengthTarget::Net { address } };
                if let Some(finding) = finding(geometry, &measured, address.net, rule, limit_nm) {
                    found.push_for_net(finding, measured.name.as_deref());
                }
            }
        }
        self.next = end;
        self.next >= self.limited.len()
    }
}

/// Board-wide geometry refusal must also account for the specific limits not checked.
pub(super) fn unsupported(view: BoardView<'_>, effective: &crate::board::rules::Effective, reason: &str, found: &mut Findings) {
    let counterparts = (!effective.net_lengths.is_empty() && found.filter.as_ref().is_some_and(|filter| !filter.nets.is_empty()))
        .then(|| view.net_counterparts());
    let project = view.project();
    for entry in &effective.net_lengths {
        let net_name = counterparts.as_ref().and_then(|counterparts| {
            let target = crate::nets::ClassTarget::Persistent {
                project: entry.address.project,
                scope: entry.address.scope,
                net: entry.address.net,
            };
            crate::board::power::resolve_net_membership_using(project, &target, |index| counterparts.schematic_to_board(index))
                .ok()
                .and_then(|(membership, _)| view.net_membership_name(membership))
        });
        for &(kind, limit_nm) in &entry.limits {
            let rule = LengthRule { owner: OWNER, kind, target: LengthTarget::Net { address: entry.address } };
            let message = format!("Rule {} ({limit_nm} nm) was not checked (unsupported): {reason}. {BASIS}.", rule.selector());
            found.push_for_net(unchecked(rule, limit_nm, message, Point { x_nm: 0, y_nm: 0 }, Vec::new()), net_name.as_deref());
        }
    }
}

fn unchecked(rule: LengthRule, limit_nm: i64, message: String, at: Point, items: Vec<String>) -> Violation {
    Violation {
        origin: super::Origin::Standard,
        kind: Kind::NetLengthUnchecked,
        message,
        at,
        items,
        clearance: None,
        nets: Vec::new(),
        measure: None,
        length: Some(LengthFinding { rule, basis: BASIS, barrel_length_nm: None, limit_nm, length_nm: None, with_vias_nm: None, deviation_nm: None }),
    }
}

/// The finding for one limit of a measured net: `NetLength` when the measured length breaks it,
/// `NetLengthUnchecked` with the measurement's status and reasons when the net was not measured,
/// and nothing when the length meets it. Equal to the limit meets it. The items are the net's
/// two end pads, followed for a broken limit by the tracks, arcs and vias of the measured path.
fn finding(geometry: &BoardGeometry, measured: &MemberLength, net: Uuid, rule: LengthRule, limit_nm: i64) -> Option<Violation> {
    let name = measured.name.clone().unwrap_or_else(|| net.to_string());
    let mut items: Vec<String> = measured
        .pads
        .iter()
        .map(|pad| format!("{}:{}", pad["footprint"].as_str().unwrap_or_default(), pad["pad"].as_str().unwrap_or_default()))
        .collect();
    let at = items.first().and_then(|pad| geometry.items.iter().find(|item| &item.name == pad)).map_or(Point { x_nm: 0, y_nm: 0 }, |item| item.at);
    let role = match rule.kind {
        LengthKind::Minimum => "minimum",
        LengthKind::Maximum => "maximum",
    };
    let Some(length_nm) = measured.length_nm.filter(|_| measured.status == "measured") else {
        let reason = if measured.reasons.is_empty() { measured.status.to_owned() } else { measured.reasons.join("; ") };
        let message = format!(
            "The {role} length {limit_nm} nm of net {name} was not checked ({}): {reason}. {BASIS}. Rule: {}.",
            measured.status,
            rule.selector()
        );
        return Some(unchecked(rule, limit_nm, message, at, items));
    };
    let deviation_nm = length_nm - limit_nm;
    let (broken, side) = match rule.kind {
        LengthKind::Minimum => (deviation_nm < 0, "under"),
        LengthKind::Maximum => (deviation_nm > 0, "over"),
    };
    if !broken {
        return None;
    }
    items.extend(measured.objects.iter().map(Uuid::to_string));
    Some(Violation {
        origin: super::Origin::Standard,
        kind: Kind::NetLength,
        message: format!(
            "Net {name} is {length_nm} nm long, {} nm {side} its {role} of {limit_nm} nm. {BASIS}. Rule: {}.",
            deviation_nm.abs(),
            rule.selector()
        ),
        at,
        items,
        clearance: None,
        nets: Vec::new(),
        measure: Some(super::Measure::new(length_nm as f64, limit_nm)),
        length: Some(LengthFinding {
            rule,
            basis: BASIS,
            barrel_length_nm: measured.with_vias_nm.map(|total| total - length_nm),
            limit_nm,
            length_nm: Some(length_nm),
            with_vias_nm: measured.with_vias_nm,
            deviation_nm: Some(deviation_nm),
        }),
    })
}
