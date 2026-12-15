//! 3D model alignment helpers (`model.align_face`, `model.align_two_points`, `model.align_auto`).
//!
//! Each helper is a read-only geometric solver that returns a canonical [`Alignment`]
//! (`offset` in whole nanometres within `±MAX_ORIGIN_OFFSET_NM`, `rotation_mdeg` in whole
//! millidegrees `0..360_000` with intrinsic `Rx · Ry · Rz` order) along with the composed
//! [`Transform`] (`A` and `A · F`). Neither project state nor history is modified.

use std::sync::Arc;

use pcbcraft_geometry::Transform;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Command, CommandError, Param, ParamKind, Project,
    board::{
        definition::FootprintDefinition,
        model_pose::{model_to_footprint_transform, transform_to_json},
    },
    library::{
        parts::{Alignment, FULL_TURN_MDEG, MAX_ORIGIN_OFFSET_NM, PointNm, Reference, RotationMdeg, SourceFrame},
        sources::{Catalog, ModelAssetLookup},
    },
    part_instances::model_storage::ModelMode,
    persistence::assets,
};

/// Seat a chosen planar face of a 3D model onto the board seating plane (`Z = 0` by default).
pub const ALIGN_FACE: &str = "model.align_face";
/// Register two points on a 3D model onto two target points in the footprint's model frame.
pub const ALIGN_TWO_POINTS: &str = "model.align_two_points";
/// Automatically seat, center and orient a 3D model onto a footprint from bounds or STEP geometry.
pub const ALIGN_AUTO: &str = "model.align_auto";

/// Shared command descriptors for the three 3D model alignment helpers.
pub(crate) const COMMANDS: [Command; 3] = [
    Command {
        id: ALIGN_FACE,
        title: "Align Model Face",
        summary: "Compute a canonical package model alignment that rotates a chosen model face normal onto the target seating normal (default -Z, pointing down onto the board) and seats the face onto Z = 0 (or target_z_nm / target_point_nm). Composes cleanly with an optional source_frame. Edits nothing.",
        params: &[
            Param {
                name: "point_nm",
                required: true,
                summary: "A 3D point on the chosen face in nanometres ({x_nm, y_nm, z_nm})",
                kind: ParamKind::ModelPoint3d,
            },
            Param {
                name: "normal",
                required: true,
                summary: "Non-zero outward normal vector [nx, ny, nz] of the chosen face",
                kind: ParamKind::ModelVector3,
            },
            Param {
                name: "source_frame",
                required: false,
                summary: "Optional model record source_frame applied before alignment",
                kind: ParamKind::ModelSourceFrame,
            },
            Param {
                name: "target_normal",
                required: false,
                summary: "Target outward normal [nx, ny, nz] in the footprint model frame (default [0, 0, -1])",
                kind: ParamKind::ModelVector3,
            },
            Param {
                name: "target_z_nm",
                required: false,
                summary: "Target seating plane Z in nanometres (default 0)",
                kind: ParamKind::ModelOffsetAxisNm,
            },
            Param {
                name: "target_point_nm",
                required: false,
                summary: "Optional full 3D target point in nanometres (aligns X, Y and Z instead of Z only)",
                kind: ParamKind::ModelPoint3d,
            },
            Param {
                name: "in_plane_rotation_mdeg",
                required: false,
                summary: "Optional Z rotation in whole millidegrees (0..359999) applied after seating",
                kind: ParamKind::ModelAngleMdeg,
            },
        ],
    },
    Command {
        id: ALIGN_TWO_POINTS,
        title: "Align Model Two Points",
        summary: "Compute a canonical package model alignment registering two model points (such as two pin tips) onto two target points in the footprint model frame (such as two pad centers). Preserves Z-up yaw when both pairs share Z delta, reports pitch mismatch and per-point residuals, and composes with an optional source_frame. Edits nothing.",
        params: &[
            Param {
                name: "model_points",
                required: true,
                summary: "Two distinct 3D points on the model in nanometres",
                kind: ParamKind::ModelPoint3dPair,
            },
            Param {
                name: "target_points",
                required: true,
                summary: "Two distinct corresponding target points in the footprint model frame in nanometres",
                kind: ParamKind::ModelPoint3dPair,
            },
            Param {
                name: "source_frame",
                required: false,
                summary: "Optional model record source_frame applied to model_points before alignment",
                kind: ParamKind::ModelSourceFrame,
            },
            Param {
                name: "anchor",
                required: false,
                summary: "How pitch mismatch is distributed: midpoint (default, splits symmetrically) or first (pins point 1 to 0 nm)",
                kind: ParamKind::ModelAlignAnchor,
            },
        ],
    },
    Command {
        id: ALIGN_AUTO,
        title: "Auto-Align Model",
        summary: "Compute a canonical package model alignment that seats the model bottom onto Z = 0, centers its XY bounds on the footprint, and picks the best 90-degree Z orientation from aspect ratio and optional pin-1 correspondence. Accepts explicit bounds or resolves a placed board footprint and STEP model. Edits nothing.",
        params: &[
            Param {
                name: "board",
                required: false,
                summary: "Optional board UUID when resolving footprint bounds or a bound model",
                kind: ParamKind::BoardId,
            },
            Param { name: "footprint", required: false, summary: "Optional placed footprint ID on the open board", kind: ParamKind::FootprintId },
            Param {
                name: "model",
                required: false,
                summary: "Optional exact model record reference ({library, id, revision}) to read STEP bounds from",
                kind: ParamKind::ModelReference,
            },
            Param {
                name: "model_bounds",
                required: false,
                summary: "Optional explicit model 3D bounding box {min_nm, max_nm} in nanometres",
                kind: ParamKind::ModelBounds3d,
            },
            Param {
                name: "footprint_bounds",
                required: false,
                summary: "Optional explicit footprint XY bounds {min_x_nm, max_x_nm, min_y_nm, max_y_nm} in the footprint model frame",
                kind: ParamKind::ModelFootprintBounds,
            },
            Param {
                name: "source_frame",
                required: false,
                summary: "Optional model record source_frame applied before alignment",
                kind: ParamKind::ModelSourceFrame,
            },
            Param {
                name: "model_pin1_nm",
                required: false,
                summary: "Optional pin-1 landmark point on the model in nanometres for polarity selection",
                kind: ParamKind::ModelPoint3d,
            },
            Param {
                name: "footprint_pin1_nm",
                required: false,
                summary: "Optional pin-1 target XY point {x_nm, y_nm} in the footprint model frame",
                kind: ParamKind::ModelPoint2d,
            },
            Param {
                name: "target_z_nm",
                required: false,
                summary: "Target seating plane Z in nanometres (default 0)",
                kind: ParamKind::ModelOffsetAxisNm,
            },
        ],
    },
];

