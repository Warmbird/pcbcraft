//! Composed 3D model transforms and metadata-only placed-footprint model pose resolution.
//!
//! Implements the exact frame contract from `docs/design/3d-model-records.md`:
//!
//! ```text
//! P = T(x, -y, 0) · Rz(r) · S · A · F
//! A = T(offset) · R(rotation_mdeg)
//! F = T(origin_offset) · U
//! S = I                         on the top side
//! S = T(0, 0, -t) · Ry(180°)    on the bottom side
//! ```
//!
//! This module is the single source of truth for [`component_pose`] and [`alignment_transform`],
//! reused by `pcbcraft-board-solid`, the desktop 3D render workspace, package previews,
//! Properties display, and MCP project inspection. Ordinary inspection resolves only pinned
//! metadata and never reads STEP bytes or touches disk.

use std::sync::Arc;

use pcbcraft_geometry::Transform;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Project,
    board::{Footprint, footprint_assets::default_step},
    library::parts::{Alignment, ModelBinding, ModelRecord, Reference, SourceFrame, UpAxis},
    part_instances::model_storage::ModelMode,
    schematic::Point,
};

/// The pose of a model in the board/1 frame for a footprint at board `position`, turned
/// `rotation` whole degrees counterclockwise as seen from the top, on the bottom side when
/// `bottom`, on a board `thickness_nm` thick:
///
/// ```text
/// P = T(x, −y, 0) · Rz(r) · S · A
/// S = I                         on the top side
/// S = T(0, 0, −t) · Ry(180°)    on the bottom side
/// ```
///
/// `A` is `alignment` (which may already incorporate the record's source-frame correction `F`,
/// i.e. `A · F`). A bottom part is turned over about Y, never mirrored, because the 2D bottom
/// placement mirrors local X before the rotation. Quarter turns are exact.
pub fn component_pose(position: Point, rotation: u16, bottom: bool, thickness_nm: i64, alignment: &Transform) -> Transform {
    let (sin, cos) = match rotation % 360 {
        0 => (0.0, 1.0),
        90 => (1.0, 0.0),
        180 => (0.0, -1.0),
        270 => (-1.0, 0.0),
        r => f64::from(r).to_radians().sin_cos(),
    };
    let turn =
        Transform { axes: [[cos, sin, 0.0], [-sin, cos, 0.0], [0.0, 0.0, 1.0]], translation_nm: [position.x_nm, position.y_nm.saturating_neg(), 0] };
    let side = if bottom {
        Transform { axes: [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]], translation_nm: [0, 0, thickness_nm.saturating_neg()] }
    } else {
        Transform::IDENTITY
    };
    turn.compose(&side).compose(alignment)
}

/// Convert an optional [`Alignment`] into `A = T(offset) · R(rotation_mdeg)` in the footprint's
/// model frame. Shared by the desktop 3D view, package preview, and composed world-pose inspection.
pub fn alignment_transform(alignment: Option<Alignment>) -> Transform {
    alignment.map_or(Transform::IDENTITY, |a| a.to_transform())
}

/// Convert an optional [`SourceFrame`] into `F = T(origin_offset) · U`, mapping file coordinates
/// into the model frame. `UpAxis::Y` applies `Rx(+90°)`, mapping `(x, y, z)` to `(x, -z, y)`.
pub fn source_frame_transform(source_frame: Option<SourceFrame>) -> Transform {
    let Some(sf) = source_frame else {
        return Transform::IDENTITY;
    };
    let axes = match sf.up_axis {
        Some(UpAxis::Y) => [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]],
        None => Transform::IDENTITY.axes,
    };
    let translation_nm = sf.origin_offset.map_or([0; 3], |o| [o.x_nm, o.y_nm, o.z_nm]);
    Transform { axes, translation_nm }
}

/// Compose the package binding alignment `A` with the model record's source-frame correction `F`:
/// `M = A · F`, mapping file coordinates into the footprint's model frame.
pub fn model_to_footprint_transform(alignment: Option<&Alignment>, source_frame: Option<&SourceFrame>) -> Transform {
    let a = alignment_transform(alignment.copied());
    let f = source_frame_transform(source_frame.copied());
    a.compose(&f)
}

