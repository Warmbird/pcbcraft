//! Composed 3D model transforms and placed-footprint model state resolution.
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
//! This module is the single source of truth for [`component_pose`], reused by
//! `pcbcraft-board-solid`, MCP project inspection, Properties display, and the 3D render workspace.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
};

use pcbcraft_geometry::{ErrorCode, Transform};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Project,
    board::Footprint,
    library::{
        parts::{Alignment, ModelBinding, ModelRecord, Reference, SourceFrame},
        sources::{ModelAssetLookup, ModelAssetResolver},
    },
    part_instances::model_storage::ModelMode,
    persistence::assets,
    schematic::Point,
};

/// Maximum entries retained in the content-addressed STEP readability cache.
const MAX_STEP_STATUS_CACHE: usize = 256;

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

/// Compose the package binding alignment `A` with the model record's source-frame correction `F`:
/// `M = A · F`, mapping file coordinates into the footprint's model frame.
pub fn model_to_footprint_transform(alignment: Option<&Alignment>, source_frame: Option<&SourceFrame>) -> Transform {
    let a = alignment.map_or(Transform::IDENTITY, Alignment::to_transform);
    let f = source_frame.map_or(Transform::IDENTITY, SourceFrame::to_transform);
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

/// Mutually exclusive 3D model state for one placed footprint, checked in the documented priority
/// order of `docs/design/3d-model-records.md#model-states`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelState {
    NoBody,
    Unbound,
    RecordMissing,
    GeometryUnavailable,
    HashMismatch,
    KernelUnavailable,
    Unreadable,
    Bound,
}

impl ModelState {
    /// Stable lowercase identifier reported in MCP inspection and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoBody => "no_body",
            Self::Unbound => "unbound",
            Self::RecordMissing => "record_missing",
            Self::GeometryUnavailable => "geometry_unavailable",
            Self::HashMismatch => "hash_mismatch",
            Self::KernelUnavailable => "kernel_unavailable",
            Self::Unreadable => "unreadable",
            Self::Bound => "bound",
        }
    }

    /// Human-readable label shown in Properties and 3D view status summaries.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NoBody => "No body",
            Self::Unbound => "Unbound",
            Self::RecordMissing => "Record missing",
            Self::GeometryUnavailable => "Geometry unavailable",
            Self::HashMismatch => "Hash mismatch",
            Self::KernelUnavailable => "Kernel unavailable",
            Self::Unreadable => "Unreadable STEP",
            Self::Bound => "Bound",
        }
    }

    /// Whether this state represents a missing, mismatched or unreadable bound model.
    pub const fn is_problem(self) -> bool {
        matches!(self, Self::RecordMissing | Self::GeometryUnavailable | Self::HashMismatch | Self::KernelUnavailable | Self::Unreadable)
    }
}

/// Resolved 3D model binding, state, provenance and composed transform for one placed footprint.
#[derive(Clone, Debug)]
pub struct ResolvedFootprintModel {
    pub footprint: String,
    pub reference: String,
    pub position: Point,
    pub rotation: u16,
    pub bottom: bool,
    pub state: ModelState,
    pub definition: Option<Reference>,
    pub record: Option<Arc<ModelRecord>>,
    pub storage: Option<ModelMode>,
    pub alignment: Option<Alignment>,
    pub source_frame: Option<SourceFrame>,
    /// `A · F`: model file coordinates into the footprint's model frame. Present whenever the
    /// bound model record is pinned.
    pub model_to_footprint: Option<Transform>,
    /// `P = T(x, -y, 0) · Rz(r) · S · A · F` in the `board/1` frame. Omitted on the bottom side
    /// when Board Setup declares no finished thickness (mechanical results never fabricate `t`).
    pub world_pose: Option<Transform>,
    /// Declared finished thickness used for `world_pose`, when Board Setup declares one.
    pub thickness_nm: Option<i64>,
    /// Why `state` is not `Bound` (for missing, mismatched, kernel-less or unreadable states).
    pub reason: Option<String>,
    /// Why `world_pose` is absent even though the record is pinned (e.g. bottom side without
    /// declared finished board thickness).
    pub pose_unavailable_reason: Option<String>,
}

impl ResolvedFootprintModel {
    /// Compute the world pose for an explicit `position`, `rotation`, `bottom` and `thickness_nm`,
    /// reusing the resolved alignment and source frame. Returns `None` when no record is pinned.
    pub fn pose_for(&self, position: Point, rotation: u16, bottom: bool, thickness_nm: i64) -> Option<Transform> {
        let local = self.model_to_footprint.as_ref()?;
        Some(component_pose(position, rotation, bottom, thickness_nm, local))
    }

