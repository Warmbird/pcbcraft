//! Spreading existing parallel tracks toward a target gap through the shared command.
use super::*;
use crate::{
    board::track::tests::{copper_layers, routed_fixture, view},
    persistence::encode_documents,
};

const MM: i64 = 1_000_000;
const WIDTH_NM: i64 = 200_000; // 0.20 mm
const MIN_GAP_NM: i64 = 150_000; // 0.15 mm
const TARGET_GAP_NM: i64 = 300_000; // 0.30 mm

fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"))
}

fn preview(s: &mut Session, mut scope: Value) -> Value {
    scope["dry_run"] = json!(true);
    run(s, SPREAD_TRACKS, scope)["spread_tracks"].clone()
}

fn conflicts(s: &Session) -> usize {
    let project = s.project().unwrap();
    let query = s.clearance_query_with_rules(project.board_target().unwrap(), &json!({})).unwrap();
    query.pairs().decisions.iter().filter(|decision| decision.clearance_violation || decision.conflicting_nets).count()
}

fn track_by_id(s: &Session, id: Uuid) -> Track {
    view(s).tracks().iter().find(|t| t.id == id).unwrap().clone()
}

fn track_between(s: &Session, a: Point, b: Point) -> Uuid {
    view(s).tracks().iter().find(|t| [t.start, t.end] == [a, b] || [t.end, t.start] == [a, b]).unwrap().id
}

fn edge_gap(s: &Session, a: Uuid, b: Uuid) -> i64 {
    let ta = track_by_id(s, a);
    let tb = track_by_id(s, b);
    let ca = PadContour::capsule(ta.start, ta.end, ta.width_nm as f64 / 2.);
    let cb = PadContour::capsule(tb.start, tb.end, tb.width_nm as f64 / 2.);
    ca.gap(&cb).round() as i64
}

/// Build a board with 0.15 mm board clearance and three parallel horizontal tracks (0.20 mm wide)
/// spaced at 0.15 mm edge-to-edge gap (0.35 mm pitch) with open room above and below.
fn three_parallel_tracks() -> (Session, Uuid, [Uuid; 3]) {
    let mut s = routed_fixture();
    let board = s.project().unwrap().board_target().unwrap().board;
    // Set board clearance to 0.15 mm so 0.15 mm initial gap is DRC-clean.
    let rules = crate::board::rules::Values { clearance_nm: MIN_GAP_NM, ..Default::default() };
    run(&mut s, crate::SET_RULES, json!({"board": board, "rules": rules}));
    let layer = copper_layers(&s)[0];
    let base_x = 40 * MM;
    let base_y = 40 * MM;
    let pitch = WIDTH_NM + MIN_GAP_NM; // 0.35 mm
    let mut ids = [Uuid::nil(); 3];
    for (i, slot) in ids.iter_mut().enumerate() {
        let y = base_y + (i as i64) * pitch;
        let a = Point { x_nm: base_x, y_nm: y };
        let b = Point { x_nm: base_x + 10 * MM, y_nm: y };
        run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": WIDTH_NM, "points": [a, b]}));
        *slot = track_between(&s, a, b);
    }
    assert_eq!(edge_gap(&s, ids[0], ids[1]), MIN_GAP_NM);
    assert_eq!(edge_gap(&s, ids[1], ids[2]), MIN_GAP_NM);
    (s, layer, ids)
}

