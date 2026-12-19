//! Geometry, authored-intent resolution, multi-constraint intersection, pose overrides,
//! explicit what-if limits, and read-only guarantees for `pcb.placement_length_guide`.

use super::{ESTIMATED_BASIS, GuideStatus, MAX_LIMITS, Metric, PLACEMENT_LENGTH_GUIDE, Pose, REPORT_VERSION, metric_distance_nm};
use crate::{
    CONNECT_PINS, CommandError, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, Session,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        power::resolve_net_membership,
        setup::Side,
        track::tests::view,
        update::INITIALIZE_BASELINE,
    },
    error_codes::ErrorCode,
    nets::{ClassTarget, NetAddress, State, intent},
    persistence::encode_documents,
    schematic::Point,
};
use serde_json::{Value, json};
use std::f64::consts::SQRT_2;

/// Two placed 0402 resistors joined by one two-pad net between R1 pad 2 and R2 pad 1.
/// Returns `(session, r1_fp_id, r2_fp_id, net_address)`.
fn two_resistors() -> (Session, String, String, NetAddress) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    for index in 0..2 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm": index * 10_000_000, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|s| (s.id(), s.component)).collect();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    for (index, (_, component)) in symbols.iter().enumerate() {
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({
                    "component": format!("component-{component}"),
                    "library": definition.library,
                    "definition": definition.id,
                    "definition_revision": definition.revision,
                    "mapping": {"1": "1", "2": "2"},
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        session
            .apply(
                PLACE_ASSIGNED_FOOTPRINT,
                &json!({
                    "component": format!("component-{component}"),
                    "x_nm": index as i64 * 10_000_000,
                    "y_nm": 0,
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
    }
    session
        .apply(
            CONNECT_PINS,
            &json!({
                "from": {"symbol": symbols[0].0, "terminal": "2"},
                "to": {"symbol": symbols[1].0, "terminal": "1"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "resolve_existing_footprints": true, "expected_revision": session.revision()}))
        .unwrap();
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision": session.revision()})).unwrap();

    let project = session.project().unwrap();
    let board_view = view(&session);
    let mut fps: Vec<_> = board_view.footprints().collect();
    fps.sort_by_key(|f| f.position.x_nm);
    let r1 = fps[0].id.clone();
    let r2 = fps[1].id.clone();
    let membership = fps[0].pads.iter().find(|p| p.number == "2").unwrap().net_membership.unwrap();
    let net = project
        .net_registry
        .records
        .iter()
        .filter(|r| matches!(r.state, State::Active {}))
        .find(|r| {
            let target = ClassTarget::Persistent { project: project.id(), scope: project.net_scope(), net: r.id };
            matches!(resolve_net_membership(project, board_view, &target), Ok((resolved, _)) if resolved == membership)
        })
        .expect("connected pads belong to an active net")
        .id;
    let address = NetAddress { project: project.id(), scope: project.net_scope(), net };
    (session, r1, r2, address)
}

/// Set authored electrical intent length limits on `net`.
fn set_max_length(session: &mut Session, net: NetAddress, max_length_nm: i64) {
    let target = json!({"kind": "net", "address": net});
    let args = json!({
        "version": intent::CONTRACT_VERSION,
        "expected_revision": session.revision(),
        "target": target,
        "intent": {"max_length_nm": max_length_nm},
    });
    session.apply(intent::SET, &args).unwrap();
}

/// Fixture: a part with one connection limited to 30 mm: the drawn area's edge lies 30 mm
/// (Manhattan or octilinear, as set) from the far pin (shifted by the near pad's local offset),
/// and moving the part outside it turns the indicator to fail.
#[test]
fn single_30mm_limit_edges_and_pass_fail_for_manhattan_and_octilinear() {
    let (mut session, r1, r2, net) = two_resistors();
    let limit_nm = 30_000_000_i64;
    set_max_length(&mut session, net, limit_nm);

    let board_view = view(&session);
    let fp1 = board_view.footprint(&r1).unwrap();
    let fp2 = board_view.footprint(&r2).unwrap();
    let far_pad = fp1.pads.iter().find(|p| p.number == "2").unwrap().center;
    let near_pad_cur = fp2.pads.iter().find(|p| p.number == "1").unwrap().center;
    let near_offset = Point { x_nm: near_pad_cur.x_nm - fp2.position.x_nm, y_nm: near_pad_cur.y_nm - fp2.position.y_nm };
    let expected_center = Point { x_nm: far_pad.x_nm - near_offset.x_nm, y_nm: far_pad.y_nm - near_offset.y_nm };

    // Manhattan: 4 vertices forming a diamond at exact L1 distance 30 mm from far_pad.
    let manhattan = board_view.placement_length_guide(&r2, Metric::Manhattan, None).unwrap();
    assert_eq!(manhattan.version, REPORT_VERSION);
    assert_eq!(manhattan.basis, ESTIMATED_BASIS);
    assert_eq!(manhattan.status, GuideStatus::Pass);
    assert!(manhattan.pass);
    let poly = manhattan.region.as_ref().expect("feasible Manhattan diamond");
    assert_eq!(poly.len(), 4);
    for &vertex in poly {
        let near_at_vertex = Point { x_nm: vertex.x_nm + near_offset.x_nm, y_nm: vertex.y_nm + near_offset.y_nm };
        assert_eq!(metric_distance_nm(near_at_vertex, far_pad, Metric::Manhattan), limit_nm);
    }
    assert!(poly.contains(&Point { x_nm: expected_center.x_nm + limit_nm, y_nm: expected_center.y_nm }));
    assert!(poly.contains(&Point { x_nm: expected_center.x_nm - limit_nm, y_nm: expected_center.y_nm }));
    assert!(poly.contains(&Point { x_nm: expected_center.x_nm, y_nm: expected_center.y_nm + limit_nm }));
    assert!(poly.contains(&Point { x_nm: expected_center.x_nm, y_nm: expected_center.y_nm - limit_nm }));

    // Moving R2 just inside (29 mm) passes; on the edge (30 mm) passes; outside (31 mm) fails.
    let inside = Pose::from_placement(Point { x_nm: expected_center.x_nm + 29_000_000, y_nm: expected_center.y_nm }, 0, false);
    let on_edge = Pose::from_placement(Point { x_nm: expected_center.x_nm + 30_000_000, y_nm: expected_center.y_nm }, 0, false);
    let outside = Pose::from_placement(Point { x_nm: expected_center.x_nm + 31_000_000, y_nm: expected_center.y_nm }, 0, false);
    assert_eq!(board_view.placement_length_guide(&r2, Metric::Manhattan, Some(inside)).unwrap().status, GuideStatus::Pass);
    let edge_report = board_view.placement_length_guide(&r2, Metric::Manhattan, Some(on_edge)).unwrap();
    assert_eq!((edge_report.status, edge_report.pass, edge_report.min_margin_nm), (GuideStatus::Pass, true, Some(0)));
    let fail_report = board_view.placement_length_guide(&r2, Metric::Manhattan, Some(outside)).unwrap();
    assert_eq!((fail_report.status, fail_report.pass, fail_report.min_margin_nm), (GuideStatus::Fail, false, Some(-1_000_000)));

    // Octilinear: 8 vertices forming a regular octagon at octilinear distance 30 mm from far_pad.
    let octi = board_view.placement_length_guide(&r2, Metric::Octilinear, None).unwrap();
    assert_eq!(octi.status, GuideStatus::Pass);
    let octi_poly = octi.region.as_ref().expect("feasible octilinear octagon");
    assert_eq!(octi_poly.len(), 8);
    for &vertex in octi_poly {
        let near_at_vertex = Point { x_nm: vertex.x_nm + near_offset.x_nm, y_nm: vertex.y_nm + near_offset.y_nm };
        let dist = metric_distance_nm(near_at_vertex, far_pad, Metric::Octilinear);
        assert!((dist - limit_nm).abs() <= 1, "expected 30 mm vertex distance, got {dist}");
    }
    // A diagonal point at (18 mm, 18 mm) has Manhattan distance 36 mm (FAIL) but octilinear
    // distance 18 * sqrt(2) = 25.456 mm (PASS).
    let diag_pose = Pose::from_placement(Point { x_nm: expected_center.x_nm + 18_000_000, y_nm: expected_center.y_nm + 18_000_000 }, 0, false);
    let diag_manhattan = board_view.placement_length_guide(&r2, Metric::Manhattan, Some(diag_pose)).unwrap();
    let diag_octilinear = board_view.placement_length_guide(&r2, Metric::Octilinear, Some(diag_pose)).unwrap();
    assert_eq!(diag_manhattan.status, GuideStatus::Fail);
    assert_eq!(diag_octilinear.status, GuideStatus::Pass);
    let expected_octi = (18_000_000.0 * SQRT_2).round() as i64;
    assert_eq!(diag_octilinear.limits[0].estimated_length_nm, expected_octi);

    // Moving diagonally outside the octilinear boundary (22 mm, 22 mm -> 31.11 mm) fails.
    let diag_out = Pose::from_placement(Point { x_nm: expected_center.x_nm + 22_000_000, y_nm: expected_center.y_nm + 22_000_000 }, 0, false);
    let diag_out_report = board_view.placement_length_guide(&r2, Metric::Octilinear, Some(diag_out)).unwrap();
    assert_eq!(diag_out_report.status, GuideStatus::Fail);
    assert!(!diag_out_report.pass);
}

/// Rotating by 90 degrees or flipping to the back side shifts the near pad's local offset and
/// moves the feasible region center accordingly.
#[test]
fn rotation_and_bottom_side_shift_feasible_region() {
    let (mut session, r1, r2, net) = two_resistors();
    let limit_nm = 20_000_000_i64;
    set_max_length(&mut session, net, limit_nm);

    let board_view = view(&session);
    let far_pad = board_view.footprint(&r1).unwrap().pads.iter().find(|p| p.number == "2").unwrap().center;
    let fp2 = board_view.footprint(&r2).unwrap();
    let near_pad_0 = fp2.pads.iter().find(|p| p.number == "1").unwrap().center;
    let dx0 = near_pad_0.x_nm - fp2.position.x_nm;
    assert_ne!(dx0, 0, "0402 pad 1 is offset from footprint origin");

    // Flipping to the back side mirrors local X, so origin at far_pad - (-dx0, 0) puts pad 1 on far_pad.
    let back_pose = Pose { at: Point { x_nm: far_pad.x_nm + dx0, y_nm: far_pad.y_nm }, rotation: 0, side: Side::Back };
    let back_report = board_view.placement_length_guide(&r2, Metric::Manhattan, Some(back_pose)).unwrap();
    assert_eq!(back_report.limits[0].near_position, far_pad);
    assert_eq!(back_report.limits[0].estimated_length_nm, 0);
    assert_eq!(back_report.min_margin_nm, Some(limit_nm));

    // Rotating 90 degrees turns (dx0, 0) to (0, -dx0) (board::rotate).
    let rot_pose = Pose { at: Point { x_nm: far_pad.x_nm, y_nm: far_pad.y_nm + dx0 }, rotation: 90, side: Side::Front };
    let rot_report = board_view.placement_length_guide(&r2, Metric::Manhattan, Some(rot_pose)).unwrap();
    assert_eq!(rot_report.limits[0].near_position, far_pad);
    assert_eq!(rot_report.limits[0].estimated_length_nm, 0);
}

/// Multiple length limits intersect into a smaller convex polygon; contradictory limits yield
/// `status: "unreachable"` with `region: null` and `pass: false`.
#[test]
fn multiple_limits_intersect_and_contradictory_limits_are_unreachable() {
    let (mut session, r1, r2, _) = two_resistors();
    let rev_before = session.revision();
    let bytes_before = encode_documents(session.snapshot().unwrap()).unwrap();

    // Two explicit limits from R2 pad 1 to R1 pad 1 and R1 pad 2 with overlapping 10 mm radii.
    let ok = session
        .execute(
            PLACEMENT_LENGTH_GUIDE,
            &json!({
                "footprint": r2,
                "metric": "manhattan",
                "pose": {"at": {"x_nm": 0, "y_nm": 0}},
                "limits": [
                    {"near_pad": "1", "far": {"footprint": r1, "pad": "1"}, "max_length_nm": 10_000_000},
                    {"near_pad": "1", "far": {"footprint": r1, "pad": "2"}, "max_length_nm": 10_000_000},
                ],
            }),
        )
        .unwrap();
    let guide = &ok["placement_length_guide"];
    assert_eq!(guide["status"], "pass");
    assert_eq!(guide["pass"], true);
    let vertices = guide["region"].as_array().expect("non-empty intersection polygon");
    assert!(vertices.len() >= 4, "expected convex intersection polygon, got {vertices:?}");
    assert_eq!(guide["limits"].as_array().unwrap().len(), 2);

    // Contradictory limits: R1 pad 1 and pad 2 are ~1 mm apart; requiring both <= 100 um is impossible.
    let unreachable = session
        .execute(
            PLACEMENT_LENGTH_GUIDE,
            &json!({
                "footprint": r2,
                "metric": "octilinear",
                "limits": [
                    {"near_pad": "1", "far": {"footprint": r1, "pad": "1"}, "max_length_nm": 100_000},
                    {"near_pad": "1", "far": {"footprint": r1, "pad": "2"}, "max_length_nm": 100_000},
                ],
            }),
        )
        .unwrap();
    let u = &unreachable["placement_length_guide"];
    assert_eq!(u["status"], "unreachable");
    assert_eq!(u["pass"], false);
    assert!(u["region"].is_null());
    assert!(u["reason"].as_str().is_some());

    // Read-only guarantee: revision and persisted bytes are untouched.
    assert_eq!(session.revision(), rev_before);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes_before);
}

/// Without authored max_length_nm, the command returns `no_limits` with `region: null`.
#[test]
fn footprint_without_limits_reports_no_limits() {
    let (mut session, _, r2, _) = two_resistors();
    let result = session.execute(PLACEMENT_LENGTH_GUIDE, &json!({"footprint": r2})).unwrap();
    let guide = &result["placement_length_guide"];
    assert_eq!(guide["status"], "no_limits");
    assert_eq!(guide["pass"], true);
    assert!(guide["region"].is_null());
    assert!(guide["limits"].as_array().unwrap().is_empty());
}

/// Invalid footprints, self-referencing far pads, unknown pads, and oversized limit arrays are refused.
#[test]
fn refusals_for_invalid_inputs() {
    let (mut session, r1, r2, _) = two_resistors();

    let unknown_fp = session.execute(PLACEMENT_LENGTH_GUIDE, &json!({"footprint": "footprint-999"})).unwrap_err();
    assert_eq!(unknown_fp.code(), ErrorCode::NotFound);

    let self_far = session
        .execute(
            PLACEMENT_LENGTH_GUIDE,
            &json!({
                "footprint": r2,
                "limits": [{"near_pad": "1", "far": {"footprint": r2, "pad": "2"}, "max_length_nm": 10_000_000}],
            }),
        )
        .unwrap_err();
    assert_eq!(self_far.code(), ErrorCode::InvalidParams);

    let bad_pad = session
        .execute(
            PLACEMENT_LENGTH_GUIDE,
            &json!({
                "footprint": r2,
                "limits": [{"near_pad": "9", "far": {"footprint": r1, "pad": "1"}, "max_length_nm": 10_000_000}],
            }),
        )
        .unwrap_err();
    assert_eq!(bad_pad.code(), ErrorCode::NotFound);

    let too_many: Vec<Value> =
        (0..=MAX_LIMITS).map(|_| json!({"near_pad": "1", "far": {"footprint": r1, "pad": "1"}, "max_length_nm": 10_000_000})).collect();
    let over_cap: CommandError = session.execute(PLACEMENT_LENGTH_GUIDE, &json!({"footprint": r2, "limits": too_many})).unwrap_err();
    assert_eq!(over_cap.code(), ErrorCode::InvalidParams);
}
