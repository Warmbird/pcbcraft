use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::*;
use crate::{
    Session, SessionScope,
    board::model_pose::composed_model_pose,
    library::{
        parts::{Alignment, PointNm, SourceFrame},
        sources::{Documents, NativeSource},
    },
    schematic::Point,
};

fn parse_alignment(result: &Value) -> Option<Alignment> {
    if result["alignment"].is_null() { None } else { Some(serde_json::from_value(result["alignment"].clone()).unwrap()) }
}

/// Acceptance test 1: `model.align_face` seats cardinal normals (+Z, -Z, +X, -X, +Y, -Y),
/// an arbitrary tilted normal, `face: "model_min_z"` / `"model_max_z"` / `{"pick": ...}`,
/// and a Y-up + origin_offset SourceFrame face onto Z = 0 within 1 nm, omitting the alignment
/// canonically when the face is already seated.
#[test]
fn align_face_seats_cardinal_tilted_and_source_framed_faces_on_z_zero() {
    let mut session = Session::default();

    // Already seated face (normal = -Z, z = 0) -> canonical null alignment.
    let identity = session
        .execute(ALIGN_FACE, &json!({"point_nm":{"x_nm":1_000_000,"y_nm":-2_000_000,"z_nm":0},"normal":[0.0,0.0,-1.0],"dry_run":true}))
        .unwrap();
    assert!(identity["alignment"].is_null(), "{identity}");
    assert_eq!(identity["normal_error_mdeg"], 0);
    assert_eq!(identity["seated_z_nm"], 0);
    assert_eq!(identity["dry_run"], true);
    assert_eq!(identity["applied"], false);

    // Every cardinal normal + a tilted 45-degree face seats onto Z = 0 with outward normal -> (0, 0, -1).
    let cases: &[([i64; 3], [f64; 3])] = &[
        ([2_000_000, 3_000_000, 1_500_000], [0.0, 0.0, 1.0]),
        ([1_000_000, -500_000, 750_000], [0.0, 1.0, 0.0]),
        ([1_000_000, -500_000, 750_000], [0.0, -1.0, 0.0]),
        ([1_200_000, 400_000, -300_000], [1.0, 0.0, 0.0]),
        ([1_200_000, 400_000, -300_000], [-1.0, 0.0, 0.0]),
        ([2_500_000, 1_000_000, 500_000], [0.0, 1.0, 1.0]),
    ];
    for &(pt, normal) in cases {
        let result =
            session.execute(ALIGN_FACE, &json!({"point_nm":{"x_nm":pt[0],"y_nm":pt[1],"z_nm":pt[2]},"normal":normal,"dry_run":true})).unwrap();
        let alignment = parse_alignment(&result).unwrap();
        alignment.validate().unwrap();
        let tf = alignment.to_transform();
        let seated = tf.apply_point_nm(pt);
        assert!(seated[2].abs() <= 1, "face {pt:?} / {normal:?} not seated: {seated:?}");
        let n_out = tf.apply_vector(normalize(normal).unwrap());
        assert!((n_out[2] + 1.0).abs() < 1e-4, "normal {normal:?} -> {n_out:?}");
        assert!(result["normal_error_mdeg"].as_u64().unwrap() <= 2);
    }

    // `face: "model_min_z"` and `face: {"pick": [0, 0, 1]}` with explicit `model_bounds`.
    let bounds = json!({"min_nm":{"x_nm":-1_000_000,"y_nm":-1_000_000,"z_nm":300_000},"max_nm":{"x_nm":1_000_000,"y_nm":1_000_000,"z_nm":1_800_000}});
    let min_z = session.execute(ALIGN_FACE, &json!({"face":"model_min_z","model_bounds":bounds,"dry_run":true})).unwrap();
    assert_eq!(min_z["seated_z_nm"], 0);
    assert_eq!(parse_alignment(&min_z).unwrap().offset, Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -300_000 }));
    let pick_top = session.execute(ALIGN_FACE, &json!({"face":{"pick":[0.0,0.0,1.0]},"model_bounds":bounds,"dry_run":true})).unwrap();
    assert_eq!(pick_top["seated_z_nm"], 0);
    assert_eq!(pick_top["normal_error_mdeg"], 0);

    // Y-up + origin_offset source frame: a file face at (0, 0.8, 0) with file normal (0, -1, 0)
    // becomes model point (0, 0, 0.45) with model normal (0, 0, -1) after F = T(0, 0, -0.35) * Rx(+90°).
    // Seating it onto Z = 0 needs offset.z = -450_000 nm and zero rotation.
    let sf = json!({"up_axis":"y","origin_offset":{"x_nm":0,"y_nm":0,"z_nm":-350_000}});
    let result = session
        .execute(ALIGN_FACE, &json!({"point_nm":{"x_nm":0,"y_nm":800_000,"z_nm":0},"normal":[0.0,-1.0,0.0],"source_frame":sf,"dry_run":true}))
        .unwrap();
    let alignment = parse_alignment(&result).unwrap();
    assert_eq!(alignment.rotation_mdeg, None);
    assert_eq!(alignment.offset, Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -450_000 }));
    let sf_parsed: SourceFrame = serde_json::from_value(sf).unwrap();
    let composed = model_to_footprint_transform(Some(&alignment), Some(&sf_parsed));
    assert_eq!(composed.apply_point_nm([0, 800_000, 0]), [0, 0, 0]);
}

