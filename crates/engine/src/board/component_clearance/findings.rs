//! 3D clearance and height results in the finding format shared with `pcb.check_design`.
//!
//! A row that fails or could not be checked carries the same `kind`, `message`, `at`, `items`,
//! `rule_id`, `rule_source` and `measure` fields as a board design check finding, beside its
//! 3D identities, outcome and `board/1` witness points. A clear row carries none of them.
//! The kinds stay outside [`crate::board::drc::Kind`]: `pcb.check_design` never reports them,
//! so they cannot be waived there.

use super::{
    ComponentClearanceRule, ComponentGeometry, ComponentIdentity, ContactRelation, HeightOutcome, PairOutcome, ReferenceIdentity,
    ReferenceSubjectIdentity, VerticalMode,
};
use crate::{
    board::{
        drc::{Measure, mm},
        rules::Source,
        view::BoardTarget,
    },
    schematic::Point,
};
use serde::Serialize;
use std::collections::BTreeMap;

const MAX_HEIGHT: &str = "max_height_nm";
const GEOMETRY_AVAILABILITY: &str = "geometry_availability";
/// The limit is in the report under `rule_id`, and its origin in `sources[rule_id]`.
const FROM_SOURCES: &str = "sources";
/// A built-in predicate rather than an authored dimension.
const IMPLICIT: &str = "implicit";

/// What a 3D finding is about. The serialized names are stable for MCP clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    /// Two component bodies are closer than the rule allows, touch or penetrate.
    ComponentClearance,
    /// Missing or unsupported geometry left a component pair unchecked.
    ComponentClearanceUnavailable,
    /// The board or a component body is too close to the mechanical reference.
    ReferenceClearance,
    /// Missing or unsupported geometry left a comparison with the reference unchecked.
    ReferenceClearanceUnavailable,
    /// A component body is taller than the limit above its mounting face.
    ComponentHeight,
    /// Missing or unsupported geometry left a component's height unchecked.
    ComponentHeightUnavailable,
}

/// The limit a clearance violation missed. Serialized on the finding as `rule_id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearanceLimit {
    /// Horizontal XY clearance, compared with `min_clearance_nm`.
    Horizontal,
    /// Vertical Z separation, compared with `vertical_gap_nm`.
    Vertical,
}

impl ClearanceLimit {
    /// The name of the rule parameter that holds this limit.
    pub const fn rule_id(self) -> &'static str {
        match self {
            Self::Horizontal => "min_clearance_nm",
            Self::Vertical => "vertical_gap_nm",
        }
    }
}

/// The fields a 3D result shares with a `pcb.check_design` finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub kind: FindingKind,
    /// Display text; read the other fields instead of parsing it.
    pub message: String,
    /// Representative point in board coordinates, whose Y axis points down. The `board/1`
    /// witness points on the same row have Y up.
    pub at: Point,
    /// What was compared, in the row's order: footprint IDs, the board UUID or the reference ID.
    pub items: Vec<String>,
    pub rule_id: &'static str,
    pub rule_source: &'static str,
    /// The compared value and the limit it missed, in nm; absent when nothing was measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measure: Option<Measure>,
}

/// One side of a comparison, as findings name and locate it.
pub(super) struct Party<'a> {
    item: String,
    label: &'a str,
    /// Where to show a finding about this side when nothing was measured.
    origin: Option<Point>,
    geometry: ComponentGeometry<'a>,
}

impl<'a> Party<'a> {
    pub(super) fn component(identity: &'a ComponentIdentity, geometry: ComponentGeometry<'a>) -> Self {
        Self { item: identity.footprint.clone(), label: component_label(identity), origin: Some(identity.origin), geometry }
    }

    pub(super) fn board(board: BoardTarget, geometry: ComponentGeometry<'a>) -> Self {
        Self { item: board.board.to_string(), label: "Board", origin: None, geometry }
    }

    pub(super) fn reference(reference: &'a ReferenceIdentity, geometry: ComponentGeometry<'a>) -> Self {
        Self { item: reference.id.clone(), label: reference.name.as_deref().unwrap_or(&reference.id), origin: None, geometry }
    }