/// JSON schema for a 3D nanometre point within `±MAX_ORIGIN_OFFSET_NM`.
pub(crate) fn point3d_schema() -> Value {
    let axis = axis_nm_schema();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["x_nm", "y_nm", "z_nm"],
        "properties": {"x_nm": axis, "y_nm": axis, "z_nm": axis}
    })
}

/// JSON schema for a 2D nanometre point within `±MAX_ORIGIN_OFFSET_NM`.
pub(crate) fn point2d_schema() -> Value {
    let axis = axis_nm_schema();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["x_nm", "y_nm"],
        "properties": {"x_nm": axis, "y_nm": axis}
    })
}

/// JSON schema for one bounded nanometre axis (`±100 mm`).
pub(crate) fn axis_nm_schema() -> Value {
    json!({"type": "integer", "minimum": -MAX_ORIGIN_OFFSET_NM, "maximum": MAX_ORIGIN_OFFSET_NM})
}

/// JSON schema for a 3D numeric vector `[nx, ny, nz]`.
pub(crate) fn vector3_schema() -> Value {
    json!({"type": "array", "minItems": 3, "maxItems": 3, "items": {"type": "number"}})
}

/// JSON schema for a pair of 3D nanometre points.
pub(crate) fn point3d_pair_schema() -> Value {
    json!({"type": "array", "minItems": 2, "maxItems": 2, "items": point3d_schema()})
}

/// JSON schema for an optional canonical `SourceFrame`.
pub(crate) fn source_frame_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "up_axis": {"type": "string", "enum": ["y"]},
            "origin_offset": point3d_schema()
        }
    })
}

/// JSON schema for a 3D bounding box `{min_nm, max_nm}`.
pub(crate) fn bounds3d_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["min_nm", "max_nm"],
        "properties": {"min_nm": point3d_schema(), "max_nm": point3d_schema()}
    })
}

/// JSON schema for 2D footprint bounds `{min_x_nm, max_x_nm, min_y_nm, max_y_nm}`.
pub(crate) fn footprint_bounds_schema() -> Value {
    let axis = axis_nm_schema();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["min_x_nm", "max_x_nm", "min_y_nm", "max_y_nm"],
        "properties": {"min_x_nm": axis, "max_x_nm": axis, "min_y_nm": axis, "max_y_nm": axis}
    })
}

/// JSON schema for an exact model record reference `{library, id, revision}`.
pub(crate) fn model_reference_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["library", "id", "revision"],
        "properties": {
            "library": {"type": "string", "minLength": 1, "maxLength": 64},
            "id": {"type": "string", "minLength": 1, "maxLength": 64},
            "revision": {"type": "integer", "minimum": 1}
        }
    })
}

