//! Read-only placement guide for authored maximum net length limits.
//!
//! For a target footprint at a candidate pose `(at, rotation, side)`, every active maximum length
//! limit connecting a pad on that footprint to a pad on another footprint induces a convex
//! feasible region for the footprint's origin under the chosen routing distance metric:
//!
//! - **Manhattan** (`|dx| + |dy| <= L`): an axis-aligned diamond (4 half-planes).
//! - **Octilinear** (`max(|dx|, |dy|) + (sqrt(2) - 1) * min(|dx|, |dy|) <= L`): a regular octagon
//!   matching 45-degree PCB routing (8 half-planes).
//!
//! Intersecting all active constraints yields the exact convex placement region for the footprint's
//! origin at that rotation and side, together with a live pass/fail evaluation and per-limit
//! estimated lengths and margins. No document state is modified.

use super::{
    Footprint, PinNumber, placed_point,
    power::resolve_net_membership_using,
    setup::Side,
    track::{pad_address, pad_address_schema},
    view::BoardView,
};
use crate::{
    CommandError, ParamKind, Project, Session,
    nets::{
        ClassTarget, State,
        intent::{LengthKind, MAX_LENGTH_NM},
    },
    schematic::Point,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, f64::consts::SQRT_2};
use uuid::Uuid;

/// Read-only command name for querying the placement length guide of a footprint.
pub const PLACEMENT_LENGTH_GUIDE: &str = "pcb.placement_length_guide";

/// Format version of the `placement_length_guide` report payload.
pub const REPORT_VERSION: u32 = 1;

/// Maximum number of explicit or authored pad-pair length constraints evaluated in one query.
pub const MAX_LIMITS: usize = 64;

/// Basis string documenting that placement estimates use straight/metric pad-to-pad distance,
/// not routed copper length.
pub const ESTIMATED_BASIS: &str = "estimated_straight_path";

/// Routing distance metric used to build the placement region and evaluate pass/fail margins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    /// L1 (orthogonal 90-degree) routing distance: `|dx| + |dy|`.
    #[default]
    Manhattan,
    /// Octilinear (45-degree) routing distance: `max(|dx|, |dy|) + (sqrt(2) - 1) * min(|dx|, |dy|)`.
    Octilinear,
}

impl Metric {
    /// Canonical command and UI string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manhattan => "manhattan",
            Self::Octilinear => "octilinear",
        }
    }

    /// Parse a metric string from command input.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "manhattan" => Some(Self::Manhattan),
            "octilinear" => Some(Self::Octilinear),
            _ => None,
        }
    }
}

/// Candidate footprint placement pose evaluated against the guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Pose {
    pub at: Point,
    pub rotation: u16,
    pub side: Side,
}

impl Pose {
    /// Construct a pose from canvas draft fields (`bottom: bool`).
    pub const fn from_placement(at: Point, rotation: u16, bottom: bool) -> Self {
        Self { at, rotation, side: if bottom { Side::Back } else { Side::Front } }
    }

    /// Whether the pose places the footprint on the back side of the board.
    pub const fn bottom(self) -> bool {
        matches!(self.side, Side::Back)
    }
}

/// Overall evaluation status of the placement length guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideStatus {
    /// Every evaluated limit is satisfied at the candidate pose.
    Pass,
    /// A feasible region exists, but at least one limit is exceeded at the candidate pose.
    Fail,
    /// No active maximum length limits apply to this footprint.
    NoLimits,
    /// The constraints have an empty intersection at this rotation and side.
    Unreachable,
    /// More authored pad pairs than can be evaluated; no partial result is shown.
    TooManyLimits,
}