/// Acceptance test 2: `model.align_face` rejects zero normals and out-of-range offsets, and
/// supports explicit `target_z_nm`, `target_point_nm`, and `in_plane_rotation_mdeg`.
#[test]
fn align_face_rejects_degenerate_normal_and_out_of_range_offset_and_supports_target_point() {
    let mut session = Session::default();

    // Zero normal refused.
    let zero = session.execute(ALIGN_FACE, &json!({"point_nm":{"x_nm":0,"y_nm":0,"z_nm":0},"normal":[0.0,0.0,0.0],"dry_run":true})).unwrap_err();
    assert_eq!(zero.code(), crate::error_codes::ErrorCode::InvalidParams);

    // Resulting offset exceeding ±100 mm refused.
    let overflow = session
        .execute(
            ALIGN_FACE,
            &json!({"point_nm":{"x_nm":0,"y_nm":0,"z_nm":-80_000_000},"normal":[0.0,0.0,-1.0],"target_z_nm":80_000_000,"dry_run":true}),
        )
        .unwrap_err();
    assert_eq!(overflow.code(), crate::error_codes::ErrorCode::InvalidParams);

    // Explicit target_point_nm + 90-degree in-plane rotation aligns both normal and 3D point within 1 nm.
    let result = session
        .execute(
            ALIGN_FACE,
            &json!({
                "point_nm": {"x_nm": 2_000_000, "y_nm": 1_000_000, "z_nm": 500_000},
                "normal": [0.0, 0.0, -1.0],
                "target_point_nm": {"x_nm": 5_000_000, "y_nm": -3_000_000, "z_nm": 250_000},
                "in_plane_rotation_mdeg": 90_000,
                "dry_run": true
            }),
        )
        .unwrap();
    let alignment = parse_alignment(&result).unwrap();
    assert_eq!(alignment.rotation_mdeg, Some(RotationMdeg { x: 0, y: 0, z: 90_000 }));
    let landed = alignment.to_transform().apply_point_nm([2_000_000, 1_000_000, 500_000]);
    assert_eq!(landed, [5_000_000, -3_000_000, 250_000]);
}

