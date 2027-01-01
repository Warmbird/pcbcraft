//! Read-only 3D component clearance rule with scope filtering and vertical mode.
//!
//! Evaluates placed component bodies in the shared `board/1` frame under either:
//! - [`VerticalMode::Finite`]: components clear each other when separated horizontally by at least
//!   `min_clearance_nm` **or** vertically (in Z) by at least `vertical_gap_nm`, and never penetrate;
//! - [`VerticalMode::Infinite`]: vertical separation is ignored completely, requiring horizontal
//!   XY clearance of at least `min_clearance_nm`.
//!
//! Only construction-proven analytic geometry can produce [`PairOutcome::VerifiedClear`].
//! Tessellated STEP bodies produce [`PairOutcome::ApproximateClear`] or
//! [`PairOutcome::ApproximateViolation`], and missing or unsupported geometry is reported
//! explicitly rather than skipped or promoted to a verified pass.

use super::{
    model_pose::{
        ImportedBodyFault, PayloadFault, SelectedFootprintModel, embedded_payload, imported_model_to_footprint_transform, inspect_imported_bodies,
        model_to_footprint_transform, placement_world_pose, select_footprint_model,
    },
    setup::Side,
    view::{BoardTarget, BoardView},
    work::{Progress, Source},
};
use crate::{
    Command, CommandError, Param, ParamKind, Project, Session,
    library::{
        parts::{ModelRecord, Reference},
        sources::{Catalog, ModelAssetError},
    },
    schematic::Point,
};
use pcbcraft_geometry::{
    Body, BoundingBox, ErrorCode, Transform,
    distance::{self, Distance, Geometry, Measurement, Relation},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

/// Read-only command checking 3D clearance between scoped placed components.
pub const CHECK_COMPONENT_CLEARANCE: &str = "pcb.check_component_clearance";

/// Upper bound on distinct component pairs evaluated in one clearance check.
pub const MAX_PAIRS: usize = 65_536;

/// Bound the encoded report independently of the pair count. Live callers also check
/// the complete transport frame (revision, result wrapper and warnings included).
const MAX_REPORT_BYTES: usize = 16 << 20;

/// Count compact JSON as each row is built, without retaining another encoded copy.
struct ReportBudget(usize);

impl std::io::Write for ReportBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.checked_sub(bytes.len()).ok_or_else(|| std::io::Error::other("component clearance byte limit exceeded"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl ReportBudget {
    fn charge(&mut self, value: &impl Serialize) -> Result<(), CommandError> {
        serde_json::to_writer(self, value).map_err(|_| {
            CommandError::CapExceeded(
                "Component clearance exceeds the report byte limit. Narrow the first or second scope by group, area or side.".into(),
            )
        })
    }

    fn push<T: Serialize>(&mut self, rows: &mut Vec<T>, row: T) -> Result<(), CommandError> {
        if !rows.is_empty() {
            self.0 = self.0.saturating_sub(1); // array separator; the empty report accounts for the brackets
        }
        self.charge(&row)?;
        rows.push(row);
        Ok(())
    }
}

/// Discoverable through the ordinary engine catalog by GUI and MCP clients.
pub(crate) const COMMAND: Command = Command {
    id: CHECK_COMPONENT_CLEARANCE,
    title: "Check Component Clearance",
    summary: "Check 3D clearance between scoped placed components. Evaluates bound component models in board coordinates under finite vertical gap or infinite vertical mode, optionally checks scoped body height, and distinguishes verified analytic results from approximate mesh estimates, missing geometry and unsupported geometry.",
    params: &[
        crate::BOARD,
        Param {
            name: "min_clearance_nm",
            required: true,
            summary: "Minimum horizontal clearance between component bodies in nm",
            kind: ParamKind::RuleLength,
        },
        Param {
            name: "vertical_mode",
            required: false,
            summary: "Vertical mode: finite (default) or infinite",
            kind: ParamKind::ComponentClearanceVerticalMode,
        },
        Param {
            name: "vertical_gap_nm",
            required: false,
            summary: "Vertical Z separation that clears a pair in finite mode (defaults to min_clearance_nm)",
            kind: ParamKind::RuleLength,
        },
        Param {
            name: "max_height_nm",
            required: false,
            summary: "Optional maximum body height above the mounting face in nm for matched components",
            kind: ParamKind::RuleLength,
        },
        Param {
            name: "first",
            required: false,
            summary: "First component scope {group, area, side}; omitted matches all placements",
            kind: ParamKind::ComponentClearanceScope,
        },
        Param {
            name: "second",
            required: false,
            summary: "Optional second component scope {group, area, side}; omitted checks pairs within first",
            kind: ParamKind::ComponentClearanceScope,
        },
    ],
};

pub(crate) fn validate_vertical_mode(value: &Value) -> Result<(), &'static str> {
    match value.as_str() {
        Some("finite" | "infinite") => Ok(()),
        _ => Err("must be 'finite' or 'infinite'"),
    }
}

pub(crate) fn validate_scope(value: &Value) -> Result<(), &'static str> {
    let map = value.as_object().ok_or("must be an object with optional group, area and side")?;
    for (key, field) in map {
        match key.as_str() {
            "group" => ParamKind::ClassId.validate(field)?,
            "area" => super::height::validate_area(field)?,
            "side" => ParamKind::BoardSide.validate(field)?,
            _ => return Err("unknown component clearance scope field"),
        }
    }
    Ok(())
}

/// Optional selectors narrowing which placed components participate in a rule.
/// Omitted selectors impose no restriction; when combined, group, area and side must all match.
/// Areas test footprint origins inclusively, matching [`super::height::HeightRule`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ComponentScope {
    pub group: Option<Uuid>,
    pub area: Option<(Point, Point)>,
    pub side: Option<Side>,
}

/// How vertical (Z) separation affects component clearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VerticalMode {
    /// Two bodies clear vertically when their Z separation is at least `vertical_gap_nm`
    /// (and they do not penetrate when `vertical_gap_nm == 0`).
    Finite { vertical_gap_nm: i64 },
    /// Ignore Z separation completely (infinite vertical extrusion above and below each body).
    Infinite,
}

/// Rule parameters for a component-to-component 3D clearance check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComponentClearanceRule {
    pub min_clearance_nm: i64,
    pub vertical: VerticalMode,
    pub max_height_nm: Option<u64>,
    pub first: ComponentScope,
    pub second: Option<ComponentScope>,
}

/// Geometry supplied for one placed component in the `board/1` world frame.
#[derive(Clone, Copy, Debug)]
pub enum ComponentGeometry<'a> {
    /// Placed bodies in the `board/1` world frame. An empty slice is reported as `Missing`.
    Bodies(&'a [Body]),
    /// Package explicitly declares `no_body` (no physical body to collide with).
    NoBody,
    /// Missing binding, record, bytes, or undeclared board thickness for a bottom-side placement.
    Missing(&'a str),
    /// Hash mismatch, unreadable STEP, refused solid, unavailable kernel, or geometry error.
    Unsupported(&'a str),
}

/// Stable board-order identity of a checked component.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ComponentIdentity {
    pub board: BoardTarget,
    pub footprint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    pub reference: String,
    pub origin: Point,
    pub side: Side,
}

/// Serializable contact relation for analytic clearance violations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactRelation {
    Separated,
    Touching,
    Penetrating,
}

impl From<Relation> for ContactRelation {
    fn from(value: Relation) -> Self {
        match value {
            Relation::Separated => Self::Separated,
            Relation::Touching => Self::Touching,
            Relation::Penetrating => Self::Penetrating,
        }
    }
}

/// Classification bucket for summary counts in [`Report`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PairOutcomeKind {
    VerifiedClear,
    Violation,
    ApproximateClear,
    ApproximateViolation,
    Missing,
    Unsupported,
}

/// Deterministic clearance outcome for one ordered pair of scoped components.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PairOutcome {
    /// Both components have construction-proven analytic geometry and satisfy the rule.
    VerifiedClear { distance_nm: i64, horizontal_distance_nm: i64, vertical_gap_nm: i64, on_first_nm: [i64; 3], on_second_nm: [i64; 3] },
    /// Analytic geometry violates the required clearance or penetrates.
    Violation {
        relation: ContactRelation,
        distance_nm: i64,
        horizontal_distance_nm: i64,
        vertical_gap_nm: i64,
        required_nm: i64,
        on_first_nm: [i64; 3],
        on_second_nm: [i64; 3],
    },
    /// Mesh-estimated geometry passes the threshold; explicitly NOT a verified analytic pass.
    ApproximateClear { distance_nm: i64, horizontal_distance_nm: i64, vertical_gap_nm: i64, on_first_nm: [i64; 3], on_second_nm: [i64; 3] },
    /// Mesh-estimated geometry falls below the threshold; explicitly approximate.
    ApproximateViolation {
        distance_nm: i64,
        horizontal_distance_nm: i64,
        vertical_gap_nm: i64,
        required_nm: i64,
        on_first_nm: [i64; 3],
        on_second_nm: [i64; 3],
    },
    /// At least one component lacks usable geometry.
    Missing { reason: String },
    /// At least one component has unsupported or unreadable geometry.
    Unsupported { reason: String },
}

impl PairOutcome {
    pub const fn kind(&self) -> PairOutcomeKind {
        match self {
            Self::VerifiedClear { .. } => PairOutcomeKind::VerifiedClear,
            Self::Violation { .. } => PairOutcomeKind::Violation,
            Self::ApproximateClear { .. } => PairOutcomeKind::ApproximateClear,
            Self::ApproximateViolation { .. } => PairOutcomeKind::ApproximateViolation,
            Self::Missing { .. } => PairOutcomeKind::Missing,
            Self::Unsupported { .. } => PairOutcomeKind::Unsupported,
        }
    }
}

/// One deterministic pairwise component clearance result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ComponentClearanceFinding {
    pub first: ComponentIdentity,
    pub second: ComponentIdentity,
    #[serde(flatten)]
    pub outcome: PairOutcome,
}

/// Scoped body-height outcome measured above each component's mounting face.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum HeightOutcome {
    WithinLimit { height_nm: u64 },
    ExceedsLimit { height_nm: u64, max_height_nm: u64 },
    NoBody,
    Missing { reason: String },
    Unsupported { reason: String },
}

/// One deterministic scoped body-height result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ComponentHeightFinding {
    #[serde(flatten)]
    pub component: ComponentIdentity,
    #[serde(flatten)]
    pub outcome: HeightOutcome,
}

/// Complete, deterministic component clearance report for one board and rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub board: BoardTarget,
    pub min_clearance_nm: i64,
    pub vertical: VerticalMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_height_nm: Option<u64>,
    pub checked_pairs: usize,
    pub skipped_no_body_components: usize,
    pub counts: BTreeMap<PairOutcomeKind, usize>,
    pub findings: Vec<ComponentClearanceFinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height_checks: Option<Vec<ComponentHeightFinding>>,
}

impl Report {
    /// Engine/MCP command reply payload with revision and report.
    pub fn reply(&self, source: &Source) -> Value {
        json!({"revision": source.revision(), "component_clearance": self})
    }
}

/// Stable caller-supplied identity of a read-only mechanical reference (such as an enclosure).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReferenceIdentity {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Stable board-order identity of a subject checked against a read-only mechanical reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReferenceSubjectIdentity {
    Board { board: BoardTarget },
    Component(ComponentIdentity),
}

/// One deterministic clearance result between the board or a scoped component and a reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReferenceClearanceFinding {
    pub subject: ReferenceSubjectIdentity,
    pub reference: ReferenceIdentity,
    #[serde(flatten)]
    pub outcome: PairOutcome,
}

/// Complete, deterministic clearance report comparing the board solid and scoped components
/// against one read-only mechanical reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReferenceReport {
    pub board: BoardTarget,
    pub reference: ReferenceIdentity,
    pub min_clearance_nm: i64,
    pub vertical: VerticalMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_height_nm: Option<u64>,
    pub checked_pairs: usize,
    pub skipped_no_body_components: usize,
    pub counts: BTreeMap<PairOutcomeKind, usize>,
    pub findings: Vec<ReferenceClearanceFinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height_checks: Option<Vec<ComponentHeightFinding>>,
}