/// Evaluation of one `(near_pad, far_pad)` maximum length constraint at the candidate pose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LimitResult {
    /// Persistent net UUID when derived from authored electrical intent; `None` for explicit limits.
    pub net: Option<Uuid>,
    /// Display net name on this snapshot, if any.
    pub net_name: Option<String>,
    /// Pad number on the target footprint.
    pub near_pad: String,
    /// Board position of the near pad at the evaluated pose.
    pub near_position: Point,
    /// Canonical footprint ID of the anchored far pad.
    pub far_footprint: String,
    /// Reference designator of the far footprint, if present.
    pub far_reference: Option<String>,
    /// Pad number on the far footprint.
    pub far_pad: String,
    /// Current board position of the far pad.
    pub far_position: Point,
    /// Maximum allowed length in nanometres.
    pub max_length_nm: i64,
    /// Estimated distance between `near_position` and `far_position` under `metric`, in nanometres.
    pub estimated_length_nm: i64,
    /// `max_length_nm - estimated_length_nm`: nonnegative when passing, negative when over limit.
    pub margin_nm: i64,
    /// Whether this individual constraint passes (`margin_nm >= 0`).
    pub pass: bool,
}

/// Complete placement length guide report shared by `pcb.placement_length_guide` and the GUI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GuideReport {
    pub version: u32,
    pub board: Uuid,
    pub footprint: String,
    pub reference: Option<String>,
    pub metric: Metric,
    pub basis: &'static str,
    pub pose: Pose,
    pub status: GuideStatus,
    pub pass: bool,
    pub min_margin_nm: Option<i64>,
    /// Vertices of the convex feasible placement region for the footprint origin in board
    /// nanometres (counter-clockwise), or `None` for `no_limits`, `unreachable` or `too_many_limits`.
    pub region: Option<Vec<Point>>,
    pub reason: Option<String>,
    pub limits: Vec<LimitResult>,
    pub warnings: Vec<String>,
}

/// One resolved constraint ready for geometric clipping and distance evaluation.
#[derive(Clone, Debug)]
struct ResolvedLimit {
    net: Option<Uuid>,
    net_name: Option<String>,
    near_pad: String,
    near_local: Point,
    far_footprint: String,
    far_reference: Option<String>,
    far_pad: String,
    far_position: Point,
    max_length_nm: i64,
}

/// Catalog schema for the optional `metric` parameter.
pub(crate) fn metric_schema() -> Value {
    json!({"type": "string", "enum": ["manhattan", "octilinear"], "default": "manhattan"})
}

/// Validate the optional `metric` parameter.
pub(crate) fn validate_metric(value: &Value) -> Result<(), &'static str> {
    value.as_str().and_then(Metric::parse).map(|_| ()).ok_or("must be manhattan or octilinear")
}

/// Catalog schema for the optional `pose` parameter.
pub(crate) fn pose_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "at": ParamKind::Point.schema(),
            "rotation": ParamKind::BoardRotation.schema(),
            "side": ParamKind::BoardSide.schema(),
        }
    })
}

/// Validate the optional `pose` parameter.
pub(crate) fn validate_pose(value: &Value) -> Result<(), &'static str> {
    let Some(object) = value.as_object() else {
        return Err("must be an object with optional at, rotation and side fields");
    };
    for (key, field) in object {
        match key.as_str() {
            "at" => ParamKind::Point.validate(field)?,
            "rotation" => ParamKind::BoardRotation.validate(field)?,
            "side" => ParamKind::BoardSide.validate(field)?,
            _ => return Err("pose may only contain at, rotation and side"),
        }
    }
    Ok(())
}

/// Catalog schema for the optional explicit `limits` override array.
pub(crate) fn limits_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "maxItems": MAX_LIMITS,
        "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["near_pad", "far", "max_length_nm"],
            "properties": {
                "near_pad": {"type": "string", "pattern": "^[A-Za-z0-9+_-]{1,8}$"},
                "far": pad_address_schema(),
                "max_length_nm": {"type": "integer", "minimum": 1, "maximum": MAX_LENGTH_NM},
            }
        }
    })
}