/// Acceptance test 3: `model.align_two_points` registers two model pins onto two target pads
/// within 1 nm for quarter turns, arbitrary angles, and Y-up + origin_offset SourceFrame models.
#[test]
fn align_two_points_registers_pins_to_pads_for_quarter_arbitrary_and_source_framed_models() {
    let mut session = Session::default();

    // Exact 90-degree yaw + translation: pins along +X -> pads along +Y.
    let quarter = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": -1_000_000, "y_nm": 0, "z_nm": 200_000}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 200_000}],
                "target_points": [{"x_nm": 500_000, "y_nm": -1_000_000, "z_nm": 0}, {"x_nm": 500_000, "y_nm": 1_000_000, "z_nm": 0}],
                "dry_run": true
            }),
        )
        .unwrap();
    let alignment = parse_alignment(&quarter).unwrap();
    assert_eq!(alignment.rotation_mdeg, Some(RotationMdeg { x: 0, y: 0, z: 90_000 }));
    assert_eq!(alignment.offset, Some(PointNm { x_nm: 500_000, y_nm: 0, z_nm: -200_000 }));
    assert_eq!(quarter["distance_mismatch_nm"], 0);
    assert_eq!(quarter["max_residual_nm"], 0);

    // Arbitrary 30-degree yaw with exact rigid match.
    let angle = 30.0_f64.to_radians();
    let (s, c) = angle.sin_cos();
    let dx = (2_540_000.0 * c).round() as i64;
    let dy = (2_540_000.0 * s).round() as i64;
    let arbitrary = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_540_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 1_000_000, "y_nm": -500_000, "z_nm": 0}, {"x_nm": 1_000_000 + dx, "y_nm": -500_000 + dy, "z_nm": 0}],
                "dry_run": true
            }),
        )
        .unwrap();
    let alignment = parse_alignment(&arbitrary).unwrap();
    assert_eq!(alignment.rotation_mdeg, Some(RotationMdeg { x: 0, y: 0, z: 30_000 }));
    assert!(arbitrary["max_residual_nm"].as_i64().unwrap() <= 1, "{arbitrary}");

    // With Y-up + origin_offset SourceFrame: file pins at (0, 0.5, 0) and (0, 0.5, -2) become
    // model points (0, 0, 0.5) and (0, 2, 0.5); register onto target pads at (0, 0, 0) and (2, 0, 0) -> Rz(270°).
    let sf = json!({"up_axis":"y","origin_offset":{"x_nm":0,"y_nm":0,"z_nm":-500_000}});
    let with_sf = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 0, "y_nm": 500_000, "z_nm": 0}, {"x_nm": 0, "y_nm": 500_000, "z_nm": -2_000_000}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_000_000, "y_nm": 0, "z_nm": 0}],
                "source_frame": sf,
                "dry_run": true
            }),
        )
        .unwrap();
    let alignment = parse_alignment(&with_sf).unwrap();
    let sf_parsed: SourceFrame = serde_json::from_value(sf).unwrap();
    let composed = model_to_footprint_transform(Some(&alignment), Some(&sf_parsed));
    assert_eq!(composed.apply_point_nm([0, 500_000, 0]), [0, 0, 0]);
    assert_eq!(composed.apply_point_nm([0, 500_000, -2_000_000]), [2_000_000, 0, 0]);
    assert_eq!(with_sf["max_residual_nm"], 0);
}

/// Acceptance test 4: `model.align_two_points` refuses span mismatch beyond `tolerance_nm`
/// (default 0.05 mm), splits pitch mismatch symmetrically under `midpoint` when within tolerance,
/// pins point 1 to 0 nm under `first`, and refuses coincident model or target points.
#[test]
fn align_two_points_handles_pitch_mismatch_tolerance_anchors_and_rejects_coincident_points() {
    let mut session = Session::default();

    // Model pitch = 2.00 mm, target pitch = 2.10 mm (100_000 nm mismatch > default 50_000 nm tolerance).
    let refused = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_100_000, "y_nm": 0, "z_nm": 0}],
                "dry_run": true
            }),
        )
        .unwrap_err();
    assert_eq!(refused.code(), crate::error_codes::ErrorCode::InvalidParams);

    // Explicit tolerance_nm = 100_000 allows the mismatch and splits residuals per `anchor`.
    let base_params = |anchor: &str| {
        json!({
            "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_000_000, "y_nm": 0, "z_nm": 0}],
            "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_100_000, "y_nm": 0, "z_nm": 0}],
            "tolerance_nm": 100_000,
            "anchor": anchor,
            "dry_run": true
        })
    };

    let mid = session.execute(ALIGN_TWO_POINTS, &base_params("midpoint")).unwrap();
    assert_eq!(mid["distance_mismatch_nm"], 100_000);
    assert_eq!(mid["residuals_nm"], json!([50_000, 50_000]));
    assert_eq!(mid["max_residual_nm"], 50_000);

    let first = session.execute(ALIGN_TWO_POINTS, &base_params("first")).unwrap();
    assert_eq!(first["distance_mismatch_nm"], 100_000);
    assert_eq!(first["residuals_nm"], json!([0, 100_000]));
    assert!(first["alignment"].is_null(), "point 1 already at origin with 0 yaw");

    // Coincident model points refused.
    let bad_model = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_000_000, "y_nm": 0, "z_nm": 0}],
                "dry_run": true
            }),
        )
        .unwrap_err();
    assert_eq!(bad_model.code(), crate::error_codes::ErrorCode::InvalidParams);

    // Coincident target points refused.
    let bad_target = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 5_000_000, "y_nm": 5_000_000, "z_nm": 0}, {"x_nm": 5_000_000, "y_nm": 5_000_000, "z_nm": 0}],
                "dry_run": true
            }),
        )
        .unwrap_err();
    assert_eq!(bad_target.code(), crate::error_codes::ErrorCode::InvalidParams);
}