/// Compose the complete world pose `P = T(x, -y, 0) · Rz(r) · S · A · F` in the `board/1` frame
/// from placement, board thickness, binding alignment and record source frame.
pub fn composed_model_pose(
    position: Point,
    rotation: u16,
    bottom: bool,
    thickness_nm: i64,
    alignment: Option<&Alignment>,
    source_frame: Option<&SourceFrame>,
) -> Transform {
    let local = model_to_footprint_transform(alignment, source_frame);
    component_pose(position, rotation, bottom, thickness_nm, &local)
}

/// Metadata-only binding classification reported during ordinary inspection (no STEP I/O).
/// For full STEP readability and library byte verification, use `pcb.inspect_model_states`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelBindingStatus {
    NoBody,
    Unbound,
    RecordMissing,
    Bound,
}

impl ModelBindingStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoBody => "no_body",
            Self::Unbound => "unbound",
            Self::RecordMissing => "record_missing",
            Self::Bound => "bound",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::NoBody => "No body",
            Self::Unbound => "Unbound",
            Self::RecordMissing => "Record missing",
            Self::Bound => "Bound",
        }
    }
}

/// Resolved 3D model metadata and composed world pose for one placed footprint, computed purely
/// from the immutable project snapshot without reading STEP bytes.
#[derive(Clone, Debug)]
pub struct ResolvedFootprintModel {
    pub footprint: String,
    pub reference: String,
    pub position: Point,
    pub rotation: u16,
    pub bottom: bool,
    pub status: ModelBindingStatus,
    pub definition: Option<Reference>,
    pub record: Option<Arc<ModelRecord>>,
    pub storage: Option<ModelMode>,
    pub alignment: Option<Alignment>,
    pub source_frame: Option<SourceFrame>,
    /// `A · F`: model file coordinates into the footprint's model frame.
    pub model_to_footprint: Option<Transform>,
    /// `P = T(x, -y, 0) · Rz(r) · S · A · F` in the `board/1` frame. Omitted on the bottom side
    /// when Board Setup declares no finished thickness (mechanical results never fabricate `t`).
    pub world_pose: Option<Transform>,
    /// Declared finished thickness used for `world_pose`, when Board Setup declares one.
    pub thickness_nm: Option<i64>,
    /// Diagnostic note when the bound record is missing from the project.
    pub reason: Option<String>,
    /// Why `world_pose` is absent even though the binding is present (e.g. bottom side without
    /// declared finished board thickness).
    pub pose_unavailable_reason: Option<String>,
}

impl ResolvedFootprintModel {
    /// Compute the world pose for an explicit `position`, `rotation`, `bottom` and `thickness_nm`,
    /// reusing the resolved alignment and source frame.
    pub fn pose_for(&self, position: Point, rotation: u16, bottom: bool, thickness_nm: i64) -> Option<Transform> {
        let local = self.model_to_footprint.as_ref()?;
        Some(component_pose(position, rotation, bottom, thickness_nm, local))
    }

    /// JSON representation published on placed footprints in `project.inspect` / MCP inspection.
    pub fn inspect(&self) -> Value {
        let mut out = json!({
            "state": self.status.as_str(),
        });
        if let Some(definition) = &self.definition {
            out["definition"] = json!(definition);
        }
        if let Some(storage) = self.storage {
            out["storage"] = json!(storage);
        }
        if let Some(record) = &self.record {
            out["name"] = json!(record.name);
            out["license"] = json!(record.license);
            out["redistribution"] = json!(record.redistribution);
            out["source"] = json!(record.source);
            out["geometry"] = json!(record.geometry);
        }
        if let Some(source_frame) = &self.source_frame {
            out["source_frame"] = json!(source_frame);
        }
        if let Some(alignment) = &self.alignment {
            out["alignment"] = json!(alignment);
        }
        if let Some(local) = &self.model_to_footprint {
            out["model_to_footprint"] = transform_to_json(local);
        }
        if let Some(pose) = &self.world_pose {
            let mut pose_json = transform_to_json(pose);
            if let Some(thickness_nm) = self.thickness_nm {
                pose_json["thickness_nm"] = json!(thickness_nm);
            }
            out["world_pose"] = pose_json;
        }
        if let Some(reason) = &self.reason {
            out["reason"] = json!(reason);
        }
        if let Some(reason) = &self.pose_unavailable_reason {
            out["pose_unavailable_reason"] = json!(reason);
        }
        out
    }
}