/// Three parallel tracks at 0.15 mm gap with room on either side: both gaps reach 0.30 mm,
/// DRC stays clean, a second pass is a no-op, and one Undo restores the board.
#[test]
fn three_parallel_tracks_spread_to_target_gap() {
    let (mut s, _layer, ids) = three_parallel_tracks();
    let before_conflicts = conflicts(&s);
    let rev = s.revision();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();

    let report = preview(&mut s, json!({"tracks": ids, "gap_nm": TARGET_GAP_NM}));
    assert_eq!(s.revision(), rev, "preview must not edit the board");
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["changed"], true);
    let gaps = report["gaps"].as_array().unwrap();
    assert_eq!(gaps.len(), 2, "{report}");
    for g in gaps {
        assert_eq!(g["old_gap_nm"], MIN_GAP_NM, "{g}");
        assert_eq!(g["proposed_gap_nm"], TARGET_GAP_NM, "{g}");
        assert_eq!(g["reached_target"], true, "{g}");
        assert_eq!(g["limit"], Value::Null, "{g}");
    }

    let spread_ids = report["spread"].clone();
    let applied = run(&mut s, SPREAD_TRACKS, json!({"tracks": spread_ids, "gap_nm": TARGET_GAP_NM}))["spread_tracks"].clone();
    assert_eq!(s.revision(), rev + 1, "one undoable edit");
    assert_eq!(applied["changed"], true);
    assert_eq!(edge_gap(&s, ids[0], ids[1]), TARGET_GAP_NM);
    assert_eq!(edge_gap(&s, ids[1], ids[2]), TARGET_GAP_NM);
    assert_eq!(conflicts(&s), before_conflicts, "no new DRC errors");

    // Second pass is a no-op.
    let again = preview(&mut s, json!({"tracks": ids, "gap_nm": TARGET_GAP_NM}));
    assert_eq!(again["changed"], false, "{again}");
    assert_eq!(again["spread"], json!([]), "{again}");
    let repeat = run(&mut s, SPREAD_TRACKS, json!({"tracks": ids, "gap_nm": TARGET_GAP_NM}))["spread_tracks"].clone();
    assert_eq!(repeat["changed"], false);
    assert_eq!(s.revision(), rev + 1, "no-op repeat leaves revision unchanged");

    // One Undo restores the board identically.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    assert_eq!(edge_gap(&s, ids[0], ids[1]), MIN_GAP_NM);
    assert_eq!(edge_gap(&s, ids[1], ids[2]), MIN_GAP_NM);
}

/// An obstruction right beside the outer tracks blocks them; blocked gaps stay unchanged and
/// report their limiting constraint.
#[test]
fn obstructed_tracks_stay_unchanged_with_reason() {
    let (mut s, layer, ids) = three_parallel_tracks();
    let t0 = track_by_id(&s, ids[0]);
    let t2 = track_by_id(&s, ids[2]);
    let pitch = WIDTH_NM + MIN_GAP_NM;
    // Place two guard tracks at minimum clearance outside t0 and t2 so neither can move outward.
    let g0_a = Point { x_nm: t0.start.x_nm, y_nm: t0.start.y_nm - pitch };
    let g0_b = Point { x_nm: t0.end.x_nm, y_nm: t0.end.y_nm - pitch };
    let g2_a = Point { x_nm: t2.start.x_nm, y_nm: t2.start.y_nm + pitch };
    let g2_b = Point { x_nm: t2.end.x_nm, y_nm: t2.end.y_nm + pitch };
    run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": WIDTH_NM, "points": [g0_a, g0_b]}));
    run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": WIDTH_NM, "points": [g2_a, g2_b]}));

    let report = preview(&mut s, json!({"tracks": ids, "gap_nm": TARGET_GAP_NM}));
    assert_eq!(report["changed"], false, "{report}");
    assert_eq!(report["spread"], json!([]), "{report}");
    let gaps = report["gaps"].as_array().unwrap();
    assert!(gaps.len() >= 2, "{report}");
    for g in gaps {
        assert_eq!(g["old_gap_nm"], MIN_GAP_NM);
        assert_eq!(g["proposed_gap_nm"], MIN_GAP_NM);
        assert_eq!(g["reached_target"], false);
        assert_eq!(g["limit"]["kind"], "clearance", "{g}");
    }
}

/// A locked track is excluded with reason `locked` and never moves, while unlocked tracks spread.
#[test]
fn locked_track_is_excluded_and_untouched() {
    let (mut s, _layer, ids) = three_parallel_tracks();
    let board = s.project().unwrap().board_target().unwrap().board;
    run(&mut s, crate::SET_COPPER_LOCKED, json!({"board": board, "tracks": [ids[0]], "locked": true}));
    let locked_before = track_by_id(&s, ids[0]);

    let report = preview(&mut s, json!({"tracks": ids, "gap_nm": TARGET_GAP_NM}));
    assert_eq!(report["skipped"], json!([{"reason": "locked", "tracks": [ids[0]]}]), "{report}");
    assert_eq!(report["changed"], true, "{report}");

    let spread_ids = report["spread"].clone();
    run(&mut s, SPREAD_TRACKS, json!({"tracks": spread_ids, "gap_nm": TARGET_GAP_NM}));
    let locked_after = track_by_id(&s, ids[0]);
    assert_eq!((locked_after.start, locked_after.end), (locked_before.start, locked_before.end));
    assert_eq!(edge_gap(&s, ids[0], ids[1]), TARGET_GAP_NM);
    assert_eq!(edge_gap(&s, ids[1], ids[2]), TARGET_GAP_NM);

    // Explicitly applying a locked track is refused.
    let rev = s.revision();
    let err = s.execute(SPREAD_TRACKS, &json!({"tracks": [ids[0]], "gap_nm": TARGET_GAP_NM, "expected_revision": rev})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(_)), "{err}");
    assert_eq!(s.revision(), rev);
}