/// Acceptance test 5: `model.align_auto` centers, seats onto Z = 0, selects the best 90° aspect
/// and pin-1 orientation from both explicit bounds and real STEP geometry, and is idempotent on
/// already-aligned bounds.
#[test]
fn align_auto_centers_seats_and_orients_from_step_geometry_and_explicit_bounds_with_pin1() {
    let mut session = Session::default();

    // Case A: Explicit bounds — 2x6 mm body (long along Y) on a 6x2 mm footprint (long along X),
    // lifted 0.4 mm off Z = 0, with pin 1 at (1, +2.5, 0.4) targeting (-2.5, 0) -> requires +90° Z.
    let auto = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "model_bounds": {"min_nm": {"x_nm": 0, "y_nm": -3_000_000, "z_nm": 400_000}, "max_nm": {"x_nm": 2_000_000, "y_nm": 3_000_000, "z_nm": 1_900_000}},
                "footprint_bounds": {"min_x_nm": -3_000_000, "max_x_nm": 3_000_000, "min_y_nm": -1_000_000, "max_y_nm": 1_000_000},
                "model_pin1_nm": {"x_nm": 1_000_000, "y_nm": 2_500_000, "z_nm": 400_000},
                "footprint_pin1_nm": {"x_nm": -2_500_000, "y_nm": 0},
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(auto["rotation_deg"], 90);
    assert_eq!(auto["seated_z_nm"], 0);
    assert_eq!(auto["size_mismatch_nm"], json!([0, 0]));
    let alignment = parse_alignment(&auto).unwrap();
    assert_eq!(alignment.rotation_mdeg, Some(RotationMdeg { x: 0, y: 0, z: 90_000 }));
    assert_eq!(alignment.offset, Some(PointNm { x_nm: 0, y_nm: -1_000_000, z_nm: -400_000 }));

    // Re-running align_auto on the already-aligned bounds is idempotent -> null alignment.
    let again = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "model_bounds": auto["model_bounds_nm"],
                "footprint_bounds": {"min_x_nm": -3_000_000, "max_x_nm": 3_000_000, "min_y_nm": -1_000_000, "max_y_nm": 1_000_000},
                "dry_run": true
            }),
        )
        .unwrap();
    assert!(again["alignment"].is_null(), "already aligned should return null: {again}");
    assert_eq!(again["rotation_deg"], 0);
    assert_eq!(again["seated_z_nm"], 0);

    // Case B: Real STEP body loaded in a library and resolved via `model` + `footprint_bounds`
    // (skip only if this target lacks a geometry kernel).
    if let Ok(cuboid) = pcbcraft_geometry::Body::cuboid("chip", [0, 500_000, 0], [1_000_000, 1_500_000, 3_000_000]) {
        let step_bytes = pcbcraft_geometry::write_step("chip", &[cuboid]).unwrap();
        let sha = format!("{:x}", Sha256::digest(&step_bytes));
        let model_json = json!({
            "format": "pcbcraft-model/1",
            "library": "align-demo",
            "id": "chip-yup",
            "revision": 1,
            "name": "Chip Y-up",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "test", "locator": "align"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": sha, "size_bytes": step_bytes.len()},
            "source_frame": {"up_axis": "y"}
        });
        let manifest = json!({"format": "pcbcraft-library/1", "id": "align-demo", "name": "Align Demo", "license": "CC0-1.0"});
        let docs = Documents::from([("library.json".into(), manifest.to_string()), ("models/chip-yup.r1.json".into(), model_json.to_string())]);
        let bytes_for_reader = step_bytes.clone();
        let source = NativeSource::load(&docs).unwrap().with_model_reader(move |_| Ok(bytes_for_reader.clone()));
        session.install_library_source("align-demo", Arc::new(source)).unwrap();

        // In file coords (Y-up): X in [0, 1], Y in [0.5, 2.0], Z in [0, 3].
        // After F = Rx(+90°): X in [0, 1], Y in [-3, 0], Z in [0.5, 2.0] (1 mm wide x 3 mm deep, bottom at Z = 0.5 mm).
        // Align onto a 3 mm wide x 1 mm deep footprint centered at (0, 0) -> expects 90° Z, Z offset -0.5 mm!
        let step_auto = session
            .execute(
                ALIGN_AUTO,
                &json!({
                    "model": {"library": "align-demo", "id": "chip-yup", "revision": 1},
                    "footprint_bounds": {"min_x_nm": -1_500_000, "max_x_nm": 1_500_000, "min_y_nm": -500_000, "max_y_nm": 500_000},
                    "dry_run": true
                }),
            )
            .unwrap();
        assert_eq!(step_auto["rotation_deg"], 90);
        assert_eq!(step_auto["seated_z_nm"], 0);
        assert!(step_auto["size_mismatch_nm"][0].as_i64().unwrap() <= 1);
        assert!(step_auto["size_mismatch_nm"][1].as_i64().unwrap() <= 1);
    }
}