pub(crate) fn valid_point3d(value: &Value) -> bool {
    serde_json::from_value::<PointNm>(value.clone())
        .is_ok_and(|p| [p.x_nm, p.y_nm, p.z_nm].iter().all(|v| (-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(v)))
}

pub(crate) fn valid_point2d(value: &Value) -> bool {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Point2d {
        x_nm: i64,
        y_nm: i64,
    }
    serde_json::from_value::<Point2d>(value.clone())
        .is_ok_and(|p| [p.x_nm, p.y_nm].iter().all(|v| (-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(v)))
}

pub(crate) fn valid_vector3(value: &Value) -> bool {
    serde_json::from_value::<[f64; 3]>(value.clone()).is_ok_and(|v| v.iter().all(|x| x.is_finite()))
}

pub(crate) fn valid_point3d_pair(value: &Value) -> bool {
    value.as_array().is_some_and(|items| items.len() == 2 && items.iter().all(valid_point3d))
}

pub(crate) fn valid_source_frame(value: &Value) -> bool {
    serde_json::from_value::<SourceFrame>(value.clone()).is_ok_and(|sf| {
        if sf.up_axis.is_none() && sf.origin_offset.is_none() {
            return false;
        }
        sf.origin_offset.is_none_or(|o| {
            let axes = [o.x_nm, o.y_nm, o.z_nm];
            axes != [0, 0, 0] && axes.iter().all(|v| (-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(v))
        })
    })
}

pub(crate) fn valid_bounds3d(value: &Value) -> bool {
    serde_json::from_value::<Bounds3d>(value.clone()).is_ok_and(|b| {
        let valid_axis = |v: i64| (-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(&v);
        valid_axis(b.min_nm.x_nm)
            && valid_axis(b.min_nm.y_nm)
            && valid_axis(b.min_nm.z_nm)
            && valid_axis(b.max_nm.x_nm)
            && valid_axis(b.max_nm.y_nm)
            && valid_axis(b.max_nm.z_nm)
            && b.min_nm.x_nm <= b.max_nm.x_nm
            && b.min_nm.y_nm <= b.max_nm.y_nm
            && b.min_nm.z_nm <= b.max_nm.z_nm
    })
}

pub(crate) fn valid_footprint_bounds(value: &Value) -> bool {
    serde_json::from_value::<FootprintBounds>(value.clone()).is_ok_and(|b| {
        let valid_axis = |v: i64| (-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(&v);
        valid_axis(b.min_x_nm)
            && valid_axis(b.max_x_nm)
            && valid_axis(b.min_y_nm)
            && valid_axis(b.max_y_nm)
            && b.min_x_nm <= b.max_x_nm
            && b.min_y_nm <= b.max_y_nm
    })
}

pub(crate) fn valid_model_reference(value: &Value) -> bool {
    serde_json::from_value::<Reference>(value.clone()).is_ok_and(|r| r.validate().is_ok())
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bounds3d {
    min_nm: PointNm,
    max_nm: PointNm,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FootprintBounds {
    min_x_nm: i64,
    max_x_nm: i64,
    min_y_nm: i64,
    max_y_nm: i64,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Point2dNm {
    x_nm: i64,
    y_nm: i64,
}

/// Dispatch one of the three `model.align_*` commands.
pub(crate) fn execute(id: &str, params: &Value, project: Option<&Project>, libraries: &Catalog) -> Result<Value, CommandError> {
    match id {
        ALIGN_FACE => align_face(params),
        ALIGN_TWO_POINTS => align_two_points(params),
        ALIGN_AUTO => align_auto(params, project, libraries),
        _ => Err(CommandError::Unknown(id.to_owned())),
    }
}

fn align_face(params: &Value) -> Result<Value, CommandError> {
    let point: PointNm = parse_field(params, "point_nm")?;
    let raw_normal: [f64; 3] = parse_field(params, "normal")?;
    let source_frame: Option<SourceFrame> = parse_optional(params, "source_frame")?;
    let target_normal_raw: [f64; 3] = parse_optional(params, "target_normal")?.unwrap_or([0.0, 0.0, -1.0]);
    let target_z_nm: i64 = parse_optional(params, "target_z_nm")?.unwrap_or(0);
    let target_point: Option<PointNm> = parse_optional(params, "target_point_nm")?;
    let in_plane_mdeg: u32 = parse_optional(params, "in_plane_rotation_mdeg")?.unwrap_or(0);

    let sf_tf = source_frame.as_ref().map_or(Transform::IDENTITY, SourceFrame::to_transform);
    let p_model = sf_tf.apply_point_nm([point.x_nm, point.y_nm, point.z_nm]);
    let n_src = normalize(sf_tf.apply_vector(raw_normal))
        .ok_or_else(|| CommandError::InvalidParams("`normal` must be a finite non-zero 3D vector.".into()))?;
    let n_dst =
        normalize(target_normal_raw).ok_or_else(|| CommandError::InvalidParams("`target_normal` must be a finite non-zero 3D vector.".into()))?;

    let mut axes = rotation_between_normals(n_src, n_dst);
    if in_plane_mdeg != 0 {
        let spin = RotationMdeg { x: 0, y: 0, z: in_plane_mdeg }.to_axes();
        axes = mat_mul(spin, axes);
    }
    let rotation_mdeg = rotation_axes_to_mdeg(axes);
    let quantized_axes = rotation_mdeg.to_axes();
    let p_rot = apply_axes(quantized_axes, p_model.map(|v| v as f64));

    let offset = if let Some(target) = target_point {
        PointNm {
            x_nm: target.x_nm.saturating_sub(p_rot[0].round() as i64),
            y_nm: target.y_nm.saturating_sub(p_rot[1].round() as i64),
            z_nm: target.z_nm.saturating_sub(p_rot[2].round() as i64),
        }
    } else {
        PointNm { x_nm: 0, y_nm: 0, z_nm: target_z_nm.saturating_sub(p_rot[2].round() as i64) }
    };

    let alignment = Alignment::new(offset, rotation_mdeg).map_err(CommandError::InvalidParams)?;
    let align_tf = alignment.as_ref().map_or(Transform::IDENTITY, Alignment::to_transform);
    let composed = model_to_footprint_transform(alignment.as_ref(), source_frame.as_ref());
    let final_normal = apply_axes(quantized_axes, n_src);
    let normal_error_mdeg = (dot(final_normal, n_dst).clamp(-1.0, 1.0).acos().to_degrees() * 1000.0).round() as u32;
    let seated_point = align_tf.apply_point_nm(p_model);

    Ok(json!({
        "alignment": alignment,
        "transform": transform_to_json(&align_tf),
        "composed_with_source_frame": transform_to_json(&composed),
        "normal_error_mdeg": normal_error_mdeg,
        "seated_z_nm": seated_point[2],
        "seated_point_nm": {"x_nm": seated_point[0], "y_nm": seated_point[1], "z_nm": seated_point[2]},
    }))
}

fn align_two_points(params: &Value) -> Result<Value, CommandError> {
    let model_pts: [PointNm; 2] = parse_field(params, "model_points")?;
    let target_pts: [PointNm; 2] = parse_field(params, "target_points")?;
    let source_frame: Option<SourceFrame> = parse_optional(params, "source_frame")?;
    let anchor: String = parse_optional(params, "anchor")?.unwrap_or_else(|| "midpoint".to_owned());
    if anchor != "midpoint" && anchor != "first" {
        return Err(CommandError::InvalidParams("`anchor` must be `midpoint` or `first`.".into()));
    }

    let sf_tf = source_frame.as_ref().map_or(Transform::IDENTITY, SourceFrame::to_transform);
    let m = [
        sf_tf.apply_point_nm([model_pts[0].x_nm, model_pts[0].y_nm, model_pts[0].z_nm]),
        sf_tf.apply_point_nm([model_pts[1].x_nm, model_pts[1].y_nm, model_pts[1].z_nm]),
    ];
    let t = [[target_pts[0].x_nm, target_pts[0].y_nm, target_pts[0].z_nm], [target_pts[1].x_nm, target_pts[1].y_nm, target_pts[1].z_nm]];

    let dm = [0, 1, 2].map(|i| (m[1][i] - m[0][i]) as f64);
    let dt = [0, 1, 2].map(|i| (t[1][i] - t[0][i]) as f64);
    let dm_len = vec_len(dm);
    let dt_len = vec_len(dt);
    if dm_len < 1.0 {
        return Err(CommandError::InvalidParams("`model_points` must be two distinct points.".into()));
    }
    if dt_len < 1.0 {
        return Err(CommandError::InvalidParams("`target_points` must be two distinct points.".into()));
    }

    let dm_xy = dm[0].hypot(dm[1]);
    let dt_xy = dt[0].hypot(dt[1]);
    let rotation_mdeg = if (dm[2] - dt[2]).abs() <= 1.0 && dm_xy >= 1.0 && dt_xy >= 1.0 {
        let yaw = dt[1].atan2(dt[0]) - dm[1].atan2(dm[0]);
        let z = radians_to_mdeg(yaw);
        RotationMdeg { x: 0, y: 0, z }
    } else {
        let n_m = normalize(dm).ok_or_else(|| CommandError::InvalidParams("`model_points` must be distinct.".into()))?;
        let n_t = normalize(dt).ok_or_else(|| CommandError::InvalidParams("`target_points` must be distinct.".into()))?;
        rotation_axes_to_mdeg(rotation_between_normals(n_m, n_t))
    };

    let quantized_axes = rotation_mdeg.to_axes();
    let rm0 = apply_axes(quantized_axes, m[0].map(|v| v as f64));
    let rm1 = apply_axes(quantized_axes, m[1].map(|v| v as f64));
    let offset_arr = if anchor == "first" {
        [0, 1, 2].map(|i| t[0][i].saturating_sub(rm0[i].round() as i64))
    } else {
        [0, 1, 2].map(|i| {
            let sum_t = (t[0][i] as f64) + (t[1][i] as f64);
            let sum_rm = rm0[i] + rm1[i];
            ((sum_t - sum_rm) * 0.5).round() as i64
        })
    };
    let offset = PointNm { x_nm: offset_arr[0], y_nm: offset_arr[1], z_nm: offset_arr[2] };

    let alignment = Alignment::new(offset, rotation_mdeg).map_err(CommandError::InvalidParams)?;
    let align_tf = alignment.as_ref().map_or(Transform::IDENTITY, Alignment::to_transform);
    let composed = model_to_footprint_transform(alignment.as_ref(), source_frame.as_ref());

    let p0 = align_tf.apply_point_nm(m[0]);
    let p1 = align_tf.apply_point_nm(m[1]);
    let residual = |a: [i64; 3], b: [i64; 3]| -> i64 {
        let d = [0, 1, 2].map(|i| (a[i] - b[i]) as f64);
        vec_len(d).round() as i64
    };
    let r0 = residual(p0, t[0]);
    let r1 = residual(p1, t[1]);
    let distance_mismatch_nm = (dt_len - dm_len).abs().round() as i64;

    Ok(json!({
        "alignment": alignment,
        "transform": transform_to_json(&align_tf),
        "composed_with_source_frame": transform_to_json(&composed),
        "anchor": anchor,
        "distance_mismatch_nm": distance_mismatch_nm,
        "residuals_nm": [r0, r1],
        "max_residual_nm": r0.max(r1),
    }))
}

fn align_auto(params: &Value, project: Option<&Project>, libraries: &Catalog) -> Result<Value, CommandError> {
    let explicit_model_bounds: Option<Bounds3d> = parse_optional(params, "model_bounds")?;
    let explicit_fp_bounds: Option<FootprintBounds> = parse_optional(params, "footprint_bounds")?;
    let mut source_frame: Option<SourceFrame> = parse_optional(params, "source_frame")?;
    let model_pin1: Option<PointNm> = parse_optional(params, "model_pin1_nm")?;
    let mut fp_pin1: Option<Point2dNm> = parse_optional(params, "footprint_pin1_nm")?;
    let target_z_nm: i64 = parse_optional(params, "target_z_nm")?.unwrap_or(0);
    let footprint_id: Option<String> = parse_optional(params, "footprint")?;
    let board_id: Option<String> = parse_optional(params, "board")?;
    let model_ref: Option<Reference> = parse_optional(params, "model")?;

    let mut resolved_fp_bounds = explicit_fp_bounds;
    let mut resolved_model_bounds =
        explicit_model_bounds.map(|b| ([b.min_nm.x_nm, b.min_nm.y_nm, b.min_nm.z_nm], [b.max_nm.x_nm, b.max_nm.y_nm, b.max_nm.z_nm]));

    // Resolve footprint bounds (and optionally bound STEP model) from an open project board.
    if let Some(fp_id) = footprint_id.as_deref() {
        let project = project.ok_or_else(|| CommandError::Unavailable("open a project to resolve a placed footprint".into()))?;
        let target = project.resolve_board(board_id.as_deref())?;
        let board = project.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board ID".into()))?;
        let numeric = fp_id
            .strip_prefix("footprint-")
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| CommandError::InvalidParams("invalid footprint ID".into()))?;
        let placed = project
            .board
            .footprints()
            .iter()
            .find(|f| f.id == numeric)
            .ok_or_else(|| CommandError::NotFound(format!("unknown footprint {fp_id}")))?;
        if resolved_fp_bounds.is_none() {
            let def = project
                .board
                .definition_for(placed)
                .ok_or_else(|| CommandError::Unavailable(format!("footprint {fp_id} has no pinned footprint definition")))?;
            let (bounds, pad1) = footprint_definition_model_bounds(def)?;
            resolved_fp_bounds = Some(bounds);
            if fp_pin1.is_none() {
                fp_pin1 = pad1;
            }
        }
        if resolved_model_bounds.is_none() && model_ref.is_none() {
            let resolver = libraries.model_asset_resolver();
            let (resolved, bytes) = board
                .footprint_model_with_bytes(fp_id, Some(&resolver))
                .ok_or_else(|| CommandError::NotFound(format!("unknown footprint {fp_id}")))?;
            let bytes = bytes.ok_or_else(|| {
                CommandError::Unavailable(
                    resolved.reason.unwrap_or_else(|| format!("footprint {fp_id} has no readable bound 3D model ({})", resolved.state.as_str())),
                )
            })?;
            if source_frame.is_none() {
                source_frame = resolved.source_frame;
            }
            resolved_model_bounds = Some(step_bounding_box(&bytes)?);
        }
    }

    // Resolve explicit model reference from pinned project models or installed libraries when model_bounds omitted.
    if resolved_model_bounds.is_none()
        && let Some(reference) = model_ref.as_ref()
    {
        let (record, bytes) = resolve_model_bytes(reference, project, libraries)?;
        if source_frame.is_none() {
            source_frame = record.source_frame;
        }
        resolved_model_bounds = Some(step_bounding_box(&bytes)?);
    }

    let (raw_min, raw_max) = resolved_model_bounds.ok_or_else(|| {
        CommandError::InvalidParams("provide `model_bounds`, `model`, or a placed `footprint` with a readable bound 3D model.".into())
    })?;
    let fp = resolved_fp_bounds
        .ok_or_else(|| CommandError::InvalidParams("provide `footprint_bounds` or a placed `footprint` on the open board.".into()))?;

    let sf_tf = source_frame.as_ref().map_or(Transform::IDENTITY, SourceFrame::to_transform);
    let (model_min, model_max) = transform_bounds(&sf_tf, raw_min, raw_max);
    let model_pin1_tf = model_pin1.map(|p| sf_tf.apply_point_nm([p.x_nm, p.y_nm, p.z_nm]));

    let fp_w = (fp.max_x_nm - fp.min_x_nm) as f64;
    let fp_d = (fp.max_y_nm - fp.min_y_nm) as f64;
    let fp_cx = (fp.min_x_nm as f64 + fp.max_x_nm as f64) * 0.5;
    let fp_cy = (fp.min_y_nm as f64 + fp.max_y_nm as f64) * 0.5;

    struct AutoChoice {
        deg: u32,
        aspect_err: f64,
        pin1_err: f64,
        rmin: [i64; 3],
        rmax: [i64; 3],
    }

    let mut best_choice: Option<AutoChoice> = None;
    for deg in [0_u32, 90, 180, 270] {
        let mdeg = deg * 1000;
        let rot = Transform { axes: RotationMdeg { x: 0, y: 0, z: mdeg }.to_axes(), translation_nm: [0; 3] };
        let (rmin, rmax) = transform_bounds(&rot, model_min, model_max);
        let rw = (rmax[0] - rmin[0]) as f64;
        let rd = (rmax[1] - rmin[1]) as f64;
        let aspect_err = (rw - fp_w).abs() + (rd - fp_d).abs();
        let pin1_err = if let (Some(mp1), Some(fp1)) = (model_pin1_tf, fp_pin1) {
            let rcx = (rmin[0] as f64 + rmax[0] as f64) * 0.5;
            let rcy = (rmin[1] as f64 + rmax[1] as f64) * 0.5;
            let rp1 = rot.apply_point_nm(mp1);
            let dx = (rp1[0] as f64 - rcx) - (fp1.x_nm as f64 - fp_cx);
            let dy = (rp1[1] as f64 - rcy) - (fp1.y_nm as f64 - fp_cy);
            dx.hypot(dy)
        } else {
            0.0
        };
        let is_better = match &best_choice {
            None => true,
            Some(best) => {
                if (aspect_err - best.aspect_err).abs() > 1.0 {
                    aspect_err < best.aspect_err
                } else {
                    pin1_err + 1.0 < best.pin1_err
                }
            }
        };
        if is_better {
            best_choice = Some(AutoChoice { deg, aspect_err, pin1_err, rmin, rmax });
        }
    }

    let AutoChoice { deg: best_deg, rmin, rmax, .. } =
        best_choice.ok_or_else(|| CommandError::InvalidParams("could not determine model orientation".into()))?;
    let rcx = (rmin[0] as f64 + rmax[0] as f64) * 0.5;
    let rcy = (rmin[1] as f64 + rmax[1] as f64) * 0.5;
    let offset = PointNm { x_nm: (fp_cx - rcx).round() as i64, y_nm: (fp_cy - rcy).round() as i64, z_nm: target_z_nm.saturating_sub(rmin[2]) };
    let rotation_mdeg = RotationMdeg { x: 0, y: 0, z: best_deg * 1000 };
    let alignment = Alignment::new(offset, rotation_mdeg).map_err(CommandError::InvalidParams)?;
    let align_tf = alignment.as_ref().map_or(Transform::IDENTITY, Alignment::to_transform);
    let composed = model_to_footprint_transform(alignment.as_ref(), source_frame.as_ref());
    let (final_min, final_max) = transform_bounds(&align_tf, model_min, model_max);
    let size_mismatch_nm =
        [((final_max[0] - final_min[0]) - (fp.max_x_nm - fp.min_x_nm)).abs(), ((final_max[1] - final_min[1]) - (fp.max_y_nm - fp.min_y_nm)).abs()];

    Ok(json!({
        "alignment": alignment,
        "transform": transform_to_json(&align_tf),
        "composed_with_source_frame": transform_to_json(&composed),
        "rotation_deg": best_deg,
        "seated_z_nm": final_min[2],
        "size_mismatch_nm": size_mismatch_nm,
        "model_bounds_nm": {"min_nm": {"x_nm": final_min[0], "y_nm": final_min[1], "z_nm": final_min[2]}, "max_nm": {"x_nm": final_max[0], "y_nm": final_max[1], "z_nm": final_max[2]}},
        "footprint_bounds_nm": {"min_x_nm": fp.min_x_nm, "max_x_nm": fp.max_x_nm, "min_y_nm": fp.min_y_nm, "max_y_nm": fp.max_y_nm},
    }))
}

fn footprint_definition_model_bounds(def: &FootprintDefinition) -> Result<(FootprintBounds, Option<Point2dNm>), CommandError> {
    if def.pads.is_empty() {
        return Err(CommandError::InvalidParams("footprint definition has no pads to align against".into()));
    }
    let mut min_x = i64::MAX;
    let mut max_x = i64::MIN;
    let mut min_y = i64::MAX;
    let mut max_y = i64::MIN;
    let mut pad1 = None;
    for pad in &def.pads {
        // Model frame has +X = footprint +X and +Y = footprint -Y.
        let cx = pad.center.x_nm;
        let cy = pad.center.y_nm.saturating_neg();
        if pad.number == "1" && pad1.is_none() {
            pad1 = Some(Point2dNm { x_nm: cx, y_nm: cy });
        }
        let half_w = pad.width_nm / 2;
        let half_h = pad.height_nm / 2;
        let (dx, dy) = if pad.rotation % 180 == 90 { (half_h, half_w) } else { (half_w, half_h) };
        min_x = min_x.min(cx.saturating_sub(dx));
        max_x = max_x.max(cx.saturating_add(dx));
        min_y = min_y.min(cy.saturating_sub(dy));
        max_y = max_y.max(cy.saturating_add(dy));
    }
    Ok((FootprintBounds { min_x_nm: min_x, max_x_nm: max_x, min_y_nm: min_y, max_y_nm: max_y }, pad1))
}

fn resolve_model_bytes(
    reference: &Reference,
    project: Option<&Project>,
    libraries: &Catalog,
) -> Result<(Arc<crate::library::parts::ModelRecord>, Arc<[u8]>), CommandError> {
    let record = project
        .and_then(|p| p.pinned_models().get(reference).cloned())
        .or_else(|| {
            let key = crate::library::sources::Key {
                library: reference.library.clone(),
                kind: crate::library::sources::Kind::Model,
                id: reference.id.clone(),
                revision: reference.revision,
            };
            libraries.item(&key).ok().and_then(|item| item.model())
        })
        .ok_or_else(|| {
            CommandError::NotFound(format!("model record {}/{} r{} is not loaded or pinned", reference.library, reference.id, reference.revision))
        })?;

    if let Some(project) = project
        && project.model_storage.mode(reference) == ModelMode::Embed
    {
        let path = assets::model_asset_path(&record.geometry.sha256);
        if let Some(bytes) = project.asset_payloads.get(&path)
            && bytes.len() as u64 == record.geometry.size_bytes
            && format!("{:x}", Sha256::digest(bytes)) == record.geometry.sha256
        {
            return Ok((record, Arc::clone(bytes)));
        }
        return Err(CommandError::Unavailable(format!("embedded model asset `{path}` is missing or invalid")));
    }

    match libraries.model_asset_lookup(&record) {
        ModelAssetLookup::Found(bytes) => Ok((record, bytes)),
        ModelAssetLookup::HashMismatch(reason) | ModelAssetLookup::Unavailable(reason) => Err(CommandError::Unavailable(reason)),
    }
}

fn step_bounding_box(bytes: &[u8]) -> Result<([i64; 3], [i64; 3]), CommandError> {
    let read = pcbcraft_geometry::read_step(bytes).map_err(|e| CommandError::Unavailable(e.to_string()))?;
    if !read.refused.is_empty() {
        return Err(CommandError::Unavailable(format!("STEP reader refused {} solid item(s): {}", read.refused.len(), read.refused[0].message)));
    }
    let mut min = [i64::MAX; 3];
    let mut max = [i64::MIN; 3];
    let mut any = false;
    for placement in &read.placements {
        let body = read
            .bodies
            .get(placement.body)
            .ok_or_else(|| CommandError::Unavailable("STEP placement references missing body".into()))?
            .transformed(&placement.transform)
            .map_err(|e| CommandError::Unavailable(e.to_string()))?;
        let bbox = body.bounding_box().map_err(|e| CommandError::Unavailable(e.to_string()))?;
        for i in 0..3 {
            min[i] = min[i].min(bbox.min_nm[i]);
            max[i] = max[i].max(bbox.max_nm[i]);
        }
        any = true;
    }
    if !any {
        return Err(CommandError::Unavailable("STEP file contains no solid geometry".into()));
    }
    Ok((min, max))
}

fn transform_bounds(tf: &Transform, min: [i64; 3], max: [i64; 3]) -> ([i64; 3], [i64; 3]) {
    let mut out_min = [i64::MAX; 3];
    let mut out_max = [i64::MIN; 3];
    for &x in &[min[0], max[0]] {
        for &y in &[min[1], max[1]] {
            for &z in &[min[2], max[2]] {
                let p = tf.apply_point_nm([x, y, z]);
                for i in 0..3 {
                    out_min[i] = out_min[i].min(p[i]);
                    out_max[i] = out_max[i].max(p[i]);
                }
            }
        }
    }
    (out_min, out_max)
}

fn parse_field<T: for<'de> Deserialize<'de>>(params: &Value, name: &str) -> Result<T, CommandError> {
    let value = params.get(name).ok_or_else(|| CommandError::InvalidParams(format!("missing required parameter `{name}`")))?;
    serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(format!("invalid `{name}`: {error}")))
}

fn parse_optional<T: for<'de> Deserialize<'de>>(params: &Value, name: &str) -> Result<Option<T>, CommandError> {
    match params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            serde_json::from_value(value.clone()).map(Some).map_err(|error| CommandError::InvalidParams(format!("invalid `{name}`: {error}")))
        }
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn vec_len(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    if !v.iter().all(|x| x.is_finite()) {
        return None;
    }
    let len = vec_len(v);
    if len < 1e-9 {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

fn apply_axes(axes: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| v[0] * axes[0][i] + v[1] * axes[1][i] + v[2] * axes[2][i])
}

fn mat_mul(outer: [[f64; 3]; 3], inner: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    inner.map(|col| apply_axes(outer, col))
}

/// Minimal right-handed rotation matrix (column vectors) mapping unit vector `from` to `to`.
fn rotation_between_normals(from: [f64; 3], to: [f64; 3]) -> [[f64; 3]; 3] {
    let c = dot(from, to).clamp(-1.0, 1.0);
    if c > 1.0 - 1e-12 {
        return Transform::IDENTITY.axes;
    }
    if c < -1.0 + 1e-12 {
        // 180° flip about a deterministic perpendicular axis (prefer X, else Y).
        let candidate = if from[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let axis = normalize(cross(from, candidate)).unwrap_or([1.0, 0.0, 0.0]);
        return axis_angle_axes(axis, std::f64::consts::PI);
    }
    let axis = normalize(cross(from, to)).unwrap_or([0.0, 0.0, 1.0]);
    axis_angle_axes(axis, c.acos())
}

/// Rodrigues rotation matrix (column vectors) for unit `axis` and `angle` radians.
fn axis_angle_axes(axis: [f64; 3], angle: f64) -> [[f64; 3]; 3] {
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    let [ux, uy, uz] = axis;
    // Column j is R * e_j.
    [
        [t * ux * ux + c, t * ux * uy + s * uz, t * ux * uz - s * uy],
        [t * ux * uy - s * uz, t * uy * uy + c, t * uy * uz + s * ux],
        [t * ux * uz + s * uy, t * uy * uz - s * ux, t * uz * uz + c],
    ]
}

fn radians_to_mdeg(rad: f64) -> u32 {
    let mdeg = (rad.to_degrees() * 1000.0).round() as i64;
    mdeg.rem_euclid(i64::from(FULL_TURN_MDEG)) as u32
}

/// Decompose a right-handed rotation matrix `axes` (column vectors) into whole-millidegree
/// intrinsic XYZ angles `R = Rx(x) · Ry(y) · Rz(z)`.
fn rotation_axes_to_mdeg(axes: [[f64; 3]; 3]) -> RotationMdeg {
    // R[row][col] = axes[col][row]; R[0][2] = sin(y).
    let sb = axes[2][0].clamp(-1.0, 1.0);
    let b = sb.asin();
    let (a, c) = if sb.abs() < 1.0 - 1e-12 {
        ((-axes[2][1]).atan2(axes[2][2]), (-axes[1][0]).atan2(axes[0][0]))
    } else if sb > 0.0 {
        (axes[0][1].atan2(axes[1][1]), 0.0)
    } else {
        ((-axes[0][1]).atan2(axes[1][1]), 0.0)
    };
    RotationMdeg { x: radians_to_mdeg(a), y: radians_to_mdeg(b), z: radians_to_mdeg(c) }
}

#[cfg(test)]
mod tests;