#[derive(Deserialize)]
struct AreaParam {
    min: Point,
    max: Point,
}

#[derive(Deserialize)]
struct ScopeParam {
    group: Option<Uuid>,
    area: Option<AreaParam>,
    side: Option<Side>,
}

impl ScopeParam {
    fn into_scope(self) -> ComponentScope {
        ComponentScope { group: self.group, area: self.area.map(|a| (a.min, a.max)), side: self.side }
    }
}

#[derive(Deserialize)]
struct Request {
    min_clearance_nm: i64,
    vertical_mode: Option<String>,
    vertical_gap_nm: Option<i64>,
    max_height_nm: Option<u64>,
    first: Option<ScopeParam>,
    second: Option<ScopeParam>,
}

fn parse_rule(params: &Value) -> Result<ComponentClearanceRule, CommandError> {
    let request = Request::deserialize(params).map_err(|err| CommandError::InvalidParams(err.to_string()))?;
    let vertical = match request.vertical_mode.as_deref().unwrap_or("finite") {
        "finite" => VerticalMode::Finite { vertical_gap_nm: request.vertical_gap_nm.unwrap_or(request.min_clearance_nm) },
        "infinite" => {
            if request.vertical_gap_nm.is_some() {
                return Err(CommandError::InvalidParams("vertical_gap_nm is only allowed when vertical_mode is finite".into()));
            }
            VerticalMode::Infinite
        }
        _ => return Err(CommandError::InvalidParams("vertical_mode must be 'finite' or 'infinite'".into())),
    };
    Ok(ComponentClearanceRule {
        min_clearance_nm: request.min_clearance_nm,
        vertical,
        max_height_nm: request.max_height_nm,
        first: request.first.map_or_else(ComponentScope::default, ScopeParam::into_scope),
        second: request.second.map(ScopeParam::into_scope),
    })
}

fn validate_scope_on_project(project: &Project, scope: ComponentScope, label: &str) -> Result<(), String> {
    if scope.group.is_some_and(|id| project.part_groups().get(id).is_none()) {
        return Err(format!("unknown component clearance {label} part group"));
    }
    if let Some((min, max)) = scope.area
        && (!crate::wire::valid_point(&min) || !crate::wire::valid_point(&max) || min.x_nm >= max.x_nm || min.y_nm >= max.y_nm)
    {
        return Err(format!("invalid component clearance {label} rectangle"));
    }
    Ok(())
}

fn validate_rule_on_project(project: &Project, rule: ComponentClearanceRule) -> Result<(), String> {
    if !(0..=crate::MAX_CENTER_NM).contains(&rule.min_clearance_nm) {
        return Err("min_clearance_nm must be from 0 to the board coordinate range".into());
    }
    if let VerticalMode::Finite { vertical_gap_nm } = rule.vertical
        && !(0..=crate::MAX_CENTER_NM).contains(&vertical_gap_nm)
    {
        return Err("vertical_gap_nm must be from 0 to the board coordinate range".into());
    }
    if let Some(max_height_nm) = rule.max_height_nm
        && max_height_nm > crate::MAX_CENTER_NM as u64
    {
        return Err("max_height_nm must be from 0 to the board coordinate range".into());
    }
    validate_scope_on_project(project, rule.first, "first")?;
    if let Some(second) = rule.second {
        validate_scope_on_project(project, second, "second")?;
    }
    Ok(())
}

fn scope_matches(project: &Project, scope: ComponentScope, component_id: Option<u64>, origin: Point, side: Side) -> bool {
    if scope.side.is_some_and(|required| required != side) {
        return false;
    }
    if scope.area.is_some_and(|(min, max)| !(min.x_nm..=max.x_nm).contains(&origin.x_nm) || !(min.y_nm..=max.y_nm).contains(&origin.y_nm)) {
        return false;
    }
    if let Some(group) = scope.group {
        let Some(component) = component_id else {
            return false;
        };
        if !project.part_group_memberships().groups_of(component).contains(&group) {
            return false;
        }
    }
    true
}

/// Ordered candidate components and canonical deduplicated pairs for a rule on `board`.
struct ScopedSelection {
    components: Vec<ComponentIdentity>,
    pairs: Vec<(usize, usize)>,
}

fn select_scoped(project: &Project, board: BoardView<'_>, rule: ComponentClearanceRule) -> Result<ScopedSelection, String> {
    validate_rule_on_project(project, rule)?;
    let mut components = Vec::new();
    let mut first_indices = Vec::new();
    let mut second_indices = Vec::new();
    for footprint in board.footprint_ids() {
        let placement = board.placement(&footprint).ok_or("unresolved component clearance placement")?;
        let side = if placement.bottom { Side::Back } else { Side::Front };
        let origin = Point { x_nm: placement.x_nm, y_nm: placement.y_nm };
        let owner = placement.schematic_owner();
        let in_first = scope_matches(project, rule.first, owner, origin, side);
        let in_second = rule.second.is_some_and(|scope| scope_matches(project, scope, owner, origin, side));
        if !in_first && !in_second {
            continue;
        }
        let idx = components.len();
        components.push(ComponentIdentity {
            board: board.target,
            footprint,
            component: owner.map(|id| format!("component-{id}")),
            reference: placement.reference_on(project).unwrap_or_default().to_owned(),
            origin,
            side,
        });
        if in_first {
            first_indices.push(idx);
        }
        if in_second {
            second_indices.push(idx);
        }
    }

    let mut seen = BTreeSet::new();
    let mut pairs = Vec::new();
    match rule.second {
        None => {
            for (pos, &a) in first_indices.iter().enumerate() {
                for &b in &first_indices[pos + 1..] {
                    if pairs.len() >= MAX_PAIRS {
                        return Err(format!("component clearance pair limit ({MAX_PAIRS}) exceeded"));
                    }
                    pairs.push((a, b));
                }
            }
        }
        Some(_) => {
            for &a in &first_indices {
                for &b in &second_indices {
                    if a == b {
                        continue;
                    }
                    let pair = if a < b { (a, b) } else { (b, a) };
                    if seen.insert(pair) {
                        if pairs.len() >= MAX_PAIRS {
                            return Err(format!("component clearance pair limit ({MAX_PAIRS}) exceeded"));
                        }
                        pairs.push(pair);
                    }
                }
            }
            pairs.sort_unstable();
        }
    }
    Ok(ScopedSelection { components, pairs })
}

enum OwnedGeometry {
    Bodies(Vec<Body>),
    NoBody,
    Missing(String),
    Unsupported(String),
}

impl OwnedGeometry {
    fn as_ref(&self) -> ComponentGeometry<'_> {
        match self {
            Self::Bodies(bodies) => ComponentGeometry::Bodies(bodies),
            Self::NoBody => ComponentGeometry::NoBody,
            Self::Missing(reason) => ComponentGeometry::Missing(reason),
            Self::Unsupported(reason) => ComponentGeometry::Unsupported(reason),
        }
    }
}

fn horizontal_distance_sq(m: Measurement) -> i128 {
    let dx = i128::from(m.on_subject_nm[0]) - i128::from(m.on_reference_nm[0]);
    let dy = i128::from(m.on_subject_nm[1]) - i128::from(m.on_reference_nm[1]);
    dx * dx + dy * dy
}

fn euclidean_distance_nm(a: [i64; 3], b: [i64; 3]) -> i64 {
    let dx = (a[0] as f64) - (b[0] as f64);
    let dy = (a[1] as f64) - (b[1] as f64);
    let dz = (a[2] as f64) - (b[2] as f64);
    (dx * dx + dy * dy + dz * dz).sqrt().round() as i64
}

fn horizontal_clear_analytic(m: Measurement, rel: Relation, min_clearance_nm: i64) -> bool {
    if min_clearance_nm == 0 {
        return rel != Relation::Penetrating;
    }
    let min = i128::from(min_clearance_nm);
    rel == Relation::Separated && horizontal_distance_sq(m) >= min * min
}

fn vertical_clear_analytic(a: &BoundingBox, b: &BoundingBox, v_gap: i64, vertical_gap_nm: i64) -> bool {
    let z_disjoint_or_touching = a.max_nm[2] <= b.min_nm[2] || b.max_nm[2] <= a.min_nm[2];
    if vertical_gap_nm > 0 { v_gap >= vertical_gap_nm } else { z_disjoint_or_touching }
}