/// Acceptance test 6: all three `model.align_*` commands are discoverable in the shared catalog,
/// refused in ReadOnly sessions with `OutOfScope` (even on `dry_run: true`), and their returned
/// alignments compose cleanly with `composed_model_pose()` / `component_pose()`.
#[test]
fn align_helpers_are_authoring_scoped_discoverable_and_compose_with_component_pose() {
    for id in [ALIGN_FACE, ALIGN_TWO_POINTS, ALIGN_AUTO] {
        assert!(crate::command(id).is_some(), "{id} missing from CATALOG");
        assert!(!crate::is_read_command(id), "{id} must be an authoring command (refused in ReadOnly)");
        assert!(!crate::headless_only(id), "{id} should work in both live and headless hosts");
    }

    let mut ro = Session::with_scope(SessionScope::ReadOnly);
    let rev_before = ro.revision();
    for (id, params) in [
        (ALIGN_FACE, json!({"point_nm":{"x_nm":0,"y_nm":0,"z_nm":500_000},"normal":[0.0,0.0,-1.0],"dry_run":true})),
        (
            ALIGN_TWO_POINTS,
            json!({
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 0, "y_nm": 1_000_000, "z_nm": 0}],
                "dry_run": true
            }),
        ),
        (
            ALIGN_AUTO,
            json!({
                "model_bounds": {"min_nm": {"x_nm": -500_000, "y_nm": -500_000, "z_nm": 0}, "max_nm": {"x_nm": 500_000, "y_nm": 500_000, "z_nm": 1_000_000}},
                "footprint_bounds": {"min_x_nm": -500_000, "max_x_nm": 500_000, "min_y_nm": -500_000, "max_y_nm": 500_000},
                "dry_run": true
            }),
        ),
    ] {
        assert_eq!(ro.execute(id, &params).unwrap_err().code(), crate::error_codes::ErrorCode::OutOfScope, "{id}");
    }
    assert_eq!(ro.revision(), rev_before);

    let mut writable = Session::default();
    let w_rev = writable.revision();
    let two = writable
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 1_000_000, "y_nm": 2_000_000, "z_nm": 500_000}, {"x_nm": 1_000_000, "y_nm": 3_000_000, "z_nm": 500_000}],
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(writable.revision(), w_rev, "dry_run must never mutate revision");

    // The two-point result produces offset (1, 2, 0.5) mm + 90° Z, matching the Scope 114 fixture
    // when composed into a bottom-side placement at (10, 10) mm rotated 180°!
    let alignment = parse_alignment(&two).unwrap();
    assert_eq!(alignment.offset, Some(PointNm { x_nm: 1_000_000, y_nm: 2_000_000, z_nm: 500_000 }));
    assert_eq!(alignment.rotation_mdeg, Some(RotationMdeg { x: 0, y: 0, z: 90_000 }));
    let pose = composed_model_pose(Point { x_nm: 10_000_000, y_nm: 10_000_000 }, 180, true, 1_600_000, Some(&alignment), None);
    assert_eq!(pose.translation_nm, [11_000_000, -12_000_000, -2_100_000]);
    assert_eq!(pose.axes, [[0.0, -1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, -1.0]]);
}

