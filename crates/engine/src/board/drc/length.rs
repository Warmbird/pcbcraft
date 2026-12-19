//! Authored minimum and maximum routed lengths of single nets, shared by the synchronous checker
//! and the resumable job.
//!
//! Each active or ambiguous net whose electrical intent sets a length limit is measured between
//! its two pads by [`crate::board::route_length::measure_two_pad_net_in`], the path measurement
//! that `pcb.measure_routes` reports and matching groups compare. Routed track and arc length is
//! compared; via barrels are reported beside it but not compared. A limit that cannot be checked
//! (a net with other than two pads, unrouted or ambiguous copper, an ambiguous net identity or a
//! net missing from the board) is reported as unchecked with the reason, never passed.

use super::{Findings, Kind, Point, Violation, mm};
use crate::{
    board::{
        clearance::BoardGeometry,
        power::voltage_drop::graph::BoardCopper,
        route_length::{MemberLength, measure_two_pad_net_in},
        view::BoardView,
    },
    nets::{NetAddress, State, intent::LengthKind},
};
use serde::Serialize;
use uuid::Uuid;

/// The record family that owns length limits, as `rules.kinds` names it.
const OWNER: &str = "electrical_intent";

/// The authored length limit a `net_length` or `net_length_unchecked` finding is about, with the
/// lengths that were measured.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LengthFinding {
    /// Which authored limit: its owner, kind and net.
    pub rule: LengthRule,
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

/// Report every authored length limit of the project's active and ambiguous nets that the routed
/// copper of this board breaks, or that cannot be checked. A board whose nets carry no limit does
/// no measurement work; otherwise the board copper is prepared once for every limited net. Nets
/// are visited in registry order and a net's minimum before its maximum, so the synchronous
/// check and the resumable job discover the findings in the same order. `geometry` places each
/// finding at the net's first pad.
pub(super) fn check_net_lengths(view: BoardView<'_>, geometry: &BoardGeometry, found: &mut Findings) {
    let project = view.project();
    let limited: Vec<(Uuid, Vec<(LengthKind, i64)>)> = project
        .net_registry
        .records
        .iter()
        .filter(|record| matches!(record.state, State::Active {} | State::Ambiguous { .. }))
        .map(|record| (record.id, record.authored_intent.length_limits().collect::<Vec<_>>()))
        .filter(|(_, limits)| !limits.is_empty())
        .collect();
    if limited.is_empty() {
        return;
    }
    let copper = BoardCopper::prepare(view);
    let counterparts = view.net_counterparts();
    let (id, scope) = (project.id(), project.net_scope());
    for (net, limits) in limited {
        let measured = measure_two_pad_net_in(project, view, copper.as_ref(), &counterparts, net);
        for (kind, limit_nm) in limits {
            let rule = LengthRule { owner: OWNER, kind, target: LengthTarget::Net { address: NetAddress { project: id, scope, net } } };
            if let Some(finding) = finding(geometry, &measured, net, rule, limit_nm) {
                found.push(finding);
            }
        }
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
        return Some(Violation {
            kind: Kind::NetLengthUnchecked,
            message: format!("The {role} length {} of net {name} was not checked ({}): {reason}", mm(limit_nm as f64), measured.status),
            at,
            items,
            clearance: None,
            nets: Vec::new(),
            length: Some(LengthFinding { rule, limit_nm, length_nm: None, with_vias_nm: None, deviation_nm: None }),
        });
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
        kind: Kind::NetLength,
        message: format!(
            "Net {name} is {} long, {} {side} its {role} of {}",
            mm(length_nm as f64),
            mm(deviation_nm.abs() as f64),
            mm(limit_nm as f64)
        ),
        at,
        items,
        clearance: None,
        nets: Vec::new(),
        length: Some(LengthFinding {
            rule,
            limit_nm,
            length_nm: Some(length_nm),
            with_vias_nm: measured.with_vias_nm,
            deviation_nm: Some(deviation_nm),
        }),
    })
}