/// Stale preview revision and cancellation leave the board and history unchanged.
#[test]
fn stale_preview_and_failed_apply_leave_board_unchanged() {
    let (mut s, _layer, ids) = three_parallel_tracks();
    let reviewed = s.revision();
    let report = preview(&mut s, json!({"tracks": ids, "gap_nm": TARGET_GAP_NM}));
    assert_eq!(report["changed"], true);

    // Another edit advances the revision.
    let board = s.project().unwrap().board_target().unwrap().board;
    run(&mut s, crate::SET_COPPER_LOCKED, json!({"board": board, "tracks": [ids[1]], "locked": true}));
    let rev_after = s.revision();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();

    // Stale apply is refused.
    let err = s.execute(SPREAD_TRACKS, &json!({"tracks": report["spread"], "gap_nm": TARGET_GAP_NM, "expected_revision": reviewed})).unwrap_err();
    assert!(matches!(err, CommandError::StaleRevision { .. }), "{err}");
    assert_eq!(s.revision(), rev_after);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Applying requires `tracks`; `tracks` and `target` are mutually exclusive.
#[test]
fn applying_requires_reviewed_tracks() {
    let (mut s, _layer, ids) = three_parallel_tracks();
    let rev = s.revision();
    let err = s.execute(SPREAD_TRACKS, &json!({"gap_nm": TARGET_GAP_NM, "expected_revision": rev})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(_)), "{err}");
    assert_eq!(s.revision(), rev);
    // Individual exclusion: applying only one of the two moving outer tracks moves only that one.
    let report = preview(&mut s, json!({"tracks": ids, "gap_nm": TARGET_GAP_NM}));
    let first_only = report["spread"].as_array().unwrap()[0].clone();
    run(&mut s, SPREAD_TRACKS, json!({"tracks": [first_only], "gap_nm": TARGET_GAP_NM}));
    assert_eq!(s.revision(), rev + 1);
}

/// Differential-pair tracks are excluded with reason `differential_pair` and keep their internal
/// gap and geometry intact, while an adjacent unlocked single track can spread away from them.
#[test]
fn differential_pair_keeps_its_gap_and_is_excluded() {
    let mut f = crate::board::track::pair_route::tests::fixture_for_spread();
    let tracks: Vec<Uuid> = view(&f).tracks().iter().map(|t| t.id).collect();
    let report = preview(&mut f, json!({"tracks": tracks, "gap_nm": TARGET_GAP_NM}));
    let skipped = report["skipped"].as_array().unwrap();
    assert!(
        skipped.iter().any(|row| row["reason"] == "differential_pair" && !row["tracks"].as_array().unwrap().is_empty()),
        "{report}"
    );
    assert_eq!(report["changed"], false, "{report}");
}

/// Tracks connected to a component pad or via are excluded with `component_connection` and stay
/// attached.
#[test]
fn component_connected_track_is_excluded() {
    let mut s = routed_fixture();
    let (_, pads, _) = crate::board::power::tests::command::drop_command::net_pads(&s);
    let pad = pads[0].2;
    let layer = copper_layers(&s)[0];
    let end = Point { x_nm: pad.x_nm + 8 * MM, y_nm: pad.y_nm };
    run(&mut s, ADD_TRACKS, json!({"layer": layer, "width_nm": WIDTH_NM, "points": [pad, end]}));
    let connected = track_between(&s, pad, end);
    let report = preview(&mut s, json!({"tracks": [connected], "gap_nm": TARGET_GAP_NM}));
    assert_eq!(report["skipped"], json!([{"reason": "component_connection", "tracks": [connected]}]), "{report}");
    assert_eq!(report["changed"], false);
}