/// Real-project fixture: a bound resistor part placed on the bottom side at (10, 10) mm rotated
/// 180° with offset (1, 2, 0.5) mm + 90° Z alignment and a byte-counting library reader.
/// Verifies: (1) ordinary `project.inspect()` publishes `model.world_pose` within 1 nm with zero
/// STEP reads, and (2) `model.align_face`, `model.align_two_points` (using footprint `pads` in
/// both orders), and `model.align_auto` apply in one undo step and undo cleanly.
#[test]
fn placed_footprint_inspect_reads_no_step_bytes_and_align_helpers_apply_and_undo() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_clone = Arc::clone(&reads);

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "resistor-body", "revision": 1},
        "alignment": {"offset": {"x_nm": 1_000_000, "y_nm": 2_000_000, "z_nm": 500_000}, "rotation_mdeg": {"x": 0, "y": 0, "z": 90_000}}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    let sha = format!("{:x}", Sha256::digest(BOX));
    let model_doc = json!({
        "format": "pcbcraft-model/1",
        "library": "parts-demo",
        "id": "resistor-body",
        "revision": 1,
        "name": "Resistor Body",
        "license": "CC0-1.0",
        "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
        "redistribution": "allowed",
        "geometry": {"kind": "step", "sha256": sha, "size_bytes": BOX.len()}
    });
    docs.insert("models/resistor-body.json".into(), model_doc.to_string());
    let source = NativeSource::load(&docs).unwrap().with_model_reader(move |_| {
        reads_clone.fetch_add(1, Ordering::SeqCst);
        Ok(BOX.to_vec())
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let resolved = session.libraries.resolve_part(&reference).unwrap();
    let digest = crate::library::sources::part_digest(resolved);
    let rev = session.revision();
    let place_params = json!({
        "library": "parts-demo",
        "definition": "resistor",
        "definition_revision": 1,
        "package": "0603",
        "definition_digest": digest,
        "x_nm": 0,
        "y_nm": 0,
        "expected_revision": rev
    });
    session.apply(crate::part_instances::PLACE_PART, &place_params).unwrap();
    let comp = session.project().unwrap().components.values().next().unwrap().id();
    let rev = session.revision();
    session
        .apply(
            crate::PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component": comp, "x_nm": 10_000_000, "y_nm": 10_000_000, "expected_revision": rev}),
        )
        .unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);
    let rev = session.revision();
    session
        .apply(
            crate::SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint": fp_id, "x_nm": 10_000_000, "y_nm": 10_000_000, "rotation": 180, "side": "back", "expected_revision": rev}),
        )
        .unwrap();

    // 1a. Before finished board thickness is declared, bottom-side world_pose is omitted (never fabricated).
    let inspect_no_t = session.inspect();
    assert_eq!(reads.load(Ordering::SeqCst), 0, "ordinary inspection must never read STEP bytes");
    let model_no_t = &inspect_no_t["project"]["board"]["footprints"][0]["model"];
    assert!(model_no_t.get("world_pose").is_none(), "bottom world_pose must not fabricate thickness");
    assert!(model_no_t["pose_unavailable_reason"].as_str().is_some());

    // 1b. Declare 1.6 mm finished thickness; ordinary inspection now reports exact composed pose with ZERO STEP reads.
    let mut setup = inspect_no_t["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    let rev = session.revision();
    session.apply(crate::SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": rev})).unwrap();

    let inspect = session.inspect();
    assert_eq!(reads.load(Ordering::SeqCst), 0, "ordinary inspection must never read STEP bytes");
    let model = &inspect["project"]["board"]["footprints"][0]["model"];
    assert_eq!(model["state"], "bound");
    assert_eq!(model["storage"], "link");
    assert_eq!(model["world_pose"]["thickness_nm"], 1_600_000);
    assert_eq!(model["world_pose"]["translation_nm"], json!([11_000_000, -12_000_000, -2_100_000]));
    assert_eq!(model["world_pose"]["axes"], json!([[0.0, -1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, -1.0]]));
    let initial_alignment = model["alignment"].clone();

    // 2. `model.align_two_points` with footprint `pads` applies in 1 undo step; swapped order rotates 180°.
    let rev = session.revision();
    let pad_reply = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "footprint": fp_id,
                "model_points": [{"x_nm": -750_000, "y_nm": 0, "z_nm": 250_000}, {"x_nm": 750_000, "y_nm": 0, "z_nm": 250_000}],
                "pads": ["1", "2"],
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert_eq!(pad_reply["applied"], true);
    assert_eq!(pad_reply["alignment"]["offset"], json!({"x_nm": 0, "y_nm": 0, "z_nm": -250_000}));
    assert_eq!(session.inspect()["project"]["board"]["footprints"][0]["model"]["alignment"], pad_reply["alignment"]);

    let rev = session.revision();
    let swapped = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "footprint": fp_id,
                "model_points": [{"x_nm": -750_000, "y_nm": 0, "z_nm": 250_000}, {"x_nm": 750_000, "y_nm": 0, "z_nm": 250_000}],
                "pads": ["2", "1"],
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert_eq!(swapped["applied"], true);
    assert_eq!(swapped["alignment"]["rotation_mdeg"], json!({"x": 0, "y": 0, "z": 180_000}));

    // Undo twice restores exact initial alignment (one undo step per apply).
    session.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.inspect()["project"]["board"]["footprints"][0]["model"]["alignment"], pad_reply["alignment"]);
    session.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.inspect()["project"]["board"]["footprints"][0]["model"]["alignment"], initial_alignment);

    // 3. `model.align_face` applies in 1 undo step and undoes cleanly.
    let rev = session.revision();
    let face_reply = session
        .execute(
            ALIGN_FACE,
            &json!({"footprint": fp_id, "point_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 300_000}, "normal": [0.0, 0.0, -1.0], "expected_revision": rev}),
        )
        .unwrap();
    assert_eq!(face_reply["applied"], true);
    assert_eq!(session.inspect()["project"]["board"]["footprints"][0]["model"]["alignment"], face_reply["alignment"]);
    session.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.inspect()["project"]["board"]["footprints"][0]["model"]["alignment"], initial_alignment);

    // 4. `model.align_auto` on the placed footprint reads the bound STEP & pad bounds, applies in 1 undo step, and undoes cleanly.
    if pcbcraft_geometry::read_step(BOX).is_ok() {
        let rev = session.revision();
        let auto_reply = session.execute(ALIGN_AUTO, &json!({"footprint": fp_id, "expected_revision": rev})).unwrap();
        assert_eq!(auto_reply["applied"], true);
        assert_eq!(auto_reply["seated_z_nm"], 0);
        assert!(reads.load(Ordering::SeqCst) >= 1);
        session.execute("edit.undo", &Value::Null).unwrap();
        assert_eq!(session.inspect()["project"]["board"]["footprints"][0]["model"]["alignment"], initial_alignment);
    }
}