    pub(super) fn subject(subject: &'a ReferenceSubjectIdentity, geometry: ComponentGeometry<'a>) -> Self {
        match subject {
            ReferenceSubjectIdentity::Board { board } => Self::board(*board, geometry),
            ReferenceSubjectIdentity::Component(identity) => Self::component(identity, geometry),
        }
    }

    /// Whether this side's geometry is what made the comparison `outcome`.
    fn caused(&self, outcome: &PairOutcome) -> bool {
        match self.geometry {
            ComponentGeometry::Missing(_) | ComponentGeometry::NoBody | ComponentGeometry::Bodies([]) => {
                matches!(outcome, PairOutcome::Missing { .. })
            }
            ComponentGeometry::Unsupported(_) => matches!(outcome, PairOutcome::Unsupported { .. }),
            ComponentGeometry::Bodies(_) => false,
        }
    }
}

/// The reference designator, or the footprint ID of a placement without one.
fn component_label(identity: &ComponentIdentity) -> &str {
    if identity.reference.is_empty() { &identity.footprint } else { &identity.reference }
}

/// Where each limit of `rule` came from, keyed by `rule_id`. Every 3D limit belongs to the
/// request; nothing is read from saved board rules.
pub(super) fn sources(rule: ComponentClearanceRule) -> BTreeMap<&'static str, Source> {
    let mut sources = BTreeMap::from([(ClearanceLimit::Horizontal.rule_id(), Source::Request)]);
    if matches!(rule.vertical, VerticalMode::Finite { .. }) {
        sources.insert(ClearanceLimit::Vertical.rule_id(), Source::Request);
    }
    if rule.max_height_nm.is_some() {
        sources.insert(MAX_HEIGHT, Source::Request);
    }
    sources
}

/// A measurement in whole nanometres.
fn measure(value: i64, limit: i64) -> Measure {
    Measure { value, limit, gap_limit: None, layer: None, crosses: false }
}

/// The board point midway between two `board/1` witness points.
fn between(first_nm: [i64; 3], second_nm: [i64; 3]) -> Point {
    Point { x_nm: first_nm[0].midpoint(second_nm[0]), y_nm: -first_nm[1].midpoint(second_nm[1]) }
}

/// Describe how a pair misses `limit`. `contact` is the measured contact, if any.
fn shortfall(
    (first, second): (&str, &str),
    contact: Option<&str>,
    limit: ClearanceLimit,
    vertical: VerticalMode,
    value: i64,
    required: i64,
) -> String {
    let (value, required) = (mm(value as f64), mm(required as f64));
    match (limit, contact, vertical) {
        (ClearanceLimit::Vertical, ..) => {
            format!("{first} and {second} overlap in plan view with a {value} vertical gap, below the {required} minimum")
        }
        (ClearanceLimit::Horizontal, Some(contact), VerticalMode::Infinite) => format!("{first} and {second} {contact} in plan view"),
        (ClearanceLimit::Horizontal, Some(contact), VerticalMode::Finite { .. }) => format!("{first} and {second} {contact}"),
        (ClearanceLimit::Horizontal, None, _) => {
            format!("{first} and {second} are {value} apart horizontally, below the {required} minimum")
        }
    }
}