/// Validate the optional explicit `limits` override array.
pub(crate) fn validate_limits(value: &Value) -> Result<(), &'static str> {
    let Some(items) = value.as_array() else {
        return Err("must be an array of 1 to 64 length limits");
    };
    if items.is_empty() || items.len() > MAX_LIMITS {
        return Err("must contain 1 to 64 length limits");
    }
    for item in items {
        let Some(object) = item.as_object() else {
            return Err("each limit must be an object with near_pad, far and max_length_nm");
        };
        if object.len() != 3 {
            return Err("each limit must contain only near_pad, far and max_length_nm");
        }
        let Some(near_pad) = object.get("near_pad").and_then(Value::as_str) else {
            return Err("near_pad must be a valid pad number");
        };
        if PinNumber::new(near_pad).is_none() {
            return Err("near_pad must be a valid pad number");
        }
        let Some(far) = object.get("far") else {
            return Err("far must be a valid pad address");
        };
        if pad_address(far).is_none() {
            return Err("far must be a valid pad address");
        }
        let Some(max_length) = object.get("max_length_nm").and_then(Value::as_i64) else {
            return Err("max_length_nm must be a whole number of nanometres from 1 to 10000000000");
        };
        if !(1..=MAX_LENGTH_NM).contains(&max_length) {
            return Err("max_length_nm must be a whole number of nanometres from 1 to 10000000000");
        }
    }
    Ok(())
}

/// Parse an optional `pose` override onto the footprint's current placement pose.
fn parse_pose(footprint: &Footprint, value: Option<&Value>) -> Result<Pose, CommandError> {
    let mut pose = Pose::from_placement(Point { x_nm: footprint.x_nm, y_nm: footprint.y_nm }, footprint.rotation, footprint.bottom);
    let Some(object) = value.and_then(Value::as_object) else {
        return Ok(pose);
    };
    if let Some(at) = object.get("at") {
        let x_nm = at["x_nm"].as_i64().ok_or_else(|| CommandError::InvalidParams("pose.at.x_nm must be an integer".into()))?;
        let y_nm = at["y_nm"].as_i64().ok_or_else(|| CommandError::InvalidParams("pose.at.y_nm must be an integer".into()))?;
        pose.at = Point { x_nm, y_nm };
    }
    if let Some(rotation) = object.get("rotation") {
        let degrees = rotation
            .as_u64()
            .and_then(|value| u16::try_from(value).ok())
            .filter(|&value| value < 360)
            .ok_or_else(|| CommandError::InvalidParams("pose.rotation must be 0..=359".into()))?;
        pose.rotation = degrees;
    }
    if let Some(side) = object.get("side") {
        pose.side = match side.as_str() {
            Some("front") => Side::Front,
            Some("back") => Side::Back,
            _ => return Err(CommandError::InvalidParams("pose.side must be front or back".into())),
        };
    }
    Ok(pose)
}

enum Resolution {
    Complete(Vec<ResolvedLimit>),
    Overflow,
}