fn evaluate_body_pair(a: &Body, b: &Body, rule: ComponentClearanceRule) -> PairOutcome {
    let horiz = match distance::horizontal_minimum(Geometry::Placed(a), Geometry::Placed(b)) {
        Ok(d) => d,
        Err(err) => return PairOutcome::Unsupported { reason: err.to_string() },
    };
    let (bbox_a, bbox_b) = match (a.bounding_box(), b.bounding_box()) {
        (Ok(ba), Ok(bb)) => (ba, bb),
        (Err(err), _) | (_, Err(err)) => return PairOutcome::Unsupported { reason: err.to_string() },
    };
    let v_gap = distance::vertical_gap_nm(&bbox_a, &bbox_b);

    match rule.vertical {
        VerticalMode::Infinite => match horiz {
            Distance::Analytic(m, rel) => {
                if horizontal_clear_analytic(m, rel, rule.min_clearance_nm) {
                    PairOutcome::VerifiedClear {
                        distance_nm: m.distance_nm,
                        horizontal_distance_nm: m.distance_nm,
                        vertical_gap_nm: v_gap,
                        on_first_nm: m.on_subject_nm,
                        on_second_nm: m.on_reference_nm,
                    }
                } else {
                    PairOutcome::Violation {
                        relation: rel.into(),
                        distance_nm: m.distance_nm,
                        horizontal_distance_nm: m.distance_nm,
                        vertical_gap_nm: v_gap,
                        required_nm: rule.min_clearance_nm,
                        on_first_nm: m.on_subject_nm,
                        on_second_nm: m.on_reference_nm,
                    }
                }
            }
            Distance::Approximate(m) => {
                if m.distance_nm >= rule.min_clearance_nm && m.distance_nm > 0 {
                    PairOutcome::ApproximateClear {
                        distance_nm: m.distance_nm,
                        horizontal_distance_nm: m.distance_nm,
                        vertical_gap_nm: v_gap,
                        on_first_nm: m.on_subject_nm,
                        on_second_nm: m.on_reference_nm,
                    }
                } else {
                    PairOutcome::ApproximateViolation {
                        distance_nm: m.distance_nm,
                        horizontal_distance_nm: m.distance_nm,
                        vertical_gap_nm: v_gap,
                        required_nm: rule.min_clearance_nm,
                        on_first_nm: m.on_subject_nm,
                        on_second_nm: m.on_reference_nm,
                    }
                }
            }
            Distance::Missing => PairOutcome::Missing { reason: "missing body geometry".into() },
            Distance::Unsupported => PairOutcome::Unsupported { reason: "unsupported body geometry".into() },
        },
        VerticalMode::Finite { vertical_gap_nm } => {
            let full = match distance::minimum(Geometry::Placed(a), Geometry::Placed(b)) {
                Ok(d) => d,
                Err(err) => return PairOutcome::Unsupported { reason: err.to_string() },
            };
            match (full, horiz) {
                (Distance::Analytic(m3d, rel3d), Distance::Analytic(mh, relh)) => {
                    let h_clear = horizontal_clear_analytic(mh, relh, rule.min_clearance_nm);
                    let v_clear = vertical_clear_analytic(&bbox_a, &bbox_b, v_gap, vertical_gap_nm);
                    if h_clear || v_clear {
                        PairOutcome::VerifiedClear {
                            distance_nm: m3d.distance_nm,
                            horizontal_distance_nm: mh.distance_nm,
                            vertical_gap_nm: v_gap,
                            on_first_nm: m3d.on_subject_nm,
                            on_second_nm: m3d.on_reference_nm,
                        }
                    } else {
                        let z_disjoint_or_touching = bbox_a.max_nm[2] <= bbox_b.min_nm[2] || bbox_b.max_nm[2] <= bbox_a.min_nm[2];
                        let required_nm = if mh.distance_nm == 0 && relh == Relation::Penetrating && z_disjoint_or_touching {
                            vertical_gap_nm
                        } else {
                            rule.min_clearance_nm
                        };
                        PairOutcome::Violation {
                            relation: rel3d.into(),
                            distance_nm: m3d.distance_nm,
                            horizontal_distance_nm: mh.distance_nm,
                            vertical_gap_nm: v_gap,
                            required_nm,
                            on_first_nm: m3d.on_subject_nm,
                            on_second_nm: m3d.on_reference_nm,
                        }
                    }
                }
                (Distance::Approximate(m3d), Distance::Approximate(mh))
                | (Distance::Approximate(m3d), Distance::Analytic(mh, _))
                | (Distance::Analytic(m3d, _), Distance::Approximate(mh)) => {
                    if m3d.distance_nm == 0 {
                        return PairOutcome::ApproximateViolation {
                            distance_nm: 0,
                            horizontal_distance_nm: mh.distance_nm,
                            vertical_gap_nm: v_gap,
                            required_nm: rule.min_clearance_nm,
                            on_first_nm: m3d.on_subject_nm,
                            on_second_nm: m3d.on_reference_nm,
                        };
                    }
                    let h_clear = mh.distance_nm >= rule.min_clearance_nm && mh.distance_nm > 0;
                    let v_clear = if vertical_gap_nm > 0 { v_gap >= vertical_gap_nm } else { v_gap > 0 };
                    if h_clear || v_clear {
                        return PairOutcome::ApproximateClear {
                            distance_nm: m3d.distance_nm,
                            horizontal_distance_nm: mh.distance_nm,
                            vertical_gap_nm: v_gap,
                            on_first_nm: m3d.on_subject_nm,
                            on_second_nm: m3d.on_reference_nm,
                        };
                    }
                    // For non-convex or hollow tessellated bodies (e.g. enclosures with floor + walls,
                    // or overhanging components), evaluate horizontal clearance only between feature
                    // pairs within the finite vertical band so vertically clear features do not mask
                    // horizontal clearance.
                    match distance::horizontal_clearance_within_vertical_gap(
                        Geometry::Placed(a),
                        Geometry::Placed(b),
                        rule.min_clearance_nm,
                        vertical_gap_nm,
                    ) {
                        Ok(None) => PairOutcome::ApproximateClear {
                            distance_nm: m3d.distance_nm,
                            horizontal_distance_nm: mh.distance_nm,
                            vertical_gap_nm: v_gap,
                            on_first_nm: m3d.on_subject_nm,
                            on_second_nm: m3d.on_reference_nm,
                        },
                        Ok(Some(Distance::Approximate(mhb) | Distance::Analytic(mhb, _))) => {
                            let band_h_clear = mhb.distance_nm >= rule.min_clearance_nm && mhb.distance_nm > 0;
                            if band_h_clear {
                                PairOutcome::ApproximateClear {
                                    distance_nm: m3d.distance_nm,
                                    horizontal_distance_nm: mhb.distance_nm,
                                    vertical_gap_nm: v_gap,
                                    on_first_nm: m3d.on_subject_nm,
                                    on_second_nm: m3d.on_reference_nm,
                                }
                            } else {
                                let local_v_gap = mhb.on_subject_nm[2].abs_diff(mhb.on_reference_nm[2]).min(i64::MAX as u64) as i64;
                                let local_3d = euclidean_distance_nm(mhb.on_subject_nm, mhb.on_reference_nm);
                                let z_disjoint_or_touching = bbox_a.max_nm[2] <= bbox_b.min_nm[2] || bbox_b.max_nm[2] <= bbox_a.min_nm[2];
                                let required_nm = if mhb.distance_nm == 0 && (z_disjoint_or_touching || local_v_gap > 0) {
                                    vertical_gap_nm
                                } else {
                                    rule.min_clearance_nm
                                };
                                PairOutcome::ApproximateViolation {
                                    distance_nm: local_3d,
                                    horizontal_distance_nm: mhb.distance_nm,
                                    vertical_gap_nm: local_v_gap,
                                    required_nm,
                                    on_first_nm: mhb.on_subject_nm,
                                    on_second_nm: mhb.on_reference_nm,
                                }
                            }
                        }
                        Ok(Some(Distance::Missing)) => PairOutcome::Missing { reason: "missing body geometry".into() },
                        Ok(Some(Distance::Unsupported)) => PairOutcome::Unsupported { reason: "unsupported body geometry".into() },
                        Err(err) => PairOutcome::Unsupported { reason: err.to_string() },
                    }
                }
                (Distance::Missing, _) | (_, Distance::Missing) => PairOutcome::Missing { reason: "missing body geometry".into() },
                (Distance::Unsupported, _) | (_, Distance::Unsupported) => PairOutcome::Unsupported { reason: "unsupported body geometry".into() },
            }
        }
    }
}

/// Severity ordering for aggregating sub-body pairs of two multi-body components.
/// Smaller key = worse outcome (wins over better outcomes).
fn outcome_rank(outcome: &PairOutcome) -> (u8, i64, u8) {
    match outcome {
        PairOutcome::Missing { .. } => (0, 0, 0),
        PairOutcome::Unsupported { .. } => (1, 0, 0),
        PairOutcome::Violation { relation, distance_nm, .. } => {
            let rel_rank = match relation {
                ContactRelation::Penetrating => 0,
                ContactRelation::Touching => 1,
                ContactRelation::Separated => 2,
            };
            (2, *distance_nm, rel_rank)
        }
        PairOutcome::ApproximateViolation { distance_nm, .. } => (3, *distance_nm, 0),
        PairOutcome::ApproximateClear { distance_nm, .. } => (4, *distance_nm, 0),
        PairOutcome::VerifiedClear { distance_nm, .. } => (5, *distance_nm, 0),
    }
}

fn evaluate_component_pair(
    first_id: &ComponentIdentity,
    first_geom: ComponentGeometry<'_>,
    second_id: &ComponentIdentity,
    second_geom: ComponentGeometry<'_>,
    rule: ComponentClearanceRule,
) -> Option<PairOutcome> {
    evaluate_labeled_pair(&first_id.footprint, first_geom, &second_id.footprint, second_geom, rule, true, true)
}

fn evaluate_component_height(
    identity: &ComponentIdentity,
    geom: ComponentGeometry<'_>,
    max_height_nm: u64,
    declared_thickness_nm: Option<i64>,
) -> HeightOutcome {
    match geom {
        ComponentGeometry::NoBody => HeightOutcome::NoBody,
        ComponentGeometry::Missing(reason) => HeightOutcome::Missing { reason: reason.to_owned() },
        ComponentGeometry::Unsupported(reason) => HeightOutcome::Unsupported { reason: reason.to_owned() },
        ComponentGeometry::Bodies([]) => HeightOutcome::Missing { reason: "no solid geometry".into() },
        ComponentGeometry::Bodies(bodies) => {
            let bottom_surface_z = match (identity.side, declared_thickness_nm) {
                (Side::Front, _) => 0_i128,
                (Side::Back, Some(thickness)) => -i128::from(thickness),
                (Side::Back, None) => {
                    return HeightOutcome::Missing {
                        reason: "declare the finished board thickness in Board Setup to measure bottom-side height".into(),
                    };
                }
            };
            let mut height_nm = 0_u64;
            for body in bodies {
                let bbox = match body.bounding_box() {
                    Ok(b) => b,
                    Err(err) => return HeightOutcome::Unsupported { reason: err.to_string() },
                };
                let extent = match identity.side {
                    Side::Front => i128::from(bbox.max_nm[2]).max(0) as u64,
                    Side::Back => (bottom_surface_z - i128::from(bbox.min_nm[2])).max(0) as u64,
                };
                height_nm = height_nm.max(extent);
            }
            if height_nm > max_height_nm {
                HeightOutcome::ExceedsLimit { height_nm, max_height_nm }
            } else {
                HeightOutcome::WithinLimit { height_nm }
            }
        }
    }
}

fn check_cancellation(canceled: Option<&AtomicBool>) -> Result<(), CommandError> {
    if canceled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(CommandError::Unavailable("Component clearance check canceled.".into()));
    }
    Ok(())
}

fn build_heights(
    components: &[ComponentIdentity],
    geometries: &[ComponentGeometry<'_>],
    max_height_nm: Option<u64>,
    declared_thickness_nm: Option<i64>,
    canceled: Option<&AtomicBool>,
    budget: &mut ReportBudget,
) -> Result<Option<Vec<ComponentHeightFinding>>, CommandError> {
    let Some(limit) = max_height_nm else { return Ok(None) };
    let mut heights = Vec::new();
    for (identity, &geom) in components.iter().zip(geometries) {
        check_cancellation(canceled)?;
        let outcome = evaluate_component_height(identity, geom, limit, declared_thickness_nm);
        budget.push(&mut heights, ComponentHeightFinding { component: identity.clone(), outcome })?;
    }
    Ok(Some(heights))
}

fn build_report(
    board: BoardView<'_>,
    rule: ComponentClearanceRule,
    selection: &ScopedSelection,
    geometries: &[ComponentGeometry<'_>],
    declared_thickness_nm: Option<i64>,
    canceled: Option<&AtomicBool>,
    mut budget: ReportBudget,
) -> Result<Report, CommandError> {
    let mut findings = Vec::new();
    let mut counts = BTreeMap::new();
    let skipped_no_body_components = geometries.iter().filter(|g| matches!(g, ComponentGeometry::NoBody)).count();

    for &(i, j) in &selection.pairs {
        check_cancellation(canceled)?;
        let first = &selection.components[i];
        let second = &selection.components[j];
        let Some(outcome) = evaluate_component_pair(first, geometries[i], second, geometries[j], rule) else {
            continue;
        };
        *counts.entry(outcome.kind()).or_default() += 1;
        budget.push(&mut findings, ComponentClearanceFinding { first: first.clone(), second: second.clone(), outcome })?;
    }

    let height_checks = build_heights(&selection.components, geometries, rule.max_height_nm, declared_thickness_nm, canceled, &mut budget)?;
    let mut report = Report {
        board: board.target,
        min_clearance_nm: rule.min_clearance_nm,
        vertical: rule.vertical,
        max_height_nm: rule.max_height_nm,
        checked_pairs: findings.len(),
        skipped_no_body_components,
        counts,
        findings: Vec::new(),
        height_checks: rule.max_height_nm.map(|_| Vec::new()),
    };
    budget.charge(&report)?;
    report.findings = findings;
    report.height_checks = height_checks;
    Ok(report)
}

fn evaluate_labeled_pair(
    first_label: &str,
    first_geom: ComponentGeometry<'_>,
    second_label: &str,
    second_geom: ComponentGeometry<'_>,
    rule: ComponentClearanceRule,
    skip_first_no_body: bool,
    skip_second_no_body: bool,
) -> Option<PairOutcome> {
    if (skip_first_no_body && matches!(first_geom, ComponentGeometry::NoBody))
        || (skip_second_no_body && matches!(second_geom, ComponentGeometry::NoBody))
    {
        return None;
    }

    let missing_reason = |label: &str, geom: ComponentGeometry<'_>| match geom {
        ComponentGeometry::Missing(r) => Some(format!("{label}: {r}")),
        ComponentGeometry::Bodies([]) | ComponentGeometry::NoBody => Some(format!("{label}: no solid geometry")),
        ComponentGeometry::Bodies(_) | ComponentGeometry::Unsupported(_) => None,
    };
    let unsupported_reason = |label: &str, geom: ComponentGeometry<'_>| match geom {
        ComponentGeometry::Unsupported(r) => Some(format!("{label}: {r}")),
        _ => None,
    };

    // Missing takes precedence over Unsupported, matching geometry::distance.
    match (missing_reason(first_label, first_geom), missing_reason(second_label, second_geom)) {
        (Some(a), Some(b)) => return Some(PairOutcome::Missing { reason: format!("{a}; {b}") }),
        (Some(r), None) | (None, Some(r)) => return Some(PairOutcome::Missing { reason: r }),
        (None, None) => {}
    }
    match (unsupported_reason(first_label, first_geom), unsupported_reason(second_label, second_geom)) {
        (Some(a), Some(b)) => return Some(PairOutcome::Unsupported { reason: format!("{a}; {b}") }),
        (Some(r), None) | (None, Some(r)) => return Some(PairOutcome::Unsupported { reason: r }),
        (None, None) => {}
    }

    let (ComponentGeometry::Bodies(bodies_a), ComponentGeometry::Bodies(bodies_b)) = (first_geom, second_geom) else {
        return None;
    };

    let mut worst: Option<PairOutcome> = None;
    let mut any_approximate = false;
    for a in bodies_a {
        for b in bodies_b {
            let candidate = evaluate_body_pair(a, b, rule);
            if matches!(candidate, PairOutcome::ApproximateClear { .. } | PairOutcome::ApproximateViolation { .. }) {
                any_approximate = true;
            }
            let replace = match &worst {
                None => true,
                Some(current) => outcome_rank(&candidate) < outcome_rank(current),
            };
            if replace {
                worst = Some(candidate);
            }
        }
    }
    let mut result = worst?;
    if any_approximate && let PairOutcome::VerifiedClear { distance_nm, horizontal_distance_nm, vertical_gap_nm, on_first_nm, on_second_nm } = result
    {
        result = PairOutcome::ApproximateClear { distance_nm, horizontal_distance_nm, vertical_gap_nm, on_first_nm, on_second_nm };
    }
    Some(result)
}