/// Serialize a [`Transform`] with exact nanometre translation, linear axes and 4×4 mm matrix.
pub fn transform_to_json(transform: &Transform) -> Value {
    json!({
        "axes": transform.axes,
        "translation_nm": transform.translation_nm,
        "matrix_mm": transform.matrix_4x4_mm(),
    })
}

/// Resolve one placed footprint's 3D model metadata and composed world pose from the immutable
/// project snapshot alone. Never reads STEP bytes or touches disk.
pub(crate) fn resolve_footprint_model(project: &Project, footprint: &Footprint) -> ResolvedFootprintModel {
    let footprint_id = format!("footprint-{}", footprint.id);
    let reference = footprint.reference_on(project).unwrap_or("").to_owned();
    let position = Point { x_nm: footprint.x_nm, y_nm: footprint.y_nm };
    let declared_thickness_nm = project.board.setup.as_ref().and_then(|setup| setup.stackup().finished_thickness_nm);
    let base = |status: ModelBindingStatus| ResolvedFootprintModel {
        footprint: footprint_id.clone(),
        reference: reference.clone(),
        position,
        rotation: footprint.rotation,
        bottom: footprint.bottom,
        status,
        definition: None,
        record: None,
        storage: None,
        alignment: None,
        source_frame: None,
        model_to_footprint: None,
        world_pose: None,
        thickness_nm: declared_thickness_nm,
        reason: None,
        pose_unavailable_reason: None,
    };

    let compute_world_pose = |local: &Transform| match declared_thickness_nm {
        Some(thickness) => (Some(component_pose(position, footprint.rotation, footprint.bottom, thickness, local)), None),
        None if !footprint.bottom => (Some(component_pose(position, footprint.rotation, false, 0, local)), None),
        None => (None, Some("declare the finished board thickness in Board Setup to compute the bottom-side world pose".into())),
    };

    let part = footprint.schematic_owner().and_then(|id| project.components.get(&id)).and_then(|c| c.part.as_ref());
    let package = part.and_then(|p| p.resolved.definition.packages.get(p.package.as_deref()?));

    match package.and_then(|pkg| pkg.model.as_ref()) {
        Some(ModelBinding::NoBody {}) => return base(ModelBindingStatus::NoBody),
        Some(ModelBinding::Library { definition, alignment }) => {
            let storage = project.model_storage.mode(definition);
            let Some(record) = part.and_then(|p| p.resolved.models.get(definition)).cloned() else {
                let mut resolved = base(ModelBindingStatus::RecordMissing);
                resolved.definition = Some(definition.clone());
                resolved.storage = Some(storage);
                resolved.alignment = *alignment;
                resolved.reason = Some(format!(
                    "bound model record {}/{} r{} is not pinned in the project",
                    definition.library, definition.id, definition.revision
                ));
                return resolved;
            };
            let source_frame = record.source_frame;
            let local = model_to_footprint_transform(alignment.as_ref(), source_frame.as_ref());
            let (world_pose, pose_unavailable_reason) = compute_world_pose(&local);
            return ResolvedFootprintModel {
                footprint: footprint_id,
                reference,
                position,
                rotation: footprint.rotation,
                bottom: footprint.bottom,
                status: ModelBindingStatus::Bound,
                definition: Some(definition.clone()),
                record: Some(record),
                storage: Some(storage),
                alignment: *alignment,
                source_frame,
                model_to_footprint: Some(local),
                world_pose,
                thickness_nm: declared_thickness_nm,
                reason: None,
                pose_unavailable_reason,
            };
        }
        None => {}
    }

    // Fallback: footprint-level linked default STEP (edited in the Footprint Editor).
    if let Some(fp_def) = project.board.definition_for(footprint)
        && let Some(link) = default_step::read(&fp_def.assets, &fp_def.imported_body_models)
    {
        let local = model_to_footprint_transform(link.alignment.as_ref(), None);
        let (world_pose, pose_unavailable_reason) = compute_world_pose(&local);
        return ResolvedFootprintModel {
            footprint: footprint_id,
            reference,
            position,
            rotation: footprint.rotation,
            bottom: footprint.bottom,
            status: ModelBindingStatus::Bound,
            definition: Some(link.model),
            record: None,
            storage: Some(ModelMode::Link),
            alignment: link.alignment,
            source_frame: None,
            model_to_footprint: Some(local),
            world_pose,
            thickness_nm: declared_thickness_nm,
            reason: None,
            pose_unavailable_reason,
        };
    }

    base(ModelBindingStatus::Unbound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::parts::{PointNm, RotationMdeg, UpAxis};

    fn assert_transform_within_nm(actual: &Transform, expected: &Transform, tolerance_nm: i64) {
        for axis in 0..3 {
            for component in 0..3 {
                assert!(
                    (actual.axes[axis][component] - expected.axes[axis][component]).abs() < 1e-12,
                    "axis[{axis}][{component}]: actual {:?} vs expected {:?}",
                    actual.axes,
                    expected.axes
                );
            }
            let delta = (actual.translation_nm[axis] - expected.translation_nm[axis]).abs();
            assert!(
                delta <= tolerance_nm,
                "translation[{axis}]: actual {:?} vs expected {:?} (delta {delta} nm > {tolerance_nm} nm)",
                actual.translation_nm,
                expected.translation_nm
            );
        }
    }

    /// Required fixture: offset (1, 2, 0.5) mm + 90 deg Z on bottom side at (10, 10) mm rotated
    /// 180 deg, verified within 1 nm both without and with a Y-up + origin_offset SourceFrame.
    #[test]
    fn required_bottom_fixture_composes_source_frame_alignment_and_component_pose_within_1nm() {
        let position = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
        let thickness_nm = 1_600_000;
        let alignment = Alignment {
            offset: Some(PointNm { x_nm: 1_000_000, y_nm: 2_000_000, z_nm: 500_000 }),
            rotation_mdeg: Some(RotationMdeg { x: 0, y: 0, z: 90_000 }),
        };

        // Case 1: Identity SourceFrame (Z-up, zero origin offset).
        let pose = composed_model_pose(position, 180, true, thickness_nm, Some(&alignment), None);
        let expected =
            Transform { axes: [[0.0, -1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, -1.0]], translation_nm: [11_000_000, -12_000_000, -2_100_000] };
        assert_transform_within_nm(&pose, &expected, 1);

        // Non-origin model point p = (3, 4, 2) mm transforms consistently.
        assert_eq!(pose.apply_point_nm([3_000_000, 4_000_000, 2_000_000]), [7_000_000, -15_000_000, -4_100_000]);

        // Case 2: Y-up + origin_offset SourceFrame composed with the same binding alignment & placement.
        let source_frame = SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: Some(PointNm { x_nm: 100_000, y_nm: -200_000, z_nm: -350_000 }) };
        let pose_with_sf = composed_model_pose(position, 180, true, thickness_nm, Some(&alignment), Some(&source_frame));
        let expected_with_sf = Transform {
            axes: [[0.0, -1.0, 0.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]],
            translation_nm: [11_200_000, -12_100_000, -1_750_000],
        };
        assert_transform_within_nm(&pose_with_sf, &expected_with_sf, 1);
        assert_eq!(pose_with_sf.apply_point_nm([0, 350_000, 0]), [11_200_000, -12_100_000, -2_100_000]);
    }

    /// Rotation order (90°, 0, 90°) gives Rx(90°) · Rz(90°), distinct from fixed-axes Rz(90°) · Rx(90°).
    #[test]
    fn alignment_rotation_is_intrinsic_xyz() {
        let alignment = Alignment { offset: None, rotation_mdeg: Some(RotationMdeg { x: 90_000, y: 0, z: 90_000 }) };
        let tf = alignment.to_transform();
        assert_eq!(tf.apply_point_nm([1_000_000, 0, 0]), [0, 0, 1_000_000]);
        let sf = SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -350_000 }) };
        assert_eq!(source_frame_transform(Some(sf)).apply_point_nm([0, 350_000, 0]), [0, 0, 0]);
    }
}