/// Resolve authored `max_length_nm` constraints from `project.net_registry` for `target_id`.
fn resolve_authored_limits(project: &Project, view: BoardView<'_>, target_placement: &Footprint, target_id: &str) -> (Resolution, Vec<String>) {
    let mut warnings = Vec::new();
    let authored: Vec<(Uuid, i64)> = project
        .net_registry
        .records
        .iter()
        .filter(|record| matches!(record.state, State::Active {}))
        .filter_map(|record| {
            record.authored_intent.length_limits().find_map(|(kind, limit)| (kind == LengthKind::Maximum).then_some((record.id, limit)))
        })
        .collect();
    if authored.is_empty() {
        return (Resolution::Complete(Vec::new()), warnings);
    }

    let counterparts = view.net_counterparts();
    let scope = project.net_scope();
    let mut by_membership: BTreeMap<usize, Vec<(Uuid, Option<String>, i64)>> = BTreeMap::new();
    for (net_id, max_length_nm) in authored {
        let target = ClassTarget::Persistent { project: project.id(), scope, net: net_id };
        if let Ok((membership, _)) = resolve_net_membership_using(project, &target, |index| counterparts.schematic_to_board(index)) {
            let net_name = view.net_membership_name(membership);
            by_membership.entry(membership).or_default().push((net_id, net_name, max_length_nm));
        }
    }
    if by_membership.is_empty() {
        return (Resolution::Complete(Vec::new()), warnings);
    }

    let Some(target_view) = view.footprint(target_id) else {
        return (Resolution::Complete(Vec::new()), warnings);
    };
    let mut near_pads: BTreeMap<usize, Vec<(String, Point)>> = BTreeMap::new();
    for pad in &target_view.pads {
        let Some(membership) = pad.net_membership else {
            continue;
        };
        if !by_membership.contains_key(&membership) {
            continue;
        }
        let Some(pin) = PinNumber::new(&pad.number) else {
            continue;
        };
        let Some(local) = target_placement.pad_local_position(pin, &project.board) else {
            continue;
        };
        near_pads.entry(membership).or_default().push((pad.number.clone(), local));
    }
    if near_pads.is_empty() {
        return (Resolution::Complete(Vec::new()), warnings);
    }

    let mut limits = Vec::new();
    let mut connected = std::collections::BTreeSet::new();
    for fp in view.footprints() {
        if fp.id == target_id {
            continue;
        }
        for pad in &fp.pads {
            let Some(membership) = pad.net_membership else {
                continue;
            };
            let Some(near_list) = near_pads.get(&membership) else {
                continue;
            };
            connected.insert(membership);
            for (net_id, net_name, max_length_nm) in &by_membership[&membership] {
                for (near_pad, near_local) in near_list {
                    // A prefix cannot establish feasibility. Stop before allocating pair 65.
                    if limits.len() == MAX_LIMITS {
                        return (Resolution::Overflow, warnings);
                    }
                    limits.push(ResolvedLimit {
                        net: Some(*net_id),
                        net_name: net_name.clone(),
                        near_pad: near_pad.clone(),
                        near_local: *near_local,
                        far_footprint: fp.id.clone(),
                        far_reference: Some(fp.reference.as_ref().to_owned()),
                        far_pad: pad.number.clone(),
                        far_position: pad.center,
                        max_length_nm: *max_length_nm,
                    });
                }
            }
        }
    }

    for membership in near_pads.keys().filter(|key| !connected.contains(*key)) {
        for (net_id, net_name, _) in &by_membership[membership] {
            let label = net_name.as_deref().map_or_else(|| net_id.to_string(), str::to_owned);
            warnings.push(format!("Net {label} has a maximum length limit but no pad on another footprint."));
        }
    }

    // Deterministic order: tightest limits first, then net/pad names.
    limits.sort_by(|a, b| {
        a.max_length_nm
            .cmp(&b.max_length_nm)
            .then_with(|| a.net_name.cmp(&b.net_name))
            .then_with(|| a.near_pad.cmp(&b.near_pad))
            .then_with(|| a.far_footprint.cmp(&b.far_footprint))
            .then_with(|| a.far_pad.cmp(&b.far_pad))
    });
    (Resolution::Complete(limits), warnings)
}

/// Resolve explicit what-if `limits` against the board snapshot.
fn resolve_explicit_limits(
    project: &Project,
    view: BoardView<'_>,
    target_placement: &Footprint,
    target_id: &str,
    raw_limits: &[Value],
) -> Result<Vec<ResolvedLimit>, CommandError> {
    let mut resolved = Vec::with_capacity(raw_limits.len());
    for item in raw_limits {
        let near_pad_str = item["near_pad"].as_str().ok_or_else(|| CommandError::InvalidParams("near_pad must be a pad number".into()))?;
        let near_pin = PinNumber::new(near_pad_str).ok_or_else(|| CommandError::InvalidParams(format!("invalid near_pad `{near_pad_str}`")))?;
        let near_local = target_placement
            .pad_local_position(near_pin, &project.board)
            .ok_or_else(|| CommandError::NotFound(format!("unknown pad `{near_pad_str}` on `{target_id}`")))?;
        let far = pad_address(&item["far"]).ok_or_else(|| CommandError::InvalidParams("far must be a valid pad address".into()))?;
        let far_fp_id = format!("footprint-{}", far.footprint);
        if far_fp_id == target_id {
            return Err(CommandError::InvalidParams("far pad must belong to a different footprint than the moved target".into()));
        }
        let far_view = view.footprint(&far_fp_id).ok_or_else(|| CommandError::NotFound(format!("unknown far footprint `{far_fp_id}`")))?;
        let far_pad_str = far.number.as_str();
        let far_pad_view = far_view
            .pads
            .iter()
            .find(|pad| pad.number == far_pad_str)
            .ok_or_else(|| CommandError::NotFound(format!("unknown pad `{far_pad_str}` on `{far_fp_id}`")))?;
        let max_length_nm = item["max_length_nm"].as_i64().ok_or_else(|| CommandError::InvalidParams("max_length_nm must be an integer".into()))?;
        resolved.push(ResolvedLimit {
            net: None,
            net_name: far_pad_view.net.clone(),
            near_pad: near_pad_str.to_owned(),
            near_local,
            far_footprint: far_fp_id,
            far_reference: Some(far_view.reference.into_owned()),
            far_pad: far_pad_str.to_owned(),
            far_position: far_pad_view.center,
            max_length_nm,
        });
    }
    Ok(resolved)
}