fn select_reference_components(project: &Project, board: BoardView<'_>, rule: ComponentClearanceRule) -> Result<Vec<ComponentIdentity>, String> {
    validate_rule_on_project(project, rule)?;
    let mut components = Vec::new();
    for footprint in board.footprint_ids() {
        let placement = board.placement(&footprint).ok_or("unresolved component clearance placement")?;
        let side = if placement.bottom { Side::Back } else { Side::Front };
        let origin = Point { x_nm: placement.x_nm, y_nm: placement.y_nm };
        let owner = placement.schematic_owner();
        let in_first = scope_matches(project, rule.first, owner, origin, side);
        let in_second = rule.second.is_some_and(|scope| scope_matches(project, scope, owner, origin, side));
        if !in_first && !in_second {
            continue;
        }
        if 1 + components.len() >= MAX_PAIRS {
            return Err(format!("component clearance pair limit ({MAX_PAIRS}) exceeded"));
        }
        components.push(ComponentIdentity {
            board: board.target,
            footprint,
            component: owner.map(|id| format!("component-{id}")),
            reference: placement.reference_on(project).unwrap_or_default().to_owned(),
            origin,
            side,
        });
    }
    Ok(components)
}

fn build_reference_report<'a>(
    board: BoardTarget,
    rule: ComponentClearanceRule,
    (reference, reference_geometry): (ReferenceIdentity, ComponentGeometry<'a>),
    board_geometry: ComponentGeometry<'a>,
    components: &[ComponentIdentity],
    geometries: &[ComponentGeometry<'a>],
    declared_thickness_nm: Option<i64>,
) -> Result<ReferenceReport, CommandError> {
    let mut budget = ReportBudget(MAX_REPORT_BYTES);
    let mut findings = Vec::new();
    let mut counts = BTreeMap::new();
    let skipped_no_body_components = geometries.iter().filter(|g| matches!(g, ComponentGeometry::NoBody)).count();

    if let Some(outcome) = evaluate_labeled_pair("board", board_geometry, &reference.id, reference_geometry, rule, false, false) {
        *counts.entry(outcome.kind()).or_default() += 1;
        budget.push(
            &mut findings,
            ReferenceClearanceFinding { subject: ReferenceSubjectIdentity::Board { board }, reference: reference.clone(), outcome },
        )?;
    }

    for (identity, &geom) in components.iter().zip(geometries.iter()) {
        let Some(outcome) = evaluate_labeled_pair(&identity.footprint, geom, &reference.id, reference_geometry, rule, true, false) else {
            continue;
        };
        *counts.entry(outcome.kind()).or_default() += 1;
        budget.push(
            &mut findings,
            ReferenceClearanceFinding { subject: ReferenceSubjectIdentity::Component(identity.clone()), reference: reference.clone(), outcome },
        )?;
    }

    let height_checks = build_heights(components, geometries, rule.max_height_nm, declared_thickness_nm, None, &mut budget)?;
    let mut report = ReferenceReport {
        board,
        reference,
        min_clearance_nm: rule.min_clearance_nm,
        vertical: rule.vertical,
        max_height_nm: rule.max_height_nm,
        checked_pairs: findings.len(),
        skipped_no_body_components,
        counts,
        findings: Vec::new(),
        height_checks: rule.max_height_nm.map(|_| Vec::new()),
    };
    budget.charge(&report)?;
    report.findings = findings;
    report.height_checks = height_checks;
    Ok(report)
}

impl BoardView<'_> {
    /// Check one component clearance rule in deterministic board order using caller-supplied
    /// world-frame component geometry. The resolver is called once per matched component,
    /// receiving the board target and footprint ID (never a mutable designator).
    pub fn check_component_clearance<'a>(
        self,
        rule: ComponentClearanceRule,
        mut geometry: impl FnMut(BoardTarget, &str) -> ComponentGeometry<'a>,
    ) -> Result<Report, String> {
        let project = self.project();
        let board = project.board_view(self.target).ok_or("unknown component clearance board")?;
        let selection = select_scoped(project, board, rule)?;
        let declared_thickness_nm = project.board.setup.as_ref().and_then(|setup| setup.stackup().finished_thickness_nm);
        let geometries: Vec<ComponentGeometry<'a>> = selection.components.iter().map(|c| geometry(board.target, &c.footprint)).collect();
        build_report(board, rule, &selection, &geometries, declared_thickness_nm, None, ReportBudget(MAX_REPORT_BYTES)).map_err(|err| err.to_string())
    }

    /// Check the board solid and scoped components against one read-only mechanical reference
    /// in deterministic order (board first, then matched components in board order).
    pub fn check_reference_clearance<'a>(
        self,
        rule: ComponentClearanceRule,
        reference: ReferenceIdentity,
        reference_geometry: ComponentGeometry<'a>,
        board_geometry: ComponentGeometry<'a>,
        mut component_geometry: impl FnMut(BoardTarget, &str) -> ComponentGeometry<'a>,
    ) -> Result<ReferenceReport, String> {
        if reference.id.trim().is_empty() {
            return Err("reference identity id must not be empty".into());
        }
        let project = self.project();
        let board = project.board_view(self.target).ok_or("unknown component clearance board")?;
        let components = select_reference_components(project, board, rule)?;
        let declared_thickness_nm = project.board.setup.as_ref().and_then(|setup| setup.stackup().finished_thickness_nm);
        let geometries: Vec<ComponentGeometry<'a>> = components.iter().map(|c| component_geometry(board.target, &c.footprint)).collect();
        build_reference_report(board.target, rule, (reference, reference_geometry), board_geometry, &components, &geometries, declared_thickness_nm)
            .map_err(|err| err.to_string())
    }
}