/// Report one compared pair in the shared format, or `None` when it is clear.
/// `kinds` are the violation kind and the kind for a pair that could not be checked.
pub(super) fn pair_finding(
    kinds: (FindingKind, FindingKind),
    first: &Party<'_>,
    second: &Party<'_>,
    vertical: VerticalMode,
    outcome: &PairOutcome,
) -> Option<Finding> {
    let labels = (first.label, second.label);
    let items = vec![first.item.clone(), second.item.clone()];
    let violation = |limit: ClearanceLimit,
                     horizontal: i64,
                     gap: i64,
                     required: i64,
                     on_first: [i64; 3],
                     on_second: [i64; 3],
                     contact,
                     prefix,
                     unchecked: Option<&str>| {
        let unchecked = unchecked.map(|reason| format!("; some of their body pairs were not checked: {reason}")).unwrap_or_default();
        let value = match limit {
            ClearanceLimit::Horizontal => horizontal,
            ClearanceLimit::Vertical => gap,
        };
        Finding {
            kind: kinds.0,
            message: format!("{prefix}{}{unchecked}", shortfall(labels, contact, limit, vertical, value, required)),
            at: between(on_first, on_second),
            items: items.clone(),
            rule_id: limit.rule_id(),
            rule_source: FROM_SOURCES,
            measure: Some(measure(value, required)),
        }
    };
    Some(match outcome {
        PairOutcome::VerifiedClear { .. } | PairOutcome::ApproximateClear { .. } => return None,
        PairOutcome::Violation {
            relation,
            horizontal_distance_nm,
            vertical_gap_nm,
            limit,
            required_nm,
            on_first_nm,
            on_second_nm,
            unchecked_reason,
            ..
        } => {
            let contact = match relation {
                ContactRelation::Separated => None,
                ContactRelation::Touching => Some("touch"),
                ContactRelation::Penetrating => Some("overlap"),
            };
            violation(
                *limit,
                *horizontal_distance_nm,
                *vertical_gap_nm,
                *required_nm,
                *on_first_nm,
                *on_second_nm,
                contact,
                "",
                unchecked_reason.as_deref(),
            )
        }
        PairOutcome::ApproximateViolation {
            distance_nm,
            horizontal_distance_nm,
            vertical_gap_nm,
            limit,
            required_nm,
            on_first_nm,
            on_second_nm,
            unchecked_reason,
        } => {
            let contact = (*distance_nm == 0).then_some("touch or overlap");
            violation(
                *limit,
                *horizontal_distance_nm,
                *vertical_gap_nm,
                *required_nm,
                *on_first_nm,
                *on_second_nm,
                contact,
                "Mesh estimate: ",
                unchecked_reason.as_deref(),
            )
        }
        PairOutcome::Missing { reason } | PairOutcome::Unsupported { reason } => {
            // Point at the side that lacks geometry, then at whichever side has a placement.
            let lacking = if !first.caused(outcome) && second.caused(outcome) { [second, first] } else { [first, second] };
            Finding {
                kind: kinds.1,
                message: format!("Clearance between {} and {} was not checked: {reason}", labels.0, labels.1),
                at: lacking.iter().find_map(|party| party.origin).unwrap_or(Point { x_nm: 0, y_nm: 0 }),
                items,
                rule_id: GEOMETRY_AVAILABILITY,
                rule_source: IMPLICIT,
                measure: None,
            }
        }
    })
}

/// Report one component height in the shared format, or `None` when it is within the limit or
/// the component has no body.
pub(super) fn height_finding(identity: &ComponentIdentity, outcome: &HeightOutcome) -> Option<Finding> {
    let label = component_label(identity);
    let (kind, message, rule_id, rule_source, measure) = match outcome {
        HeightOutcome::WithinLimit { .. } | HeightOutcome::NoBody => return None,
        HeightOutcome::ExceedsLimit { height_nm, max_height_nm } => (
            FindingKind::ComponentHeight,
            format!("{label} is {} tall, above the {} maximum", mm(*height_nm as f64), mm(*max_height_nm as f64)),
            MAX_HEIGHT,
            FROM_SOURCES,
            Some(measure(i64::try_from(*height_nm).unwrap_or(i64::MAX), i64::try_from(*max_height_nm).unwrap_or(i64::MAX))),
        ),
        HeightOutcome::Missing { reason } | HeightOutcome::Unsupported { reason } => (
            FindingKind::ComponentHeightUnavailable,
            format!("The height of {label} was not checked: {reason}"),
            GEOMETRY_AVAILABILITY,
            IMPLICIT,
            None,
        ),
    };
    Some(Finding { kind, message, at: identity.origin, items: vec![identity.footprint.clone()], rule_id, rule_source, measure })
}

#[cfg(test)]
pub(crate) mod tests;