/// Evaluate distance between two board points in nanometres under `metric`.
pub(crate) fn metric_distance_nm(a: Point, b: Point, metric: Metric) -> i64 {
    let dx = (i128::from(a.x_nm) - i128::from(b.x_nm)).abs();
    let dy = (i128::from(a.y_nm) - i128::from(b.y_nm)).abs();
    match metric {
        Metric::Manhattan => (dx + dy).min(i128::from(i64::MAX)) as i64,
        Metric::Octilinear => {
            let (major, minor) = if dx >= dy { (dx, dy) } else { (dy, dx) };
            let exact = major as f64 + (SQRT_2 - 1.0) * (minor as f64);
            exact.round().min(i64::MAX as f64) as i64
        }
    }
}

/// Clip a convex polygon (in relative f64 nanometres) against the half-plane `nx * x + ny * y <= rhs`.
fn clip_half_plane(polygon: &[[f64; 2]], nx: f64, ny: f64, rhs: f64) -> Vec<[f64; 2]> {
    // 0.01 nm tolerance avoids dropping exact boundary vertices from floating-point rounding
    // while cleanly separating infeasible constraints (>= 0.5 nm apart).
    const EPS: f64 = 1e-2;
    let Some(&last_pt) = polygon.last() else {
        return Vec::new();
    };
    let eval = |p: [f64; 2]| nx * p[0] + ny * p[1] - rhs;
    if polygon.len() == 1 {
        return if eval(polygon[0]) <= EPS { vec![polygon[0]] } else { Vec::new() };
    }
    let mut out = Vec::with_capacity(polygon.len() + 1);
    let mut prev = last_pt;
    let mut prev_d = eval(prev);
    let mut prev_in = prev_d <= EPS;
    for &curr in polygon {
        let curr_d = eval(curr);
        let curr_in = curr_d <= EPS;
        if curr_in {
            if !prev_in {
                let denom = prev_d - curr_d;
                if denom.abs() > 1e-12 {
                    let t = (prev_d / denom).clamp(0.0, 1.0);
                    out.push([prev[0] + t * (curr[0] - prev[0]), prev[1] + t * (curr[1] - prev[1])]);
                }
            }
            out.push(curr);
        } else if prev_in {
            let denom = prev_d - curr_d;
            if denom.abs() > 1e-12 {
                let t = (prev_d / denom).clamp(0.0, 1.0);
                out.push([prev[0] + t * (curr[0] - prev[0]), prev[1] + t * (curr[1] - prev[1])]);
            }
        }
        prev = curr;
        prev_d = curr_d;
        prev_in = curr_in;
    }
    // Remove near-duplicate vertices produced at exact corner intersections.
    let mut cleaned: Vec<[f64; 2]> = Vec::with_capacity(out.len());
    for pt in out {
        if cleaned.last().is_none_or(|last| (last[0] - pt[0]).abs() > 1e-3 || (last[1] - pt[1]).abs() > 1e-3) {
            cleaned.push(pt);
        }
    }
    while let (Some(&first), Some(&last)) = (cleaned.first(), cleaned.last()) {
        if cleaned.len() > 1 && (first[0] - last[0]).abs() <= 1e-3 && (first[1] - last[1]).abs() <= 1e-3 {
            cleaned.pop();
        } else {
            break;
        }
    }
    cleaned
}

/// Build the initial convex ball around `(0, 0)` with radius `limit_nm` for `metric`.
fn initial_ball(limit_nm: f64, metric: Metric) -> Vec<[f64; 2]> {
    match metric {
        Metric::Manhattan => vec![[limit_nm, 0.0], [0.0, limit_nm], [-limit_nm, 0.0], [0.0, -limit_nm]],
        Metric::Octilinear => {
            let d = limit_nm / SQRT_2;
            vec![[limit_nm, 0.0], [d, d], [0.0, limit_nm], [-d, d], [-limit_nm, 0.0], [-d, -d], [0.0, -limit_nm], [d, -d]]
        }
    }
}