    /// JSON representation published on placed footprints in `project.inspect` / MCP inspection.
    pub fn inspect(&self) -> Value {
        let mut out = json!({
            "state": self.state.as_str(),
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

#[derive(Clone, Debug)]
enum StepReadStatus {
    Ok,
    KernelUnavailable(String),
    Unreadable(String),
}

fn step_read_status(record: &ModelRecord, bytes: &[u8]) -> StepReadStatus {
    static CACHE: OnceLock<Mutex<BTreeMap<(String, u64), StepReadStatus>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    let key = (record.geometry.sha256.clone(), record.geometry.size_bytes);
    if let Ok(guard) = cache.lock()
        && let Some(status) = guard.get(&key)
    {
        return status.clone();
    }
    let status = match pcbcraft_geometry::read_step(bytes) {
        Ok(read) => {
            if !read.refused.is_empty() {
                StepReadStatus::Unreadable(format!("STEP reader refused {} solid item(s): {}", read.refused.len(), read.refused[0].message))
            } else if read.bodies.is_empty() || read.placements.is_empty() {
                StepReadStatus::Unreadable("STEP file contains no solid geometry.".into())
            } else {
                StepReadStatus::Ok
            }
        }
        Err(error) if error.code() == ErrorCode::KernelUnavailable => StepReadStatus::KernelUnavailable(error.message().to_owned()),
        Err(error) => StepReadStatus::Unreadable(error.message().to_owned()),
    };
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_STEP_STATUS_CACHE {
            guard.clear();
        }
        guard.insert(key, status.clone());
    }
    status
}

/// Resolve one placed footprint's 3D model state, provenance, composed transforms and verified
/// geometry bytes (when available and `ModelState::Bound`).
pub(crate) fn resolve_footprint_model_with_bytes(
    project: &Project,
    footprint: &Footprint,
    resolver: Option<&ModelAssetResolver>,
) -> (ResolvedFootprintModel, Option<Arc<[u8]>>) {
    let footprint_id = format!("footprint-{}", footprint.id);
    let reference = footprint.reference_on(project).unwrap_or("").to_owned();
    let base = |state: ModelState| ResolvedFootprintModel {
        footprint: footprint_id.clone(),
        reference: reference.clone(),
        position: footprint.position,
        rotation: footprint.rotation,
        bottom: footprint.bottom,
        state,
        definition: None,
        record: None,
        storage: None,
        alignment: None,
        source_frame: None,
        model_to_footprint: None,
        world_pose: None,
        thickness_nm: None,
        reason: None,
        pose_unavailable_reason: None,
    };

    let Some(component_id) = footprint.schematic_owner() else {
        return (base(ModelState::Unbound), None);
    };
    let Some(selection) = project.components.get(&component_id).and_then(|part| part.part.as_ref()) else {
        return (base(ModelState::Unbound), None);
    };
    let Some(package_id) = selection.package.as_deref() else {
        return (base(ModelState::Unbound), None);
    };
    let Some(package) = selection.resolved.definition.packages.get(package_id) else {
        return (base(ModelState::Unbound), None);
    };
    if footprint.library.as_deref() != Some(package.footprint.library.as_str())
        || footprint.definition != package.footprint.id
        || footprint.definition_revision != package.footprint.revision
    {
        return (base(ModelState::Unbound), None);
    }

    let Some(binding) = &package.model else {
        return (base(ModelState::Unbound), None);
    };
    let (definition, alignment) = match binding {
        ModelBinding::NoBody {} => return (base(ModelState::NoBody), None),
        ModelBinding::Library { definition, alignment } => (definition, *alignment),
    };

    let storage = project.model_storage.mode(definition);
    let Some(record) = selection.resolved.models.get(definition).cloned() else {
        let mut resolved = base(ModelState::RecordMissing);
        resolved.definition = Some(definition.clone());
        resolved.storage = Some(storage);
        resolved.alignment = alignment;
        resolved.reason = Some(format!(
            "bound model record {}/{} r{} is not pinned in the project",
            definition.library, definition.id, definition.revision
        ));
        return (resolved, None);
    };

    let source_frame = record.source_frame;
    let local = model_to_footprint_transform(alignment.as_ref(), source_frame.as_ref());
    let declared_thickness_nm = project.board.setup.as_ref().and_then(|setup| setup.stackup().finished_thickness_nm);
    let position = Point { x_nm: footprint.x_nm, y_nm: footprint.y_nm };
    let (world_pose, pose_unavailable_reason) = match declared_thickness_nm {
        Some(thickness) => (Some(component_pose(position, footprint.rotation, footprint.bottom, thickness, &local)), None),
        None if !footprint.bottom => (Some(component_pose(position, footprint.rotation, false, 0, &local)), None),
        None => (None, Some("declare the finished board thickness in Board Setup to compute the bottom-side world pose".into())),
    };

    let asset_lookup = match storage {
        ModelMode::Embed => {
            let path = assets::model_asset_path(&record.geometry.sha256);
            match project.asset_payloads.get(&path) {
                None => ModelAssetLookup::Unavailable(format!("embedded model asset `{path}` is missing from the project")),
                Some(bytes) => {
                    if bytes.len() as u64 == record.geometry.size_bytes && format!("{:x}", Sha256::digest(bytes)) == record.geometry.sha256 {
                        ModelAssetLookup::Found(Arc::clone(bytes))
                    } else {
                        ModelAssetLookup::HashMismatch(format!("embedded model asset `{path}` size or SHA-256 differs from the model record"))
                    }
                }
            }
        }
        ModelMode::Link => match resolver {
            Some(resolver) => resolver.lookup(&record),
            None => ModelAssetLookup::Unavailable("no installed library folder holds the linked model bytes".into()),
        },
    };

    let (state, reason, bytes) = match asset_lookup {
        ModelAssetLookup::Unavailable(reason) => (ModelState::GeometryUnavailable, Some(reason), None),
        ModelAssetLookup::HashMismatch(reason) => (ModelState::HashMismatch, Some(reason), None),
        ModelAssetLookup::Found(bytes) => match step_read_status(&record, &bytes) {
            StepReadStatus::Ok => (ModelState::Bound, None, Some(bytes)),
            StepReadStatus::KernelUnavailable(reason) => (ModelState::KernelUnavailable, Some(reason), None),
            StepReadStatus::Unreadable(reason) => (ModelState::Unreadable, Some(reason), None),
        },
    };

    let resolved = ResolvedFootprintModel {
        footprint: footprint_id,
        reference,
        position: footprint.position,
        rotation: footprint.rotation,
        bottom: footprint.bottom,
        state,
        definition: Some(definition.clone()),
        record: Some(record),
        storage: Some(storage),
        alignment,
        source_frame,
        model_to_footprint: Some(local),
        world_pose,
        thickness_nm: declared_thickness_nm,
        reason,
        pose_unavailable_reason,
    };
    (resolved, bytes)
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
        // A = T(1, 2, 0.5) * Rz(90°)
        // S = T(0, 0, -1.6) * Ry(180°)
        // T(10, -10, 0) * Rz(180°) * S * A:
        //   axes = [[0, -1, 0], [-1, 0, 0], [0, 0, -1]]
        //   translation = [11, -12, -2.1] mm
        let pose = composed_model_pose(position, 180, true, thickness_nm, Some(&alignment), None);
        let expected = Transform {
            axes: [[0.0, -1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, -1.0]],
            translation_nm: [11_000_000, -12_000_000, -2_100_000],
        };
        assert_transform_within_nm(&pose, &expected, 1);

        // Verify a non-origin model point p = (3, 4, 2) mm transforms consistently:
        // A(p) = (-4 + 1, 3 + 2, 2 + 0.5) = (-3, 5, 2.5) mm
        // S(A(p)) = (3, 5, -2.5 - 1.6) = (3, 5, -4.1) mm
        // Rz(180°)(S(A(p))) = (-3, -5, -4.1) mm
        // T(10, -10, 0)(...) = (7, -15, -4.1) mm
        assert_eq!(pose.apply_point_nm([3_000_000, 4_000_000, 2_000_000]), [7_000_000, -15_000_000, -4_100_000]);

        // Case 2: Y-up + origin_offset SourceFrame composed with the same binding alignment & placement.
        // F = T(0.1, -0.2, -0.35) * Rx(+90°): (x, y, z) -> (x + 0.1, -z - 0.2, y - 0.35)
        // For file point (0, 0.35, 0) -> model (0.1, -0.2, 0):
        //   A -> (0.2 + 1, 0.1 + 2, 0 + 0.5) = (1.2, 2.1, 0.5)
        //   S -> (-1.2, 2.1, -2.1)
        //   Rz(180°) -> (1.2, -2.1, -2.1)
        //   T(10, -10, 0) -> (11.2, -12.1, -2.1) mm
        let source_frame = SourceFrame {
            up_axis: Some(UpAxis::Y),
            origin_offset: Some(PointNm { x_nm: 100_000, y_nm: -200_000, z_nm: -350_000 }),
        };
        let pose_with_sf = composed_model_pose(position, 180, true, thickness_nm, Some(&alignment), Some(&source_frame));
        let expected_with_sf = Transform {
            // Rz(180°) * Ry(180°) * Rz(90°) * Rx(+90°):
            //   ex=(1,0,0) -> (0,-1,0)
            //   ey=(0,1,0) -> (0,0,1) -> (0,0,-1)
            //   ez=(0,0,1) -> (0,-1,0) -> (1,0,0)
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
        // Rx(90°) * Rz(90°) * (1, 0, 0) = Rx(90°) * (0, 1, 0) = (0, 0, 1).
        assert_eq!(tf.apply_point_nm([1_000_000, 0, 0]), [0, 0, 1_000_000]);
        // Y-up source frame seats (0, 0.35, 0) on Z = 0 at the footprint origin.
        let sf = SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -350_000 }) };
        assert_eq!(sf.to_transform().apply_point_nm([0, 350_000, 0]), [0, 0, 0]);
    }
}