/// Captured source of a STEP model asset for one scoped component.
#[derive(Clone)]
enum AssetSource {
    Embedded(Arc<[u8]>),
    Linked(Arc<[u8]>),
    Library(Arc<ModelRecord>),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AssetKey {
    library_ref: Option<Reference>,
    sha256: String,
    size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct VerifiedBytesKey {
    sha256: String,
    size_bytes: u64,
}

#[derive(Clone)]
struct CapturedBodySource {
    key: AssetKey,
    source: AssetSource,
    world_pose: Transform,
}

#[derive(Clone)]
enum CapturedGeometry {
    NoBody,
    Missing(String),
    Unsupported(String),
    Models(Vec<CapturedBodySource>),
}

enum AssetLoadError {
    Missing(String),
    Unsupported(String),
}

fn read_exact_step_bodies(bytes: &[u8]) -> Result<Vec<Body>, AssetLoadError> {
    let read = match pcbcraft_geometry::read_step(bytes) {
        Ok(read) => read,
        Err(err) if err.code() == ErrorCode::KernelUnavailable => {
            return Err(AssetLoadError::Unsupported("geometry kernel is unavailable in this build".into()));
        }
        Err(err) => return Err(AssetLoadError::Unsupported(err.to_string())),
    };
    if !read.refused.is_empty() {
        let refused: Vec<String> = read.refused.iter().map(|item| format!("#{} ({}: {})", item.entity, item.code, item.message)).collect();
        return Err(AssetLoadError::Unsupported(format!("the STEP reader refused {}", refused.join(", "))));
    }
    if read.bodies.is_empty() || read.placements.is_empty() {
        return Err(AssetLoadError::Unsupported("the STEP file contains no solid".into()));
    }
    read.placed_bodies().map_err(|err| AssetLoadError::Unsupported(err.to_string()))
}

fn capture_component_geometry(board: BoardView<'_>, catalog: &Catalog, footprint_id: &str, declared_thickness_nm: Option<i64>) -> CapturedGeometry {
    let project = board.project();
    let Some(footprint) = board.placement(footprint_id) else {
        return CapturedGeometry::Missing("placement is no longer on the board".into());
    };
    let position = Point { x_nm: footprint.x_nm, y_nm: footprint.y_nm };
    let world_pose_for = |local: &Transform, kicad_rotation: bool| -> Result<Transform, String> {
        match declared_thickness_nm {
            Some(thickness) => Ok(placement_world_pose(position, footprint.rotation, footprint.bottom, thickness, local, kicad_rotation)),
            None if !footprint.bottom => Ok(placement_world_pose(position, footprint.rotation, false, 0, local, kicad_rotation)),
            None => Err("declare the finished board thickness in Board Setup to compute the bottom-side world pose".into()),
        }
    };

    // Clearance checks the base placement, not an assembly variant. Inspect imported bodies
    // separately below so non-STEP faults are reported too.
    match select_footprint_model(project, footprint, Some(catalog), false, None) {
        SelectedFootprintModel::NoBody => CapturedGeometry::NoBody,
        SelectedFootprintModel::Unbound | SelectedFootprintModel::Imported { .. } => {
            let Some(fp_def) = project.board.definition_for(footprint) else {
                return CapturedGeometry::Missing("no 3D model is bound to this placement".into());
            };
            let (bodies, faults, _) = inspect_imported_bodies(project, fp_def);
            let missing: Vec<&str> = faults
                .iter()
                .filter_map(|fault| match fault {
                    ImportedBodyFault::Missing(reason) => Some(reason.as_str()),
                    ImportedBodyFault::Unsupported(_) => None,
                })
                .collect();
            if !missing.is_empty() {
                return CapturedGeometry::Missing(missing.join("; "));
            }
            let unsupported: Vec<&str> = faults
                .iter()
                .filter_map(|fault| match fault {
                    ImportedBodyFault::Unsupported(reason) => Some(reason.as_str()),
                    ImportedBodyFault::Missing(_) => None,
                })
                .collect();
            if !unsupported.is_empty() {
                return CapturedGeometry::Unsupported(unsupported.join("; "));
            }
            if bodies.is_empty() {
                return CapturedGeometry::Missing("no 3D model is bound to this placement".into());
            }
            let mut sources = Vec::with_capacity(bodies.len());
            for item in bodies {
                let local = imported_model_to_footprint_transform(item.alignment.as_ref(), item.body.scale_ppm);
                let world_pose = match world_pose_for(&local, true) {
                    Ok(pose) => pose,
                    Err(reason) => return CapturedGeometry::Missing(reason),
                };
                let key = AssetKey { library_ref: None, sha256: item.record.geometry.sha256.clone(), size_bytes: item.record.geometry.size_bytes };
                let source = if item.embedded { AssetSource::Embedded(item.bytes.clone()) } else { AssetSource::Linked(item.bytes.clone()) };
                sources.push(CapturedBodySource { key, source, world_pose });
            }
            CapturedGeometry::Models(sources)
        }
        SelectedFootprintModel::RecordMissing { reason, .. } => CapturedGeometry::Missing(reason),
        SelectedFootprintModel::Native { record, alignment, embedded, .. } => {
            let local = model_to_footprint_transform(alignment.as_ref(), record.source_frame.as_ref());
            let world_pose = match world_pose_for(&local, false) {
                Ok(pose) => pose,
                Err(reason) => return CapturedGeometry::Missing(reason),
            };
            let source = if embedded {
                match embedded_payload(project, &record) {
                    Ok(bytes) => AssetSource::Embedded(bytes.clone()),
                    Err((PayloadFault::GeometryUnavailable, reason)) => return CapturedGeometry::Missing(reason),
                    Err((PayloadFault::HashMismatch, reason)) => return CapturedGeometry::Unsupported(reason),
                }
            } else {
                AssetSource::Library(record.clone())
            };
            let key = AssetKey {
                library_ref: (!embedded).then(|| record.reference()),
                sha256: record.geometry.sha256.clone(),
                size_bytes: record.geometry.size_bytes,
            };
            CapturedGeometry::Models(vec![CapturedBodySource { key, source, world_pose }])
        }
    }
}

fn resolve_geometries(
    board: BoardView<'_>,
    components: &[ComponentIdentity],
    catalog: &Catalog,
    declared_thickness_nm: Option<i64>,
    canceled: Option<&AtomicBool>,
) -> Result<Vec<OwnedGeometry>, CommandError> {
    // Bound diagnostic storage before it can multiply across reused footprint definitions.
    let mut diagnostics = ReportBudget(MAX_REPORT_BYTES);
    let mut captured = Vec::new();
    for component in components {
        check_cancellation(canceled)?;
        let geometry = capture_component_geometry(board, catalog, &component.footprint, declared_thickness_nm);
        if let CapturedGeometry::Missing(reason) | CapturedGeometry::Unsupported(reason) = &geometry {
            diagnostics.charge(reason)?;
        }
        captured.push(geometry);
    }

    // Resolve each distinct library/project asset lookup at most once, and parse each distinct
    // verified STEP payload at most once.
    let mut loaded_assets: BTreeMap<AssetKey, Result<VerifiedBytesKey, AssetLoadError>> = BTreeMap::new();
    let mut parsed_bodies: BTreeMap<VerifiedBytesKey, Result<Vec<Body>, AssetLoadError>> = BTreeMap::new();
    for item in &captured {
        let CapturedGeometry::Models(models) = item else { continue };
        for model in models {
            check_cancellation(canceled)?;
            if loaded_assets.contains_key(&model.key) {
                continue;
            }
            let bytes_key = VerifiedBytesKey { sha256: model.key.sha256.clone(), size_bytes: model.key.size_bytes };
            let loaded = match &model.source {
                AssetSource::Embedded(bytes) | AssetSource::Linked(bytes) => {
                    parsed_bodies.entry(bytes_key.clone()).or_insert_with(|| read_exact_step_bodies(bytes));
                    Ok(bytes_key)
                }
                AssetSource::Library(record) => match catalog.verified_model_asset(record) {
                    Ok(bytes) => {
                        parsed_bodies.entry(bytes_key.clone()).or_insert_with(|| read_exact_step_bodies(&bytes));
                        Ok(bytes_key)
                    }
                    Err(ModelAssetError::Missing(reason)) => Err(AssetLoadError::Missing(reason)),
                    Err(ModelAssetError::Mismatch(reason)) => Err(AssetLoadError::Unsupported(reason)),
                },
            };
            loaded_assets.insert(model.key.clone(), loaded);
        }
    }

    // Transform loaded bodies into the board/1 world frame for each scoped component.
    let mut resolved: Vec<OwnedGeometry> = Vec::with_capacity(captured.len());
    for item in captured {
        check_cancellation(canceled)?;
        let owned = match item {
            CapturedGeometry::NoBody => OwnedGeometry::NoBody,
            CapturedGeometry::Missing(reason) => OwnedGeometry::Missing(reason),
            CapturedGeometry::Unsupported(reason) => OwnedGeometry::Unsupported(reason),
            CapturedGeometry::Models(models) => {
                let mut placed = Vec::new();
                let mut missing: Option<String> = None;
                let mut unsupported: Option<String> = None;
                for model in models {
                    let body_result = match loaded_assets.get(&model.key) {
                        Some(Ok(bytes_key)) => parsed_bodies.get(bytes_key),
                        Some(Err(AssetLoadError::Missing(reason))) => {
                            missing.get_or_insert_with(|| reason.clone());
                            continue;
                        }
                        Some(Err(AssetLoadError::Unsupported(reason))) => {
                            unsupported.get_or_insert_with(|| reason.clone());
                            continue;
                        }
                        None => {
                            missing.get_or_insert_with(|| "model asset was not loaded".into());
                            continue;
                        }
                    };
                    match body_result {
                        Some(Ok(bodies)) if missing.is_none() && unsupported.is_none() => {
                            for body in bodies {
                                match body.transformed(&model.world_pose) {
                                    Ok(moved) => placed.push(moved),
                                    Err(err) => {
                                        unsupported.get_or_insert_with(|| err.to_string());
                                        break;
                                    }
                                }
                            }
                        }
                        Some(Ok(_)) => {}
                        Some(Err(AssetLoadError::Missing(reason))) => {
                            missing.get_or_insert_with(|| reason.clone());
                        }
                        Some(Err(AssetLoadError::Unsupported(reason))) => {
                            unsupported.get_or_insert_with(|| reason.clone());
                        }
                        None => {
                            missing.get_or_insert_with(|| "model asset was not loaded".into());
                        }
                    }
                }
                if let Some(reason) = missing {
                    diagnostics.charge(&reason)?;
                    OwnedGeometry::Missing(reason)
                } else if let Some(reason) = unsupported {
                    diagnostics.charge(&reason)?;
                    OwnedGeometry::Unsupported(reason)
                } else {
                    OwnedGeometry::Bodies(placed)
                }
            }
        };
        resolved.push(owned);
    }

    Ok(resolved)
}

/// A captured, read-only component clearance job. Only its host publishes the report.
/// STEP reading, hashing, pose transformation and 3D distance evaluation run in [`Job::step`],
/// off the desktop editor thread.
pub struct Job {
    source: Source,
    catalog: Arc<Catalog>,
    rule: ComponentClearanceRule,
    declared_thickness_nm: Option<i64>,
    report: Option<Result<Report, CommandError>>,
    done: bool,
    canceled: Arc<AtomicBool>,
}

impl Job {
    /// Immutable publication authority checked by every job host.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Coarse progress reported to the job host.
    pub fn progress(&self) -> Progress {
        Progress { stage: "Checking component clearance", completed: usize::from(self.done), total: 1 }
    }

    /// Cooperative cancellation flag sampled between model reads and between pair checks.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.canceled)
    }

    /// Read bound STEP models, place them in board coordinates, evaluate clearance and mark done.
    pub fn step(&mut self) -> bool {
        if self.done {
            return true;
        }
        self.report = Some(self.run(ReportBudget(MAX_REPORT_BYTES)));
        self.done = true;
        true
    }

    fn run(&self, budget: ReportBudget) -> Result<Report, CommandError> {
        let canceled = Some(self.canceled.as_ref());
        check_cancellation(canceled)?;
        let project = &self.source.snapshot;
        let board = project.board_view(self.source.target()).ok_or_else(|| CommandError::NotFound("Unknown board.".into()))?;
        let selection = select_scoped(project, board, self.rule).map_err(CommandError::InvalidParams)?;
        let resolved = resolve_geometries(board, &selection.components, &self.catalog, self.declared_thickness_nm, canceled)?;
        let refs: Vec<ComponentGeometry<'_>> = resolved.iter().map(OwnedGeometry::as_ref).collect();
        build_report(board, self.rule, &selection, &refs, self.declared_thickness_nm, canceled, budget)
    }

    /// Take the complete report or refusal once; a canceled or unfinished job returns `None`.
    pub fn take_report(&mut self) -> Option<Result<Report, CommandError>> {
        if self.canceled.load(Ordering::Acquire) || !self.done {
            return None;
        }
        self.report.take()
    }
}

impl Session {
    /// Capture a component clearance check for a background worker. Nothing is read from disk
    /// or passed to the STEP kernel here; [`Job::step`] runs all I/O and geometry work.
    pub fn component_clearance_job(&self, params: &Value) -> Result<Job, CommandError> {
        self.authorize_command(CHECK_COMPONENT_CLEARANCE)?;
        self.refuse_stale(CHECK_COMPONENT_CLEARANCE, params)?;
        self.validate_project_command(CHECK_COMPONENT_CLEARANCE, params)?;
        let rule = parse_rule(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        let target = snapshot.resolve_board(params["board"].as_str())?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board.".into()))?;
        let effective = view.effective_rules();
        validate_rule_on_project(&snapshot, rule).map_err(CommandError::InvalidParams)?;
        let declared_thickness_nm = snapshot.board.setup.as_ref().and_then(|setup| setup.stackup().finished_thickness_nm);
        Ok(Job {
            source: Source {
                fill_authority: snapshot.fill_authority(),
                fill_slot_stamp: None,
                snapshot,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target,
                effective,
            },
            catalog: self.libraries.clone(),
            rule,
            declared_thickness_nm,
            report: None,
            done: false,
            canceled: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Drain [`Self::component_clearance_job`] for headless execution.
    pub(crate) fn component_clearance_check(&self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.component_clearance_job(params)?;
        while !job.step() {}
        let report = job.take_report().ok_or_else(|| CommandError::Unavailable("Component clearance check canceled.".into()))??;
        Ok(report.reply(job.source()))
    }

    /// Check the board solid and scoped bound component models against one read-only placed
    /// mechanical reference (such as an enclosure) in board coordinates, without editing the
    /// project. Resolves bound STEP models via the session's library catalog and caches each
    /// distinct STEP asset at most once.
    pub fn check_reference_clearance(
        &self,
        board: Option<&str>,
        rule: ComponentClearanceRule,
        reference: ReferenceIdentity,
        reference_geometry: ComponentGeometry<'_>,
        board_geometry: ComponentGeometry<'_>,
    ) -> Result<ReferenceReport, CommandError> {
        self.authorize_command(CHECK_COMPONENT_CLEARANCE)?;
        if reference.id.trim().is_empty() {
            return Err(CommandError::InvalidParams("reference identity id must not be empty".into()));
        }
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        let target = snapshot.resolve_board(board)?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board.".into()))?;
        let components = select_reference_components(&snapshot, view, rule).map_err(CommandError::InvalidParams)?;
        let declared_thickness_nm = snapshot.board.setup.as_ref().and_then(|setup| setup.stackup().finished_thickness_nm);
        let resolved = resolve_geometries(view, &components, self.libraries(), declared_thickness_nm, None)?;
        let refs: Vec<ComponentGeometry<'_>> = resolved.iter().map(OwnedGeometry::as_ref).collect();
        build_reference_report(view.target, rule, (reference, reference_geometry), board_geometry, &components, &refs, declared_thickness_nm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        SET_FOOTPRINT_TRANSFORM,
        board::track::tests::{routed_fixture, view},
        part_groups,
    };
    use pcbcraft_geometry::{HAS_STEP_KERNEL, write_step};

    const MM: i64 = 1_000_000;

    fn cuboid(name: &str, origin_nm: [i64; 3], size_nm: [i64; 3]) -> Body {
        Body::cuboid(name, origin_nm, size_nm).unwrap()
    }

    #[test]
    fn repeated_missing_diagnostics_and_heights_share_one_report_budget() {
        let session = routed_fixture();
        let board = view(&session);
        let rule = parse_rule(&json!({"min_clearance_nm":1,"max_height_nm":2})).unwrap();
        let selection = select_scoped(board.project(), board, rule).unwrap();
        let reason = "missing \"parts\\body.step\"\n".repeat(64);
        let geometries = vec![ComponentGeometry::Missing(&reason); selection.components.len()];
        let build = |limit| build_report(board, rule, &selection, &geometries, None, None, ReportBudget(limit));
        let report = build(MAX_REPORT_BYTES).unwrap();
        assert_eq!(report.checked_pairs, 3);
        assert_eq!(report.height_checks.as_ref().unwrap().len(), 3);
        let full = serde_json::to_vec(&report).unwrap().len();
        assert_eq!(build(full).unwrap(), report);
        let one_pair = serde_json::to_vec(&report.findings[0]).unwrap().len();
        let pairs_only = serde_json::to_vec(&report.findings).unwrap().len();
        for limit in [one_pair, pairs_only, full - 1] {
            let err = build(limit).unwrap_err();
            assert!(matches!(err, CommandError::CapExceeded(message) if message.contains("Narrow")));
        }
        let job = session.component_clearance_job(&json!({"min_clearance_nm":1})).unwrap();
        assert!(matches!(job.run(ReportBudget(32)), Err(CommandError::CapExceeded(_))));
    }

    #[test]
    fn broad_scope_against_singleton_defers_indexed_placement_lookups() {
        use crate::{PLACE_FOOTPRINT, PLACE_RESISTOR, board::PLACEMENT_LOOKUP_PROBES};

        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        for i in 0..64 {
            let x = (i % 8) * 5_000_000;
            let y = (i / 8) * 5_000_000;
            session.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":y,"expected_revision":session.revision()})).unwrap();
            let symbol = session.project().unwrap().symbols().last().unwrap().id();
            session
                .apply(
                    PLACE_FOOTPRINT,
                    &json!({"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":1,
                "x_nm":x,"y_nm":y,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let board = view(&session);
        PLACEMENT_LOOKUP_PROBES.set(0);
        for id in board.footprint_ids() {
            assert!(board.placement(&id).is_some());
        }
        let one_pass = PLACEMENT_LOOKUP_PROBES.get();
        assert!((64..=64 * 7).contains(&one_pass));
        let params = json!({"min_clearance_nm":1,"second":{"area":{"min":{"x_nm":0,"y_nm":0},"max":{"x_nm":1000,"y_nm":1000}}}});
        PLACEMENT_LOOKUP_PROBES.set(0);
        let mut job = session.component_clearance_job(&params).unwrap();
        assert_eq!(PLACEMENT_LOOKUP_PROBES.get(), 0, "the editor only captures snapshot authority");
        assert!(job.step());
        assert_eq!(job.take_report().unwrap().unwrap().checked_pairs, 63);
        assert_eq!(PLACEMENT_LOOKUP_PROBES.get(), 2 * one_pass, "one indexed pass for selection and one for model lookup");
    }

    #[test]
    fn analytic_clearance_covers_gap_touching_penetration_and_vertical_modes() {
        let session = routed_fixture();
        let board = view(&session);
        let ids: Vec<String> = board.footprint_ids().take(2).collect();
        assert_eq!(ids.len(), 2);

        let base = vec![cuboid("a", [0, 0, 0], [MM, MM, MM])];
        let gap_half_mm = vec![cuboid("b", [1_500_000, 0, 0], [MM, MM, MM])];
        let touching = vec![cuboid("b", [MM, 0, 0], [MM, MM, MM])];
        let penetrating = vec![cuboid("b", [500_000, 0, 0], [MM, MM, MM])];
        let stacked_1mm_gap = vec![cuboid("b", [0, 0, 2 * MM], [MM, MM, MM])];

        // 0.5 mm gap passes at 0.5 mm required and fails at 0.6 mm required.
        let rule_half = ComponentClearanceRule {
            min_clearance_nm: 500_000,
            vertical: VerticalMode::Finite { vertical_gap_nm: 1_000_000 },
            max_height_nm: None,
            first: ComponentScope::default(),
            second: None,
        };
        let check_pair = |rule, b: &[Body]| {
            board
                .check_component_clearance(rule, |_, id| {
                    if id == ids[0] {
                        ComponentGeometry::Bodies(&base)
                    } else if id == ids[1] {
                        ComponentGeometry::Bodies(b)
                    } else {
                        ComponentGeometry::NoBody
                    }
                })
                .unwrap()
        };

        let clear = check_pair(rule_half, &gap_half_mm);
        assert_eq!(clear.checked_pairs, 1);
        assert_eq!(clear.skipped_no_body_components, 1);
        assert_eq!(clear.counts.get(&PairOutcomeKind::VerifiedClear), Some(&1));
        assert!(matches!(
            clear.findings[0].outcome,
            PairOutcome::VerifiedClear { distance_nm: 500_000, horizontal_distance_nm: 500_000, vertical_gap_nm: 0, .. }
        ));
        assert_eq!(clear.findings[0].first.footprint, ids[0]);
        assert_eq!(clear.findings[0].second.footprint, ids[1]);

        // Deterministic repetition.
        assert_eq!(check_pair(rule_half, &gap_half_mm), clear);

        let tighter = ComponentClearanceRule { min_clearance_nm: 600_000, ..rule_half };
        let gap_fail = check_pair(tighter, &gap_half_mm);
        assert!(matches!(
            gap_fail.findings[0].outcome,
            PairOutcome::Violation { relation: ContactRelation::Separated, distance_nm: 500_000, required_nm: 600_000, .. }
        ));

        // Touching fails for positive clearance, passes for zero clearance; penetrating fails even for zero clearance.
        let touch_fail = check_pair(rule_half, &touching);
        assert!(matches!(
            touch_fail.findings[0].outcome,
            PairOutcome::Violation { relation: ContactRelation::Touching, distance_nm: 0, required_nm: 500_000, .. }
        ));
        let zero_rule = ComponentClearanceRule {
            min_clearance_nm: 0,
            vertical: VerticalMode::Finite { vertical_gap_nm: 0 },
            max_height_nm: None,
            first: ComponentScope::default(),
            second: None,
        };
        assert!(matches!(check_pair(zero_rule, &touching).findings[0].outcome, PairOutcome::VerifiedClear { distance_nm: 0, .. }));
        assert!(matches!(
            check_pair(zero_rule, &penetrating).findings[0].outcome,
            PairOutcome::Violation { relation: ContactRelation::Penetrating, distance_nm: 0, .. }
        ));

        // Finite vertical gap vs infinite vertical check on stacked bodies (1 mm vertical gap, 0 horizontal gap).
        let finite_pass = check_pair(rule_half, &stacked_1mm_gap);
        assert!(matches!(
            finite_pass.findings[0].outcome,
            PairOutcome::VerifiedClear { distance_nm: 1_000_000, horizontal_distance_nm: 0, vertical_gap_nm: 1_000_000, .. }
        ));
        let finite_fail =
            check_pair(ComponentClearanceRule { vertical: VerticalMode::Finite { vertical_gap_nm: 1_500_000 }, ..rule_half }, &stacked_1mm_gap);
        assert!(matches!(
            finite_fail.findings[0].outcome,
            PairOutcome::Violation {
                relation: ContactRelation::Separated,
                distance_nm: 1_000_000,
                horizontal_distance_nm: 0,
                vertical_gap_nm: 1_000_000,
                required_nm: 1_500_000,
                ..
            }
        ));
        let infinite_fail = check_pair(ComponentClearanceRule { vertical: VerticalMode::Infinite, ..rule_half }, &stacked_1mm_gap);
        assert!(matches!(
            infinite_fail.findings[0].outcome,
            PairOutcome::Violation {
                relation: ContactRelation::Penetrating,
                distance_nm: 0,
                horizontal_distance_nm: 0,
                vertical_gap_nm: 1_000_000,
                required_nm: 500_000,
                ..
            }
        ));
    }

    #[test]
    fn scoped_height_and_clearance_filter_by_group_area_and_side() {
        let mut session = routed_fixture();
        let board_id = view(&session).target.board;
        let ids: Vec<String> = view(&session).footprint_ids().collect();
        let first_component = view(&session).placement(&ids[0]).unwrap().schematic_owner().map(|c| format!("component-{c}")).unwrap();
        session.apply(part_groups::CREATE, &json!({"name":"Tall","expected_revision":session.revision()})).unwrap();
        let group = session.project().unwrap().part_groups().groups[0].id;
        session
            .apply(part_groups::SET_GROUPS, &json!({"part_instance":first_component,"groups":[group],"expected_revision":session.revision()}))
            .unwrap();
        // Move ids[2] to the back side.
        session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"board":board_id,"footprint":ids[2],"x_nm":20_000_000,"y_nm":20_000_000,"rotation":0,"side":"back","expected_revision":session.revision()}),
            )
            .unwrap();

        let board = view(&session);
        let thickness = session.project().unwrap().board.setup.as_ref().and_then(|s| s.stackup().finished_thickness_nm).unwrap_or(1_600_000);
        let tall_top = vec![cuboid("tall", [0, 0, 0], [MM, MM, 3 * MM])];
        let short_top = vec![cuboid("short", [2 * MM, 0, 0], [MM, MM, MM])];
        let back_body = vec![cuboid("back", [20 * MM, -20 * MM, -thickness - 2 * MM], [MM, MM, 2 * MM])];
        let lookup = |id: &str| {
            if id == ids[0] {
                ComponentGeometry::Bodies(&tall_top)
            } else if id == ids[1] {
                ComponentGeometry::Bodies(&short_top)
            } else {
                ComponentGeometry::Bodies(&back_body)
            }
        };

        // Group + height limit catches the tall component in group "Tall" and excludes others.
        let group_rule = ComponentClearanceRule {
            min_clearance_nm: 500_000,
            vertical: VerticalMode::Finite { vertical_gap_nm: 500_000 },
            max_height_nm: Some(2 * MM as u64),
            first: ComponentScope { group: Some(group), area: None, side: None },
            second: None,
        };
        let group_report = board.check_component_clearance(group_rule, |_, id| lookup(id)).unwrap();
        assert_eq!(group_report.checked_pairs, 0);
        let heights = group_report.height_checks.unwrap();
        assert_eq!(heights.len(), 1);
        assert_eq!(heights[0].component.footprint, ids[0]);
        assert_eq!(heights[0].outcome, HeightOutcome::ExceedsLimit { height_nm: 3 * MM as u64, max_height_nm: 2 * MM as u64 });

        // Cross-scope: group "Tall" (ids[0]) against front-side components checks only (ids[0], ids[1]).
        let cross_rule = ComponentClearanceRule {
            min_clearance_nm: 500_000,
            vertical: VerticalMode::Finite { vertical_gap_nm: 500_000 },
            max_height_nm: Some(2 * MM as u64),
            first: ComponentScope { group: Some(group), area: None, side: None },
            second: Some(ComponentScope { group: None, area: None, side: Some(Side::Front) }),
        };
        let cross_report = board.check_component_clearance(cross_rule, |_, id| lookup(id)).unwrap();
        assert_eq!(cross_report.checked_pairs, 1);
        assert_eq!(cross_report.findings[0].first.footprint, ids[0]);
        assert_eq!(cross_report.findings[0].second.footprint, ids[1]);
        assert!(matches!(cross_report.findings[0].outcome, PairOutcome::VerifiedClear { distance_nm: 1_000_000, .. }));

        // Back-side scope checks ids[2] height relative to bottom surface (-thickness).
        let back_rule = ComponentClearanceRule {
            min_clearance_nm: 500_000,
            vertical: VerticalMode::Finite { vertical_gap_nm: 500_000 },
            max_height_nm: Some(2 * MM as u64),
            first: ComponentScope { group: None, area: None, side: Some(Side::Back) },
            second: None,
        };
        let back_report = board.check_component_clearance(back_rule, |_, id| lookup(id)).unwrap();
        let back_heights = back_report.height_checks.unwrap();
        assert_eq!(back_heights.len(), 1);
        assert_eq!(back_heights[0].component.footprint, ids[2]);
        assert_eq!(back_heights[0].component.side, Side::Back);
        if session.project().unwrap().board.setup.as_ref().and_then(|s| s.stackup().finished_thickness_nm).is_some() {
            assert_eq!(back_heights[0].outcome, HeightOutcome::WithinLimit { height_nm: 2 * MM as u64 });
        } else {
            assert!(matches!(back_heights[0].outcome, HeightOutcome::Missing { .. }));
        }
    }

    #[test]
    fn missing_unsupported_and_approximate_geometry_never_produce_verified_clear() {
        let session = routed_fixture();
        let board = view(&session);
        let ids: Vec<String> = board.footprint_ids().collect();
        let solid = vec![cuboid("a", [0, 0, 0], [MM, MM, MM])];

        // Missing takes precedence over Unsupported; neither produces VerifiedClear.
        let rule = ComponentClearanceRule {
            min_clearance_nm: 500_000,
            vertical: VerticalMode::Finite { vertical_gap_nm: 500_000 },
            max_height_nm: Some(2 * MM as u64),
            first: ComponentScope::default(),
            second: None,
        };
        let report = board
            .check_component_clearance(rule, |_, id| {
                if id == ids[0] {
                    ComponentGeometry::Bodies(&solid)
                } else if id == ids[1] {
                    ComponentGeometry::Missing("unbound placement")
                } else {
                    ComponentGeometry::Unsupported("STEP hash mismatch")
                }
            })
            .unwrap();
        assert_eq!(report.checked_pairs, 3);
        assert_eq!(report.counts.get(&PairOutcomeKind::VerifiedClear), None);
        assert_eq!(report.counts.get(&PairOutcomeKind::Missing), Some(&2));
        assert_eq!(report.counts.get(&PairOutcomeKind::Unsupported), Some(&1));

        // STEP-roundtripped bodies must return ApproximateClear / ApproximateViolation, never VerifiedClear.
        if HAS_STEP_KERNEL {
            let step = write_step("cube", &[cuboid("cube", [0, 0, 0], [MM, MM, MM])]).unwrap();
            let parsed = pcbcraft_geometry::read_step(&step).unwrap();
            let mesh_a = vec![parsed.bodies[0].transformed(&Transform::IDENTITY).unwrap()];
            let mesh_clear = vec![parsed.bodies[0].transformed(&Transform::translation([2 * MM, 0, 0])).unwrap()];
            let mesh_stacked = vec![parsed.bodies[0].transformed(&Transform::translation([0, 0, 2 * MM])).unwrap()];

            let approx_clear = board
                .check_component_clearance(rule, |_, id| {
                    if id == ids[0] {
                        ComponentGeometry::Bodies(&mesh_a)
                    } else if id == ids[1] {
                        ComponentGeometry::Bodies(&mesh_clear)
                    } else {
                        ComponentGeometry::NoBody
                    }
                })
                .unwrap();
            assert!(matches!(approx_clear.findings[0].outcome, PairOutcome::ApproximateClear { distance_nm: 1_000_000, .. }));

            let approx_infinite_fail = board
                .check_component_clearance(ComponentClearanceRule { vertical: VerticalMode::Infinite, ..rule }, |_, id| {
                    if id == ids[0] {
                        ComponentGeometry::Bodies(&mesh_a)
                    } else if id == ids[1] {
                        ComponentGeometry::Bodies(&mesh_stacked)
                    } else {
                        ComponentGeometry::NoBody
                    }
                })
                .unwrap();
            assert!(matches!(
                approx_infinite_fail.findings[0].outcome,
                PairOutcome::ApproximateViolation { distance_nm: 0, horizontal_distance_nm: 0, vertical_gap_nm: 1_000_000, .. }
            ));
        }
    }

    #[test]
    fn command_validates_inputs_reports_missing_without_editing_and_supports_job_cancellation() {
        let mut session = routed_fixture();
        let before = session.inspect();
        let board_id = view(&session).target.board;
        let params =
            json!({"board":board_id,"min_clearance_nm":500_000,"vertical_mode":"finite","vertical_gap_nm":1_000_000,"max_height_nm":3_000_000});
        let report = session.execute(CHECK_COMPONENT_CLEARANCE, &params).unwrap();
        assert_eq!(report["revision"], session.revision());
        let cc = &report["component_clearance"];
        assert_eq!(cc["checked_pairs"], 3);
        assert_eq!(cc["counts"]["missing"], 3);
        assert!(cc["counts"].get("verified_clear").is_none());
        assert_eq!(cc["height_checks"].as_array().unwrap().len(), 3);
        assert_eq!(session.apply(CHECK_COMPONENT_CLEARANCE, &params).unwrap(), session.revision());

        // Canceled job returns no report.
        let mut job = session.component_clearance_job(&params).unwrap();
        job.cancellation().store(true, Ordering::Release);
        assert!(job.step());
        assert!(job.take_report().is_none());

        // Invalid parameters are rejected cleanly.
        for bad in [
            json!({"min_clearance_nm":-1}),
            json!({"min_clearance_nm":500_000,"vertical_mode":"infinite","vertical_gap_nm":100_000}),
            json!({"min_clearance_nm":500_000,"vertical_mode":"diagonal"}),
            json!({"min_clearance_nm":500_000,"first":{"unknown":true}}),
            json!({"min_clearance_nm":500_000,"first":{"area":{"min":{"x_nm":10,"y_nm":0},"max":{"x_nm":10,"y_nm":10}}}}),
            json!({"min_clearance_nm":500_000,"first":{"group":Uuid::from_u128(1)}}),
        ] {
            assert!(
                matches!(session.execute(CHECK_COMPONENT_CLEARANCE, &bad), Err(CommandError::InvalidParams(_))),
                "expected InvalidParams for {bad}"
            );
            assert!(
                matches!(session.apply(CHECK_COMPONENT_CLEARANCE, &bad), Err(CommandError::InvalidParams(_))),
                "expected InvalidParams for {bad}"
            );
        }
        assert_eq!(session.inspect(), before);
    }

    #[test]
    fn analytic_threshold_compares_exact_squared_xy_deltas_without_rounding_false_pass() {
        let session = routed_fixture();
        let board = view(&session);
        let ids: Vec<String> = board.footprint_ids().take(2).collect();
        assert_eq!(ids.len(), 2);

        // Two 1 mm cubes with overlapping Z and XY gaps 499,999 nm and 900 nm:
        // squared gap = 499_999^2 + 900^2 = 249_999_810_001 < 500_000^2 = 250_000_000_000,
        // even though nearest-nm rounding of sqrt(249_999_810_001) rounds up to 500,000 nm.
        let a = vec![cuboid("a", [0, 0, 0], [MM, MM, MM])];
        let sub_threshold_diag = vec![cuboid("b", [MM + 499_999, MM + 900, 0], [MM, MM, MM])];
        // Exact Pythagorean equality: 300,000^2 + 400,000^2 == 500,000^2.
        let exact_diag = vec![cuboid("b", [MM + 300_000, MM + 400_000, 0], [MM, MM, MM])];
        // Exact 1D equality: 500,000^2 + 0^2 == 500,000^2.
        let exact_axis = vec![cuboid("b", [MM + 500_000, 0, 0], [MM, MM, MM])];

        let run = |vertical, b: &[Body]| {
            let rule =
                ComponentClearanceRule { min_clearance_nm: 500_000, vertical, max_height_nm: None, first: ComponentScope::default(), second: None };
            board
                .check_component_clearance(rule, |_, id| {
                    if id == ids[0] {
                        ComponentGeometry::Bodies(&a)
                    } else if id == ids[1] {
                        ComponentGeometry::Bodies(b)
                    } else {
                        ComponentGeometry::NoBody
                    }
                })
                .unwrap()
        };

        for mode in [VerticalMode::Finite { vertical_gap_nm: 500_000 }, VerticalMode::Infinite] {
            let sub = run(mode, &sub_threshold_diag);
            assert!(
                matches!(
                    sub.findings[0].outcome,
                    PairOutcome::Violation { relation: ContactRelation::Separated, horizontal_distance_nm: 500_000, required_nm: 500_000, .. }
                ),
                "sub-threshold diagonal must fail in {mode:?}, got {:?}",
                sub.findings[0].outcome
            );

            let eq_diag = run(mode, &exact_diag);
            assert!(
                matches!(eq_diag.findings[0].outcome, PairOutcome::VerifiedClear { horizontal_distance_nm: 500_000, .. }),
                "exact diagonal equality must pass in {mode:?}, got {:?}",
                eq_diag.findings[0].outcome
            );

            let eq_axis = run(mode, &exact_axis);
            assert!(
                matches!(eq_axis.findings[0].outcome, PairOutcome::VerifiedClear { horizontal_distance_nm: 500_000, .. }),
                "exact axis equality must pass in {mode:?}, got {:?}",
                eq_axis.findings[0].outcome
            );
        }
    }

    #[test]
    fn reference_clearance_checks_board_and_single_placement_against_enclosure() {
        let session = routed_fixture();
        let board = view(&session);
        let ids: Vec<String> = board.footprint_ids().collect();
        let first_pos = board.placement(&ids[0]).unwrap();
        let single_scope = ComponentScope {
            group: None,
            area: Some((Point { x_nm: first_pos.x_nm - 1, y_nm: first_pos.y_nm - 1 }, Point { x_nm: first_pos.x_nm + 1, y_nm: first_pos.y_nm + 1 })),
            side: None,
        };

        let board_body = vec![cuboid("board", [0, 0, -1_600_000], [10 * MM, 10 * MM, 1_600_000])];
        let tall_component = vec![cuboid("u1", [MM, MM, 0], [MM, MM, 3 * MM])];
        // Enclosure lid spans Z=[2.5mm..3.5mm]: 2.5 mm above the board (clear), penetrating the 3 mm component!
        let enclosure = vec![cuboid("enclosure_lid", [0, 0, 2_500_000], [10 * MM, 10 * MM, MM])];
        let reference = ReferenceIdentity { id: "enclosure-main".into(), name: Some("Main Enclosure".into()) };

        let rule = ComponentClearanceRule {
            min_clearance_nm: 500_000,
            vertical: VerticalMode::Finite { vertical_gap_nm: 1_000_000 },
            max_height_nm: Some(2_000_000),
            first: single_scope,
            second: None,
        };

        // Component-to-component with 1 placement has 0 pairs, whereas reference clearance checks
        // both the board solid and that single placement against the enclosure (checked_pairs == 2).
        let comp_only = board.check_component_clearance(rule, |_, _| ComponentGeometry::Bodies(&tall_component)).unwrap();
        assert_eq!(comp_only.checked_pairs, 0);

        let ref_report = board
            .check_reference_clearance(
                rule,
                reference.clone(),
                ComponentGeometry::Bodies(&enclosure),
                ComponentGeometry::Bodies(&board_body),
                |_, id| {
                    assert_eq!(id, ids[0]);
                    ComponentGeometry::Bodies(&tall_component)
                },
            )
            .unwrap();
        assert_eq!(ref_report.checked_pairs, 2);
        assert_eq!(ref_report.counts.get(&PairOutcomeKind::VerifiedClear), Some(&1));
        assert_eq!(ref_report.counts.get(&PairOutcomeKind::Violation), Some(&1));
        assert_eq!(ref_report.findings[0].subject, ReferenceSubjectIdentity::Board { board: board.target });
        assert_eq!(ref_report.findings[0].reference, reference);
        assert!(matches!(ref_report.findings[0].outcome, PairOutcome::VerifiedClear { distance_nm: 2_500_000, vertical_gap_nm: 2_500_000, .. }));
        assert!(matches!(
            &ref_report.findings[1].subject,
            ReferenceSubjectIdentity::Component(c) if c.footprint == ids[0]
        ));
        assert!(matches!(ref_report.findings[1].outcome, PairOutcome::Violation { relation: ContactRelation::Penetrating, distance_nm: 0, .. }));
        let heights = ref_report.height_checks.as_ref().unwrap();
        assert_eq!(heights.len(), 1);
        assert_eq!(heights[0].outcome, HeightOutcome::ExceedsLimit { height_nm: 3 * MM as u64, max_height_nm: 2 * MM as u64 });

        // Deterministic repetition.
        let repeat = board
            .check_reference_clearance(
                rule,
                reference.clone(),
                ComponentGeometry::Bodies(&enclosure),
                ComponentGeometry::Bodies(&board_body),
                |_, _| ComponentGeometry::Bodies(&tall_component),
            )
            .unwrap();
        assert_eq!(ref_report, repeat);

        // Infinite vertical mode ignores the 2.5 mm vertical gap above the board and flags both.
        let inf_report = board
            .check_reference_clearance(
                ComponentClearanceRule { vertical: VerticalMode::Infinite, ..rule },
                reference.clone(),
                ComponentGeometry::Bodies(&enclosure),
                ComponentGeometry::Bodies(&board_body),
                |_, _| ComponentGeometry::Bodies(&tall_component),
            )
            .unwrap();
        assert_eq!(inf_report.counts.get(&PairOutcomeKind::Violation), Some(&2));

        // Missing reference geometry is never silently skipped or certified clear.
        let missing_ref = board
            .check_reference_clearance(
                rule,
                reference.clone(),
                ComponentGeometry::Missing("enclosure STEP unavailable"),
                ComponentGeometry::Bodies(&board_body),
                |_, _| ComponentGeometry::Bodies(&tall_component),
            )
            .unwrap();
        assert_eq!(missing_ref.checked_pairs, 2);
        assert_eq!(missing_ref.counts.get(&PairOutcomeKind::Missing), Some(&2));
        assert_eq!(missing_ref.counts.get(&PairOutcomeKind::VerifiedClear), None);

        // Blank reference identity is rejected.
        assert!(
            board
                .check_reference_clearance(
                    rule,
                    ReferenceIdentity { id: "  ".into(), name: None },
                    ComponentGeometry::Bodies(&enclosure),
                    ComponentGeometry::Bodies(&board_body),
                    |_, _| ComponentGeometry::Bodies(&tall_component),
                )
                .is_err()
        );
    }

    #[test]
    fn finite_vertical_clearance_handles_hollow_step_enclosure_and_overhanging_body() {
        use pcbcraft_geometry::substrate::{BoardPoint, OutlinePath};
        if !HAS_STEP_KERNEL {
            return;
        }
        let session = routed_fixture();
        let board = view(&session);
        let ids: Vec<String> = board.footprint_ids().collect();
        assert!(ids.len() >= 3);

        // Rotate XY profile extruded along Z=[0..depth] into XZ with Y=[0..depth] (det = +1).
        let xz_extrusion = |points_xz: &[[i64; 2]], depth_y_nm: i64| -> Body {
            let outline = OutlinePath { points: points_xz.iter().copied().map(BoardPoint).collect(), closed: true };
            let raw = pcbcraft_geometry::substrate::build(&[outline], &[], depth_y_nm).unwrap();
            let rot = Transform { axes: [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]], translation_nm: [0, depth_y_nm, 0] };
            let placed = raw.transformed(&rot).unwrap();
            let step = write_step("solid", &[placed]).unwrap();
            pcbcraft_geometry::read_step(&step).unwrap().placed_bodies().unwrap().into_iter().next().unwrap()
        };

        // Single non-convex 100 x 60 x 20 mm hollow enclosure (floor z=[-5..-3], left wall x=[0..2], right wall x=[98..100]).
        let enclosure = vec![xz_extrusion(
            &[
                [0, -5 * MM],
                [100 * MM, -5 * MM],
                [100 * MM, 15 * MM],
                [98 * MM, 15 * MM],
                [98 * MM, -3 * MM],
                [2 * MM, -3 * MM],
                [2 * MM, 15 * MM],
                [0, 15 * MM],
            ],
            60 * MM,
        )];
        let enc_bb = enclosure[0].bounding_box().unwrap();
        assert!(
            enc_bb.max_deviation_nm(&BoundingBox { min_nm: [0, 0, -5 * MM], max_nm: [100 * MM, 60 * MM, 15 * MM] }) <= 1_000,
            "enclosure bbox {enc_bb:?}"
        );

        let board_body = vec![cuboid("board", [5 * MM, 5 * MM, -1_600_000], [90 * MM, 50 * MM, 1_600_000])];
        let clear_comp = vec![cuboid("clear", [20 * MM, 20 * MM, 0], [5 * MM, 5 * MM, 2 * MM])];
        let near_wall = vec![cuboid("near_wall", [2_200_000, 20 * MM, 0], [2 * MM, 5 * MM, 2 * MM])];
        let near_floor = vec![cuboid("near_floor", [20 * MM, 20 * MM, -2_600_000], [5 * MM, 5 * MM, MM])];

        let rule = ComponentClearanceRule {
            min_clearance_nm: 500_000,
            vertical: VerticalMode::Finite { vertical_gap_nm: MM },
            max_height_nm: None,
            first: ComponentScope::default(),
            second: None,
        };
        let reference = ReferenceIdentity { id: "hollow-enclosure".into(), name: Some("Hollow Enclosure".into()) };

        let report = board
            .check_reference_clearance(rule, reference, ComponentGeometry::Bodies(&enclosure), ComponentGeometry::Bodies(&board_body), |_, id| {
                if id == ids[0] {
                    ComponentGeometry::Bodies(&clear_comp)
                } else if id == ids[1] {
                    ComponentGeometry::Bodies(&near_wall)
                } else {
                    ComponentGeometry::Bodies(&near_floor)
                }
            })
            .unwrap();
        assert_eq!(report.checked_pairs, 4);
        assert_eq!(report.counts.get(&PairOutcomeKind::ApproximateClear), Some(&2), "{report:?}");
        assert_eq!(report.counts.get(&PairOutcomeKind::ApproximateViolation), Some(&2), "{report:?}");
        assert!(
            matches!(report.findings[0].outcome, PairOutcome::ApproximateClear { horizontal_distance_nm, .. } if horizontal_distance_nm >= 2_990_000),
            "board inside hollow enclosure must clear: {:?}",
            report.findings[0].outcome
        );
        assert!(
            matches!(report.findings[1].outcome, PairOutcome::ApproximateClear { .. }),
            "clear component inside hollow enclosure must clear: {:?}",
            report.findings[1].outcome
        );
        let assert_violation_witness_consistent = |outcome: &PairOutcome, max_xy_nm: i64, max_z_nm: i64| {
            let PairOutcome::ApproximateViolation { distance_nm, horizontal_distance_nm, vertical_gap_nm, on_first_nm, on_second_nm, .. } = *outcome
            else {
                panic!("expected ApproximateViolation, got {outcome:?}");
            };
            let dx = (on_first_nm[0] - on_second_nm[0]) as f64;
            let dy = (on_first_nm[1] - on_second_nm[1]) as f64;
            let dz = on_first_nm[2].abs_diff(on_second_nm[2]) as i64;
            let xy = dx.hypot(dy).round() as i64;
            let d3 = (dx * dx + dy * dy + (dz as f64) * (dz as f64)).sqrt().round() as i64;
            assert_eq!(distance_nm, d3, "distance_nm must match 3D witness distance: {outcome:?}");
            assert!((horizontal_distance_nm - xy).abs() <= 1, "horizontal_distance_nm must match witness XY: {outcome:?}");
            assert_eq!(vertical_gap_nm, dz, "vertical_gap_nm must match witness Z gap: {outcome:?}");
            assert!(xy < max_xy_nm, "witness XY {xy} must violate < {max_xy_nm}: {outcome:?}");
            assert!(dz < max_z_nm, "witness Z {dz} must be strictly inside < {max_z_nm}: {outcome:?}");
        };

        assert!(
            matches!(
                report.findings[2].outcome,
                PairOutcome::ApproximateViolation { horizontal_distance_nm, required_nm: 500_000, .. } if horizontal_distance_nm <= 210_000
            ),
            "component 0.2 mm from wall must fail horizontal clearance: {:?}",
            report.findings[2].outcome
        );
        assert_violation_witness_consistent(&report.findings[2].outcome, 500_000, MM);
        assert!(
            matches!(report.findings[3].outcome, PairOutcome::ApproximateViolation { horizontal_distance_nm: 0, required_nm: 1_000_000, .. }),
            "component 0.4 mm above floor must fail vertical gap: {:?}",
            report.findings[3].outcome
        );
        assert_violation_witness_consistent(&report.findings[3].outcome, 500_000, MM);

        // Component 0.6 mm from the wall (clears 0.5 mm XY) and 0.8 mm above the floor
        // (violates 1.0 mm Z): reported distance_nm and witness points must both describe the
        // violating 0.8 mm floor gap rather than mixing the 0.6 mm wall distance with floor points.
        let near_wall_and_floor = vec![cuboid("wall_06_floor_08", [2_600_000, 20 * MM, -2_200_000], [5 * MM, 5 * MM, 2 * MM])];
        let cavity_report = board
            .check_reference_clearance(
                rule,
                ReferenceIdentity { id: "hollow-enclosure".into(), name: None },
                ComponentGeometry::Bodies(&enclosure),
                ComponentGeometry::Bodies(&board_body),
                |_, id| if id == ids[0] { ComponentGeometry::Bodies(&near_wall_and_floor) } else { ComponentGeometry::NoBody },
            )
            .unwrap();
        let cavity_outcome = &cavity_report.findings[1].outcome;
        assert_violation_witness_consistent(cavity_outcome, 500_000, MM);
        assert!(
            matches!(
                cavity_outcome,
                PairOutcome::ApproximateViolation {
                    distance_nm,
                    horizontal_distance_nm: 0,
                    vertical_gap_nm,
                    required_nm: 1_000_000,
                    ..
                } if (distance_nm - 800_000).abs() <= 10_000 && (vertical_gap_nm - 800_000).abs() <= 10_000
            ),
            "expected consistent ~0.8 mm floor violation, got {cavity_outcome:?}"
        );

        // Parallel sloped STEP faces: lower top face z = 0.5x, upper bottom face z = 0.5x + 2 mm.
        // Under a 1.0 mm vertical rule and 2.1 mm horizontal rule, the closed-slab minimum
        // (dx = 2.0 mm, dz = 1.0 mm) lies on the excluded Z boundary; the reported witness must
        // lie strictly inside |dz| < 1.0 mm and strictly below 2.1 mm horizontally.
        let lower_slope = vec![xz_extrusion(&[[0, -MM], [10 * MM, 4 * MM], [10 * MM, 5 * MM], [0, 0]], 5 * MM)];
        let upper_slope = vec![xz_extrusion(&[[0, 2 * MM], [10 * MM, 7 * MM], [10 * MM, 8 * MM], [0, 3 * MM]], 5 * MM)];
        let sloped_viol_rule = ComponentClearanceRule {
            min_clearance_nm: 2_100_000,
            vertical: VerticalMode::Finite { vertical_gap_nm: MM },
            max_height_nm: None,
            first: ComponentScope::default(),
            second: None,
        };
        let sloped_viol = board
            .check_component_clearance(sloped_viol_rule, |_, id| {
                if id == ids[0] {
                    ComponentGeometry::Bodies(&lower_slope)
                } else if id == ids[1] {
                    ComponentGeometry::Bodies(&upper_slope)
                } else {
                    ComponentGeometry::NoBody
                }
            })
            .unwrap();
        assert_violation_witness_consistent(&sloped_viol.findings[0].outcome, 2_100_000, MM);
        let sloped_clear = board
            .check_component_clearance(ComponentClearanceRule { min_clearance_nm: 2 * MM, ..sloped_viol_rule }, |_, id| {
                if id == ids[0] {
                    ComponentGeometry::Bodies(&lower_slope)
                } else if id == ids[1] {
                    ComponentGeometry::Bodies(&upper_slope)
                } else {
                    ComponentGeometry::NoBody
                }
            })
            .unwrap();
        assert!(
            matches!(sloped_clear.findings[0].outcome, PairOutcome::ApproximateClear { .. }),
            "sloped faces with 2.0 mm infimum must clear 2.0 mm rule: {:?}",
            sloped_clear.findings[0].outcome
        );

        // Component cleanly seated under an overhanging STEP component clears in Finite mode,
        // and violates in Infinite mode.
        let overhang = vec![xz_extrusion(&[[0, 0], [2 * MM, 0], [2 * MM, 3 * MM], [10 * MM, 3 * MM], [10 * MM, 5 * MM], [0, 5 * MM]], 5 * MM)];
        let under = vec![cuboid("under", [5 * MM, MM, 0], [3 * MM, 3 * MM, MM])];
        let finite = board
            .check_component_clearance(rule, |_, id| {
                if id == ids[0] {
                    ComponentGeometry::Bodies(&overhang)
                } else if id == ids[1] {
                    ComponentGeometry::Bodies(&under)
                } else {
                    ComponentGeometry::NoBody
                }
            })
            .unwrap();
        assert!(
            matches!(finite.findings[0].outcome, PairOutcome::ApproximateClear { horizontal_distance_nm, .. } if horizontal_distance_nm >= 2_990_000),
            "component cleanly under overhang must clear in finite mode: {:?}",
            finite.findings[0].outcome
        );
        let infinite = board
            .check_component_clearance(ComponentClearanceRule { vertical: VerticalMode::Infinite, ..rule }, |_, id| {
                if id == ids[0] {
                    ComponentGeometry::Bodies(&overhang)
                } else if id == ids[1] {
                    ComponentGeometry::Bodies(&under)
                } else {
                    ComponentGeometry::NoBody
                }
            })
            .unwrap();
        assert!(
            matches!(infinite.findings[0].outcome, PairOutcome::ApproximateViolation { horizontal_distance_nm: 0, .. }),
            "component under overhang must violate in infinite mode: {:?}",
            infinite.findings[0].outcome
        );
    }
}