/// Clip `polygon` (in coordinates relative to `origin_ref`) against one constraint's metric ball.
fn clip_metric_ball(mut polygon: Vec<[f64; 2]>, cx: f64, cy: f64, limit_nm: f64, metric: Metric) -> Vec<[f64; 2]> {
    match metric {
        Metric::Manhattan => {
            for (nx, ny) in [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)] {
                polygon = clip_half_plane(&polygon, nx, ny, limit_nm + nx * cx + ny * cy);
                if polygon.is_empty() {
                    break;
                }
            }
        }
        Metric::Octilinear => {
            let k = SQRT_2 - 1.0;
            for (nx, ny) in [(1.0, k), (k, 1.0), (-k, 1.0), (-1.0, k), (-1.0, -k), (-k, -1.0), (k, -1.0), (1.0, -k)] {
                polygon = clip_half_plane(&polygon, nx, ny, limit_nm + nx * cx + ny * cy);
                if polygon.is_empty() {
                    break;
                }
            }
        }
    }
    polygon
}

/// Compute the convex feasible placement region for the footprint origin at `(rotation, bottom)`.
/// Returns `None` when the intersection is empty.
fn intersect_regions(constraints: &[ResolvedLimit], pose: Pose, metric: Metric) -> Option<Vec<Point>> {
    let first = constraints.first()?;
    let center_of = |limit: &ResolvedLimit| -> (i128, i128) {
        let offset = placed_point(Point { x_nm: 0, y_nm: 0 }, pose.rotation, pose.bottom(), limit.near_local);
        (i128::from(limit.far_position.x_nm) - i128::from(offset.x_nm), i128::from(limit.far_position.y_nm) - i128::from(offset.y_nm))
    };
    let (ref_x, ref_y) = center_of(first);
    let mut polygon = initial_ball(first.max_length_nm as f64, metric);
    for limit in &constraints[1..] {
        let (cx, cy) = center_of(limit);
        let rel_x = (cx - ref_x) as f64;
        let rel_y = (cy - ref_y) as f64;
        polygon = clip_metric_ball(polygon, rel_x, rel_y, limit.max_length_nm as f64, metric);
        if polygon.is_empty() {
            return None;
        }
    }
    let mut points: Vec<Point> = Vec::with_capacity(polygon.len());
    for pt in polygon {
        let x_nm = (ref_x + pt[0].round() as i128).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        let y_nm = (ref_y + pt[1].round() as i128).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        let point = Point { x_nm, y_nm };
        if points.last().copied() != Some(point) {
            points.push(point);
        }
    }
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    if points.is_empty() { None } else { Some(points) }
}

/// Evaluate `constraints` at `pose` under `metric` and assemble the report.
fn evaluate_report(
    board: Uuid,
    footprint: String,
    reference: Option<String>,
    metric: Metric,
    pose: Pose,
    constraints: Resolution,
    warnings: Vec<String>,
) -> GuideReport {
    let overflow = matches!(constraints, Resolution::Overflow);
    let constraints = match constraints {
        Resolution::Complete(limits) => limits,
        Resolution::Overflow => Vec::new(),
    };
    if constraints.is_empty() {
        return GuideReport {
            version: REPORT_VERSION,
            board,
            footprint,
            reference,
            metric,
            basis: ESTIMATED_BASIS,
            pose,
            status: if overflow { GuideStatus::TooManyLimits } else { GuideStatus::NoLimits },
            pass: !overflow,
            min_margin_nm: None,
            region: None,
            reason: Some(if overflow {
                format!("More than {MAX_LIMITS} pad-pair limits apply; placement was not evaluated.")
            } else {
                "No active maximum length limits apply to this footprint.".into()
            }),
            limits: Vec::new(),
            warnings,
        };
    }

    let mut region = intersect_regions(&constraints, pose, metric);
    let mut results = Vec::with_capacity(constraints.len());
    let mut min_margin_nm: Option<i64> = None;
    let mut all_pass = true;
    for limit in constraints {
        let near_position = placed_point(pose.at, pose.rotation, pose.bottom(), limit.near_local);
        let estimated_length_nm = metric_distance_nm(near_position, limit.far_position, metric);
        let margin_nm = limit.max_length_nm.saturating_sub(estimated_length_nm);
        let pass = margin_nm >= 0;
        all_pass &= pass;
        min_margin_nm = Some(min_margin_nm.map_or(margin_nm, |current| current.min(margin_nm)));
        results.push(LimitResult {
            net: limit.net,
            net_name: limit.net_name,
            near_pad: limit.near_pad,
            near_position,
            far_footprint: limit.far_footprint,
            far_reference: limit.far_reference,
            far_pad: limit.far_pad,
            far_position: limit.far_position,
            max_length_nm: limit.max_length_nm,
            estimated_length_nm,
            margin_nm,
            pass,
        });
    }

    if region.is_none() && all_pass {
        // The evaluated pose satisfies every rounded constraint even though the continuous
        // intersection collapsed to a sub-nanometre point.
        region = Some(vec![pose.at]);
    }

    let (status, pass, reason) = match &region {
        None => (
            GuideStatus::Unreachable,
            false,
            Some("No placement position satisfies all maximum length limits simultaneously at this rotation and side.".into()),
        ),
        Some(_) if all_pass => (GuideStatus::Pass, true, None),
        Some(_) => (GuideStatus::Fail, false, None),
    };

    GuideReport {
        version: REPORT_VERSION,
        board,
        footprint,
        reference,
        metric,
        basis: ESTIMATED_BASIS,
        pose,
        status,
        pass,
        min_margin_nm,
        region,
        reason,
        limits: results,
        warnings,
    }
}

impl BoardView<'_> {
    /// Compute the placement length guide for `footprint` using its authored `max_length_nm`
    /// limits on this board snapshot. `pose` overrides the footprint's stored placement when
    /// previewing a drag, rotation, or side flip.
    pub fn placement_length_guide(self, footprint: &str, metric: Metric, pose: Option<Pose>) -> Result<GuideReport, CommandError> {
        let placement = self.placement(footprint).ok_or_else(|| CommandError::NotFound(format!("unknown footprint `{footprint}`")))?;
        let pose =
            pose.unwrap_or_else(|| Pose::from_placement(Point { x_nm: placement.x_nm, y_nm: placement.y_nm }, placement.rotation, placement.bottom));
        let reference = self.footprint(footprint).map(|fp| fp.reference.into_owned());
        let (constraints, warnings) = resolve_authored_limits(self.project(), self, placement, footprint);
        Ok(evaluate_report(self.target.board, footprint.to_owned(), reference, metric, pose, constraints, warnings))
    }
}

impl Session {
    /// Answer `pcb.placement_length_guide` without changing revision, history, or saved bytes.
    pub(crate) fn placement_length_guide_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let footprint = params.get("footprint").and_then(Value::as_str).ok_or_else(|| CommandError::InvalidParams("footprint is required".into()))?;
        let placement = view.placement(footprint).ok_or_else(|| CommandError::NotFound(format!("unknown footprint `{footprint}`")))?;
        let metric = match params.get("metric").and_then(Value::as_str) {
            None => Metric::Manhattan,
            Some(text) => Metric::parse(text).ok_or_else(|| CommandError::InvalidParams("metric must be manhattan or octilinear".into()))?,
        };
        let pose = parse_pose(placement, params.get("pose"))?;
        let reference = view.footprint(footprint).map(|fp| fp.reference.into_owned());
        let (constraints, warnings) = match params.get("limits").and_then(Value::as_array) {
            Some(raw_limits) => (Resolution::Complete(resolve_explicit_limits(project, view, placement, footprint, raw_limits)?), Vec::new()),
            None => resolve_authored_limits(project, view, placement, footprint),
        };
        let report = evaluate_report(board.board, footprint.to_owned(), reference, metric, pose, constraints, warnings);
        let value = serde_json::to_value(&report).map_err(|error| CommandError::Unavailable(error.to_string()))?;
        Ok(json!({"revision": self.revision(), "placement_length_guide": value}))
    }
}

#[cfg(test)]
mod tests;
