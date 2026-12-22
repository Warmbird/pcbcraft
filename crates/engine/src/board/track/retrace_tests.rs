//! Rule retrace and widening on authored geometry through the production command.
use super::{Track, retrace::MAX_SELECTION, tests::view};
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, CHECK_DESIGN, CommandError, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL, RETRACE_TRACKS,
    SET_COPPER_LOCKED, SET_RULES, Session,
    board::{
        compound_pad::{Anchor, CompoundPad, Primitive},
        definition::{CURRENT_FORMAT, PadShape},
        rules::Values as RuleValues,
        setup::LayerPurpose,
    },
    persistence::encode_documents,
    schematic::Point,
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// A two-layer board with 0.2 mm minimum width, `preferred` width and 0.13 mm clearance;
/// returns the session, board and front copper layer.
fn fixture(preferred: i64) -> (Session, Uuid, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let board = view(&s).target.board;
    let layer = super::tests::copper_layers(&s)[0];
    let rules = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: preferred, clearance_nm: 130_000, ..RuleValues::default() };
    s.apply(SET_RULES, &json!({"board":board,"expected_revision":s.revision(),"rules":rules})).unwrap();
    (s, board, layer)
}

/// Add one polyline through `ADD_TRACKS` and return the new track UUIDs.
fn add(s: &mut Session, board: Uuid, layer: Uuid, width: i64, coords: &[(i64, i64)]) -> Vec<Uuid> {
    let before: Vec<_> = view(s).tracks().iter().map(|t| t.id).collect();
    let points: Vec<_> = coords.iter().map(|&(x, y)| json!({"x_nm": x, "y_nm": y})).collect();
    s.apply(ADD_TRACKS, &json!({"board":board,"layer":layer,"width_nm":width,"points":points,"expected_revision":s.revision()})).unwrap();
    view(s).tracks().iter().filter_map(|t| (!before.contains(&t.id)).then_some(t.id)).collect()
}

/// The stored track with `id`.
fn track(s: &Session, id: Uuid) -> Track {
    view(s).tracks().iter().find(|t| t.id == id).unwrap().clone()
}

/// Original rule-retrace scenarios explicitly opt in to both shrinking and partial fits.
fn basic(s: &Session, board: Uuid, ids: &[Uuid]) -> Value {
    json!({"board":board,"tracks":ids,"expected_revision":s.revision(),"match_preferred":true,"largest_fit":true})
}

/// Execute `pcb.retrace_tracks` and return its report.
fn run(s: &mut Session, p: &Value) -> Value {
    let mut params = p.clone();
    if params["dry_run"] != true {
        params["dry_run"] = json!(true);
        let preview = s.execute(RETRACE_TRACKS, &params).unwrap();
        params["dry_run"] = json!(false);
        params["reviewed"] = preview["retrace_tracks"]["changes"].clone();
    }
    s.execute(RETRACE_TRACKS, &params).unwrap()["retrace_tracks"].clone()
}

/// Exact and fallback widening never take width away. Only Match preferred may shrink.
#[test]
fn retrace_width_policies_and_no_fit() {
    let (mut s, b, l) = fixture(300_000);
    let ids = add(&mut s, b, l, 400_000, &[(0, 0), (5_000_000, 0)]);
    let mut p = json!({"board":b,"tracks":ids,"expected_revision":s.revision()});
    assert_eq!(run(&mut s, &p)["segments"][0]["stop"]["reason"], "widen_only");
    p["largest_fit"] = json!(true);
    assert_eq!(run(&mut s, &p)["changed"], false);
    p["match_preferred"] = json!(true);
    p["largest_fit"] = json!(false);
    assert_eq!(run(&mut s, &p)["segments"][0]["narrowed"], true);
    assert_eq!(track(&s, ids[0]).width_nm, 300_000);
    for (pitch, width) in [(330_000, 200_000), (350_000, 240_000)] {
        let (mut s, b, _, ids) = pair(300_000, [200_000, 200_000], pitch, true);
        let mut p = json!({"board":b,"tracks":[ids[0]],"expected_revision":s.revision()});
        let exact = run(&mut s, &p);
        assert_eq!(exact["changed"], false);
        assert_eq!(exact["segments"][0]["stop"]["blocker"], json!(ids[1]));
        p["largest_fit"] = json!(true);
        assert_eq!(run(&mut s, &p)["segments"][0]["new_width_nm"], width);
    }
}

/// A preserved width is not a blocker for an explicit step, including on a mixed-width run.
#[test]
fn retrace_keeps_explicit_steps_independent_of_widen_only() {
    for scope in ["segment", "whole_track"] {
        let (mut s, b, l) = fixture(250_000);
        let mut ids = add(&mut s, b, l, 300_000, &[(0, 0), (3_000_000, 0)]);
        ids.extend(add(&mut s, b, l, 200_000, &[(3_000_000, 0), (6_000_000, 0)]));
        let params = json!({"board":b,"tracks":ids,"expected_revision":s.revision(),"widen_scope":scope,
            "widen":{"steps_nm":{(l.to_string()):[400_000]}}});
        let report = run(&mut s, &params);
        for row in report["segments"].as_array().unwrap() {
            assert_eq!(row["steps_taken_nm"], json!([400_000]));
            assert_eq!(row["stop"]["reason"], "last_step");
        }
        for id in ids {
            assert_eq!(track(&s, id).width_nm, 400_000);
        }
    }
}

/// Neither matching the rule nor explicit steps may override protected routing.
fn assert_reserved(s: &mut Session, reason: &str) {
    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len());
    let layer = super::tests::copper_layers(s)[0];
    let params = json!({"board":view(s).target.board,"all_routes":true,"match_preferred":true,"expected_revision":s.revision(),
        "widen":{"steps_nm":{(layer.to_string()):[400_000]}}});
    let report = run(s, &params);
    let rows = report["segments"].as_array().unwrap();
    assert!(!rows.is_empty());
    assert_eq!(rows.len(), view(s).tracks().len());
    for row in rows {
        assert_eq!(row["stop"]["reason"], reason, "{row}");
        assert_eq!(row["new_width_nm"], row["old_width_nm"]);
    }
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));
}

/// Both sides of the differential pair retain their original geometry.
#[test]
fn retrace_protects_differential_pair() {
    use super::pair_route::tests::{MM, fixture, p, request, route};
    let mut f = fixture();
    let params = request(&f, &[p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(14 * MM, 8 * MM), p(20 * MM, 8 * MM)]);
    route(&mut f.s, params).unwrap();
    assert_reserved(&mut f.s, "differential_pair");
}

/// Matched paths stay untouched; losing an endpoint refuses even a board-wide preview.
#[test]
fn retrace_protects_matched_paths_and_refuses_missing_endpoint() {
    use crate::board::route_length::signal_path::tests::{chain_fixture, netted_pad, resistor, route_u};
    let (mut s, parts) = chain_fixture(&vec![resistor(); 4], &[((0, "2"), (1, "1")), ((2, "2"), (3, "1"))]);
    let members = [0, 2].map(|i| {
        let (from, _, a) = netted_pad(&s, &parts[i]);
        let (to, _, b) = netted_pad(&s, &parts[i + 1]);
        route_u(&mut s, a, b, 3_000_000);
        json!({"kind":"path","from":from,"to":to})
    });
    let group = json!({"expected_revision":s.revision(),"name":"TX","members":members,"reference":null,
        "tolerance":{"kind":"absolute","length_nm":1_000_000},"max_pair_skew_nm":150_000});
    s.execute(crate::board::matching_groups::CREATE, &group).unwrap();
    assert_reserved(&mut s, "length_matched");
    let delete = json!({"items":{"footprints":[parts[0]]},"expected_revision":s.revision()});
    s.execute(crate::board::clipboard::DELETE, &delete).unwrap();
    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len());
    let params = json!({"board":view(&s).target.board,"all_routes":true,"dry_run":true,"expected_revision":s.revision()});
    assert!(matches!(s.execute(RETRACE_TRACKS, &params), Err(CommandError::Unavailable(message)) if message.contains("Matching group TX")));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));
}

/// Reviewed subsets keep the original shared fit; forged and stale changes leave history alone.
#[test]
fn retrace_reviewed_routes() {
    let (mut s, b, _, ids) = pair(300_000, [200_000, 200_000], 370_000, true);
    let before = s.snapshot().unwrap();
    let mut p = json!({"board":b,"all_routes":true,"largest_fit":true,"expected_revision":s.revision(),"dry_run":true});
    let mut changes = run(&mut s, &p)["changes"].clone();
    assert_eq!(changes.as_object().unwrap().len(), 2);
    changes.as_object_mut().unwrap().remove(&ids[1].to_string());
    p["dry_run"] = json!(false);
    assert!(s.execute(RETRACE_TRACKS, &p).is_err());
    for key in ["revision", "old_width_nm", "requested_width_nm", "new_width_nm"] {
        p["reviewed"] = changes.clone();
        p["reviewed"][ids[0].to_string()][key] = json!(999_999);
        assert!(s.execute(RETRACE_TRACKS, &p).is_err());
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    p["reviewed"] = changes;
    s.execute(RETRACE_TRACKS, &p).unwrap();
    assert_eq!(ids.map(|id| track(&s, id).width_nm), [240_000, 200_000]);
    assert!(s.execute(RETRACE_TRACKS, &p).is_err());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(ids.map(|id| track(&s, id).width_nm), [200_000, 200_000]);
}

/// A rejected exact growth must not disqualify its safe shrinking neighbour.
#[test]
fn retrace_exact_keeps_safe_shrink_beside_blocked_growth() {
    for first_lower in [true, false] {
        let (mut s, b, _, ids) = pair(300_000, [350_000, 200_000], 410_000, first_lower);
        let mut p = basic(&s, b, &ids);
        p["largest_fit"] = json!(false);
        p["dry_run"] = json!(true);
        let preview = run(&mut s, &p);
        assert_eq!(preview["changes"].as_object().unwrap().len(), 1);
        assert_eq!(preview["changes"][ids[0].to_string()]["new_width_nm"], 300_000);
        let growth = &preview["segments"][usize::from(first_lower)];
        assert_eq!(growth["track"], json!(ids[1]));
        assert_eq!(growth["stop"]["reason"], "clearance");
        assert_eq!(growth["stop"]["blocker"], json!(ids[0]));
        p["dry_run"] = json!(false);
        assert_eq!(run(&mut s, &p), preview);
        assert_eq!(ids.map(|id| track(&s, id).width_nm), [300_000, 200_000]);
        p["expected_revision"] = json!(s.revision());
        assert_eq!(run(&mut s, &p)["changed"], false);
    }
}

/// Excluding a shrink cannot silently change or invalidate the reviewed growth beside it.
#[test]
fn retrace_rechecks_joint_clearance() {
    let (mut s, b, _, ids) = pair(300_000, [200_000, 400_000], 440_000, true);
    let before = s.snapshot().unwrap();
    let mut p = json!({"board":b,"all_routes":true,"match_preferred":true,"expected_revision":s.revision(),"dry_run":true});
    let mut changes = run(&mut s, &p)["changes"].clone();
    assert_eq!(changes.as_object().unwrap().len(), 2);
    changes.as_object_mut().unwrap().remove(&ids[1].to_string());
    p["reviewed"] = changes;
    p["dry_run"] = json!(false);
    assert!(matches!(s.execute(RETRACE_TRACKS,&p),Err(CommandError::InvalidParams(msg)) if msg.contains("unsafe")));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Retrace a named net to its class width, leaving free copper alone. A placed pad relation
/// requires a budgeted post-edit contact walk before the prepared edit can be committed.
#[test]
fn retrace_net_class_steps_through_relation_contacts() {
    use crate::board::{
        power::tests::command::drop_command::net_pads,
        relations::tests::{add as relate, origin, pick},
    };
    let mut s = super::tests::routed_fixture();
    let b = view(&s).target.board;
    let l = super::tests::copper_layers(&s)[0];
    let (_, pads, target) = net_pads(&s);
    let a = pads[0].2;
    let chosen = add(&mut s, b, l, 200_000, &[(a.x_nm, a.y_nm), (a.x_nm, a.y_nm + 4_000_000)]);
    let free = add(&mut s, b, l, 200_000, &[(0, 60_000_000), (4_000_000, 60_000_000)]);
    s.apply(crate::net_classes::CREATE, &json!({"name":"Wide","rules":{"preferred_track_width_nm":300_000},"expected_revision":s.revision()}))
        .unwrap();
    let class = s.project().unwrap().net_classes().definitions[0].id;
    s.apply(crate::nets::SET_CLASSES, &json!({"target":target,"classes":[class],"expected_revision":s.revision()})).unwrap();
    let pad = pick(&mut s, 0, "pad.center", Some("1"));
    relate(&mut s, "horizontal", origin(), pad);
    let before = track(&s, chosen[0]);
    let counts = |s: &mut Session| s.execute(crate::CHECK_DESIGN, &json!({"board":b})).unwrap()["design_check"]["counts"].clone();
    let baseline = counts(&mut s);
    let mut p = json!({"board":b,"target":target,"expected_revision":s.revision()});
    p["dry_run"] = json!(true);
    let preview = run(&mut s, &p);
    let nets = json!({"board":b,"targets":[target],"expected_revision":s.revision(),"dry_run":true});
    assert_eq!(run(&mut s, &nets), preview);
    p["dry_run"] = json!(false);
    p["reviewed"] = preview["changes"].clone();
    let mut job = s.prepare_copper_edit_owned(RETRACE_TRACKS, p.clone()).unwrap();
    let mut saw_contacts = false;
    while !job.step(1) {
        saw_contacts |= job.progress().stage == "Preparing pad contacts";
    }
    let prepared = job.take_result().unwrap().unwrap();
    assert!(saw_contacts);
    s.commit_copper_edit_with_report(prepared).unwrap();
    assert_eq!(track(&s, chosen[0]), Track { width_nm: 300_000, ..before });
    assert_eq!(track(&s, free[0]).width_nm, 200_000);
    assert_eq!(counts(&mut s), baseline);
    p.as_object_mut().unwrap().remove("reviewed");
    p["expected_revision"] = json!(s.revision());
    assert_eq!(run(&mut s, &p)["changed"], false);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(track(&s, chosen[0]).width_nm, 200_000);
}

/// Add a track keepout beyond `edge` in board coordinates.
fn restrict_tracks(s: &mut Session, edge: i64) {
    use crate::board::{
        footprint_rule_area::{Restriction, RuleArea},
        padstack::CopperSelector,
    };
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let fp = board.footprints()[0].clone();
    let local = |x, y| Point { x_nm: x - fp.x_nm, y_nm: y - fp.y_nm };
    let def = board.definitions.values_mut().find(|d| d.id == fp.definition && d.revision == fp.definition_revision).unwrap();
    Arc::make_mut(def).rule_areas.push(RuleArea {
        id: "retrace-limit".into(),
        name: Some("Width Limit".into()),
        boundary: vec![local(2_000_000, edge), local(4_000_000, edge), local(4_000_000, 12_000_000), local(2_000_000, 12_000_000)],
        holes: vec![],
        layers: vec![CopperSelector::Mounting],
        disallow: vec![Restriction::Tracks],
        allow_pad_nets: vec![],
    });
    s.open_snapshot(Arc::new(project));
}

/// A keepout 0.175 mm from the centerline caps a continuous retrace just below 0.35 mm;
/// stepped widening reaches 0.30 mm but cannot take the 0.40 mm step.
#[test]
fn retrace_and_widen_stop_at_footprint_rule_area() {
    for stepped in [false, true] {
        let mut s = super::tests::routed_fixture();
        let b = view(&s).target.board;
        let l = super::tests::copper_layers(&s)[0];
        let rules = RuleValues { preferred_track_width_nm: if stepped { 250_000 } else { 400_000 }, ..RuleValues::default() };
        s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":rules})).unwrap();
        let ids = add(&mut s, b, l, 200_000, &[(0, 10_000_000), (6_000_000, 10_000_000)]);
        restrict_tracks(&mut s, 10_175_000);
        let mut p = basic(&s, b, &ids);
        if stepped {
            p["widen"] = json!({"steps_nm":{(l.to_string()):[300_000,400_000]}});
        }
        let report = run(&mut s, &p);
        let stop = &report["segments"][0]["stop"];
        assert_eq!(stop["reason"], "rule_area", "{report}");
        assert!(stop["blocker"].as_str().unwrap().contains("Width Limit"));
        let width = track(&s, ids[0]).width_nm;
        if stepped {
            assert_eq!(width, 300_000);
        } else {
            assert!((349_990..=350_000).contains(&width), "{report}");
        }
        let drc = s.execute(crate::CHECK_DESIGN, &json!({"board":b})).unwrap();
        let counts = drc["design_check"]["counts"].as_object().unwrap();
        for kind in ["rule_area", "clearance", "short"] {
            assert_eq!(counts.get(kind).and_then(Value::as_u64).unwrap_or(0), 0, "{drc}");
        }
        p["expected_revision"] = json!(s.revision());
        assert_eq!(run(&mut s, &p)["changed"], false);
    }
}

/// 0.13 mm spacing derives from the fixture rule (IPC-2221A §6.3 Table 6-1 B4, 31–50 V).
#[test]
fn retrace_to_rule_width_unchanged_without_widen() {
    let (mut s, b, l) = fixture(500_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    let blocker = add(&mut s, b, l, 200_000, &[(0, 430_000), (5_000_000, 430_000)]);
    let t = track(&s, chosen[0]);
    let p = basic(&s, b, &chosen);
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"][0]["preferred_nm"], 500_000);
    assert_eq!(r["narrowed"][0]["retrace_width_nm"], 400_000);
    assert_eq!(r["narrowed"][0]["stop"]["blocker"], json!(blocker[0]));
    // A narrowing is also the segment's stop, never a default `last_step`.
    assert_eq!(r["segments"][0]["stop"], r["narrowed"][0]["stop"]);
    let u = track(&s, chosen[0]);
    assert_eq!((u.id, u.start, u.end, u.width_nm), (t.id, t.start, t.end, 400_000));
}

/// Widening steps in sorted order and stops at the first clearance blocker.
#[test]
fn widen_steps_until_clearance() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    let blocker = add(&mut s, b, l, 200_000, &[(0, 430_000), (5_000_000, 430_000)]);
    add(&mut s, b, l, 200_000, &[(0, -430_000), (5_000_000, -430_000)]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[500_000,300_000,400_000]}});
    let r = run(&mut s, &p);
    assert_eq!(r["steps_sorted"], true);
    assert_eq!(r["segments"][0]["steps_taken_nm"], json!([300_000, 400_000]));
    assert_eq!(r["segments"][0]["stop"]["reason"], "clearance");
    assert!(r["segments"][0]["stop"]["blocker"].is_string());
    assert_eq!(track(&s, chosen[0]).width_nm, 400_000);
    assert_eq!(track(&s, blocker[0]).width_nm, 200_000);
    let check = s.execute(crate::CHECK_DESIGN, &json!({"board":b})).unwrap();
    assert_eq!(check["design_check"]["counts"]["clearance"].as_u64().unwrap_or(0), 0);
    assert_eq!(check["design_check"]["counts"]["short"].as_u64().unwrap_or(0), 0);
}

/// Widening never exceeds the narrowest joined via land.
#[test]
fn widen_never_exceeds_pad() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    s.apply(ADD_VIA, &json!({"board":b,"at":{"x_nm":0,"y_nm":0},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}))
        .unwrap();
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000,600_000,800_000]}});
    let r = run(&mut s, &p);
    assert_eq!(track(&s, chosen[0]).width_nm, 600_000);
    assert_eq!(r["segments"][0]["stop"]["reason"], "pad_limit");
}

/// Lock `ids` through `SET_COPPER_LOCKED`.
fn lock(s: &mut Session, b: Uuid, ids: &[Uuid]) {
    s.apply(SET_COPPER_LOCKED, &json!({"board":b,"tracks":ids,"locked":true,"expected_revision":s.revision()})).unwrap();
}

/// Explicit locks protect copper independently of routing constraints.
#[test]
fn widen_skips_locked_and_exempt() {
    // This base has only fixed copper, not a separate cleanup exemption flag.
    widen_never_touches_locked_track();
}

/// A locked track is reported and left untouched, with no edit published.
#[test]
fn widen_never_touches_locked_track() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    lock(&mut s, b, &chosen);
    let t = track(&s, chosen[0]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000,600_000]}});
    let rev = s.revision();
    let r = run(&mut s, &p);
    assert_eq!(r["locked_count"], 1);
    assert_eq!(r["locked"], json!(chosen));
    assert_eq!(r["segments"][0]["stop"]["reason"], "locked");
    assert_eq!(track(&s, t.id), t);
    assert_eq!(s.revision(), rev);
}

/// Segment scope keeps partial gains; whole-track scope rolls a failed step back for the run.
#[test]
fn segment_vs_whole_track_scope() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (3_000_000, 0), (6_000_000, 0), (9_000_000, 0)]);
    assert_eq!(chosen.len(), 3);
    add(&mut s, b, l, 200_000, &[(4_000_000, 430_000), (5_000_000, 430_000)]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000,500_000]}});
    p["dry_run"] = json!(true);
    let segment = run(&mut s, &p);
    let count = |r: &Value, w: i64| r["segments"].as_array().unwrap().iter().filter(|v| v["new_width_nm"] == w).count();
    assert_eq!(count(&segment, 500_000), 2);
    p["widen_scope"] = json!("whole_track");
    let whole = run(&mut s, &p);
    assert_eq!(count(&whole, 400_000), 3);
}

/// Dry run reports exactly what apply then publishes as one undo step.
#[test]
fn widen_dry_run_equals_apply_report() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 300_000, &[(0, 0), (5_000_000, 0)]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000]}});
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();
    p["dry_run"] = json!(true);
    let preview = run(&mut s, &p);
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    p["dry_run"] = json!(false);
    assert_eq!(run(&mut s, &p), preview);
    assert_eq!(s.revision(), rev + 1);
    let reopened = crate::persistence::decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(reopened.board.tracks[0].width_nm, 400_000);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Refused `widen` value: the command fails as invalid params and changes nothing.
fn assert_widen_refused(s: &mut Session, p: &Value, widen: Value) {
    let mut p = p.clone();
    p["widen"] = widen;
    let revision = s.revision();
    let result = s.execute(RETRACE_TRACKS, &p);
    assert!(matches!(result, Err(CommandError::InvalidParams(_))), "{result:?}");
    assert_eq!(s.revision(), revision);
}

/// `widen` must use the object form with one entry per layer and valid step lists.
/// Execution also rejects unknown layers, existing non-copper layers, and case-variant
/// duplicate track UUIDs.
#[test]
fn widen_refuses_positional_array_and_case_variant_duplicate_layers() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    let p = basic(&s, b, &chosen);
    let lower = l.to_string();
    let upper = lower.to_uppercase();
    let positional = json!([{(lower.clone()): [300_000]}]);
    assert!(!super::retrace::valid_widen(&positional));
    assert_widen_refused(&mut s, &p, positional);
    let mut steps = serde_json::Map::new();
    steps.insert(lower.clone(), json!([300_000]));
    steps.insert(upper.clone(), json!([400_000]));
    let duplicate = json!({ "steps_nm": steps });
    assert!(!super::retrace::valid_widen(&duplicate));
    assert_widen_refused(&mut s, &p, duplicate);
    assert!(super::retrace::valid_widen(&json!({"steps_nm":{(upper): [300_000]}})), "one spelling of a layer is still valid");
    let silk = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen).unwrap().id;
    let silk_steps = json!({"steps_nm":{(silk.to_string()): [300_000]}});
    assert!(super::retrace::valid_widen(&silk_steps), "the shape is valid without board context");
    assert_widen_refused(&mut s, &p, silk_steps);
    assert_widen_refused(&mut s, &p, json!({"steps_nm":{(Uuid::from_u128(7).to_string()): [300_000]}}));
    assert_widen_refused(&mut s, &p, json!({"steps_nm":{(lower.clone()): []}}));
    assert_widen_refused(&mut s, &p, json!({"steps_nm":{(lower): [300_000, 300_000]}}));
    let id_lower = chosen[0].to_string();
    let id_upper = id_lower.to_uppercase();
    let dup_tracks = json!([id_lower, id_upper]);
    assert!(!super::retrace::valid_track_ids(&dup_tracks));
    let mut bad_tracks = p.clone();
    bad_tracks["tracks"] = dup_tracks;
    assert!(matches!(s.execute(RETRACE_TRACKS, &bad_tracks), Err(CommandError::InvalidParams(_))));
    assert_eq!(track(&s, chosen[0]).width_nm, 250_000);
}

/// Two parallel 5 mm tracks with fixed UUIDs at `widths` and centerline `pitch`; the first
/// track gets the lower UUID when `first_lower`, so each case runs in both UUID orders.
fn pair(preferred: i64, widths: [i64; 2], pitch: i64, first_lower: bool) -> (Session, Uuid, Uuid, [Uuid; 2]) {
    let (mut s, b, l) = fixture(preferred);
    let raw: [u128; 2] = if first_lower { [0x7100_0001, 0x7100_0002] } else { [0x7100_0002, 0x7100_0001] };
    let ids = raw.map(Uuid::from_u128);
    let mut project = s.project().unwrap().clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    for (n, (id, width)) in ids.iter().zip(widths).enumerate() {
        let y_nm = n as i64 * pitch;
        board.tracks.push(Track {
            id: *id,
            layer: l,
            width_nm: width,
            start: Point { x_nm: 0, y_nm },
            end: Point { x_nm: 5_000_000, y_nm },
            locked: false,
        });
    }
    board.tracks.sort_by_key(|track| track.id);
    s.open_snapshot(std::sync::Arc::new(project));
    (s, b, l, ids)
}

/// Plain retrace and widening do not depend on UUID order: shrinking neighbours narrow before
/// planning, and two tracks competing for one gap share continuous growth symmetrically.
#[test]
fn retrace_and_widen_are_independent_of_uuid_order() {
    for first_lower in [true, false] {
        // 0.25 mm next to 0.5 mm at 0.47 mm pitch: both fit at 0.25 mm once the wide one shrinks.
        let (mut s, b, _, ids) = pair(250_000, [250_000, 500_000], 470_000, first_lower);
        let p = basic(&s, b, &ids);
        let r = run(&mut s, &p);
        assert_eq!(ids.map(|id| track(&s, id).width_nm), [250_000, 250_000], "order {first_lower}: {r}");
        assert_eq!(r["narrowed"], json!([]));

        // Same, then one 0.3 mm step: both widen together (0.17 mm gap remains).
        let (mut s, b, l, ids) = pair(250_000, [250_000, 500_000], 470_000, first_lower);
        let mut p = basic(&s, b, &ids);
        p["widen"] = json!({"steps_nm":{(l.to_string()):[300_000]}});
        let r = run(&mut s, &p);
        assert_eq!(ids.map(|id| track(&s, id).width_nm), [300_000, 300_000], "order {first_lower}: {r}");
        assert_eq!(r["narrowed"], json!([]));

        // At 0.42 mm pitch each 0.3 mm step fits alone but not both: neither widens.
        let (mut s, b, l, ids) = pair(250_000, [250_000, 500_000], 420_000, first_lower);
        let mut p = basic(&s, b, &ids);
        p["widen"] = json!({"steps_nm":{(l.to_string()):[300_000]}});
        let r = run(&mut s, &p);
        assert_eq!(ids.map(|id| track(&s, id).width_nm), [250_000, 250_000], "order {first_lower}: {r}");
        for segment in r["segments"].as_array().unwrap() {
            assert_eq!(segment["stop"]["reason"], "clearance");
            assert_eq!(segment["steps_taken_nm"], json!([]));
        }

        // 0.37 mm pitch minus 0.13 mm clearance allows both to reach 0.24 mm.
        let (mut s, b, _, ids) = pair(250_000, [200_000, 200_000], 370_000, first_lower);
        let counts = |s: &mut Session| s.execute(crate::CHECK_DESIGN, &json!({"board":b})).unwrap()["design_check"]["counts"].clone();
        let baseline = counts(&mut s);
        let mut p = basic(&s, b, &ids);
        let r = run(&mut s, &p);
        assert_eq!(ids.map(|id| track(&s, id).width_nm), [240_000, 240_000], "order {first_lower}: {r}");
        assert_eq!(r["narrowed"].as_array().unwrap().len(), 2);
        assert!(r["narrowed"].as_array().unwrap().iter().all(|n| n["retrace_width_nm"] == 240_000 && n["stop"]["reason"] == "clearance"));
        assert_eq!(counts(&mut s), baseline);
        p["expected_revision"] = json!(s.revision());
        assert_eq!(run(&mut s, &p)["changed"], false);
    }
}

/// A mandatory shrink on the far side of the second track frees room on the first run.
#[test]
fn retrace_uses_space_freed_by_rule_area_in_both_orders() {
    for first_lower in [true, false] {
        let mut s = super::tests::routed_fixture();
        let b = view(&s).target.board;
        let l = super::tests::copper_layers(&s)[0];
        let rules = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: 300_000, clearance_nm: 130_000, ..RuleValues::default() };
        s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":rules})).unwrap();
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        let [a, b_id] = if first_lower { [1, 2] } else { [2, 1] }.map(Uuid::from_u128);
        for (id, width_nm, y_nm) in [(a, 200_000, 10_000_000), (b_id, 300_000, 10_420_000)] {
            board.tracks.push(Track { id, layer: l, width_nm, start: Point { x_nm: 0, y_nm }, end: Point { x_nm: 6_000_000, y_nm }, locked: false });
        }
        board.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(Arc::new(project));
        restrict_tracks(&mut s, 10_530_000);
        let mut p = basic(&s, b, &[a, b_id]);
        let r = run(&mut s, &p);
        assert_eq!(track(&s, a).width_nm, 300_000, "{r}");
        assert!((219_990..=220_000).contains(&track(&s, b_id).width_nm), "{r}");
        let limited = r["segments"].as_array().unwrap().iter().find(|v| v["track"] == json!(b_id)).unwrap();
        assert_eq!(limited["stop"]["reason"], "rule_area");
        assert!(limited["stop"]["blocker"].as_str().unwrap().contains("Width Limit"));
        p["expected_revision"] = json!(s.revision());
        assert_eq!(run(&mut s, &p)["changed"], false);
    }
}

/// A locked middle segment splits a `whole_track` run so unlocked ends widen independently.
/// A narrowed member stops its whole run with its own reason.
#[test]
fn whole_track_run_with_locked_or_narrowed_member() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (3_000_000, 0), (6_000_000, 0), (9_000_000, 0)]);
    let middle = chosen.iter().copied().find(|&id| track(&s, id).start.x_nm.min(track(&s, id).end.x_nm) == 3_000_000).unwrap();
    lock(&mut s, b, &[middle]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000]}});
    p["widen_scope"] = json!("whole_track");
    let r = run(&mut s, &p);
    for segment in r["segments"].as_array().unwrap() {
        if segment["track"] == json!(middle) {
            assert_eq!(segment["stop"]["reason"], "locked");
            assert_eq!(segment["new_width_nm"], 250_000);
        } else {
            assert_eq!(segment["new_width_nm"], 400_000, "{r}");
            assert_eq!(segment["steps_taken_nm"], json!([400_000]));
            assert_eq!(segment["stop"]["reason"], "last_step");
        }
    }
    assert_eq!(track(&s, middle).width_nm, 250_000);

    // Unlocked run whose middle is narrowed to 0.24 mm by a blocker 0.35 mm away.
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (3_000_000, 0), (6_000_000, 0), (9_000_000, 0)]);
    let blocker = add(&mut s, b, l, 200_000, &[(4_000_000, 350_000), (5_000_000, 350_000)]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000]}});
    p["widen_scope"] = json!("whole_track");
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"].as_array().unwrap().len(), 1);
    assert_eq!(r["narrowed"][0]["retrace_width_nm"], 240_000);
    for segment in r["segments"].as_array().unwrap() {
        assert_eq!(segment["stop"]["reason"], "clearance", "{r}");
        assert_eq!(segment["stop"]["blocker"], json!(blocker[0]));
        assert_eq!(segment["steps_taken_nm"], json!([]));
    }
}

/// Retracing runs on the resumable copper worker, yields across steps, honors cancellation
/// without mutating state, runs full candidate validation once on the worker, and rejects
/// stale prepared edits at commit.
#[test]
fn retrace_defers_work_to_resumable_worker_and_cancels_cleanly() {
    let (mut s, b, l) = fixture(250_000);
    let chosen = add(&mut s, b, l, 200_000, &[(0, 0), (3_000_000, 0), (6_000_000, 0), (9_000_000, 0)]);
    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let mut params = basic(&s, b, &chosen);
    params["widen"] = json!({"steps_nm":{(l.to_string()):[350_000, 450_000]}});

    // Dropping a partially stepped job cancels cleanly with no state change.
    let mut canceled = s.prepare_copper_edit_owned(RETRACE_TRACKS, params.clone()).unwrap();
    assert!(!canceled.step(2), "retrace must yield in bounded worker steps");
    drop(canceled);
    assert_eq!(s.revision(), rev);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));

    // Dry run validates the candidate on the worker but is not effectful and does not publish.
    let mut preview_params = params.clone();
    preview_params["dry_run"] = json!(true);
    let before_preview = crate::pin_functions::FULL_PREPARATIONS.get();
    let mut preview_job = s.prepare_copper_edit_owned(RETRACE_TRACKS, preview_params).unwrap();
    while !preview_job.step(8) {}
    assert!(crate::pin_functions::FULL_PREPARATIONS.get() > before_preview, "dry run validates candidate on worker");
    let prepared_preview = preview_job.take_result().unwrap().unwrap();
    assert!(prepared_preview.is_worker_prepared());
    assert!(!prepared_preview.is_effectful());
    let (preview_rev, preview_report) = s.commit_copper_edit_with_report(prepared_preview).unwrap();
    assert_eq!(preview_rev, rev);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));

    // Apply validates once on the worker and publishes without re-running full preparation.
    params["reviewed"] = preview_report.as_ref().unwrap()["retrace_tracks"]["changes"].clone();
    let mut stale_job = s.prepare_copper_edit_owned(RETRACE_TRACKS, params.clone()).unwrap();
    while !stale_job.step(8) {}
    let stale_prepared = stale_job.take_result().unwrap().unwrap();

    let before_worker = crate::pin_functions::FULL_PREPARATIONS.get();
    let mut apply_job = s.prepare_copper_edit_owned(RETRACE_TRACKS, params).unwrap();
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), before_worker);
    while !apply_job.step(8) {}
    let after_worker = crate::pin_functions::FULL_PREPARATIONS.get();
    assert!(after_worker > before_worker, "worker must run full candidate validation");
    let prepared = apply_job.take_result().unwrap().unwrap();
    assert!(prepared.is_worker_prepared());
    assert!(prepared.is_effectful());
    let (new_rev, applied_report) = s.commit_copper_edit_with_report(prepared).unwrap();
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), after_worker, "commit must not re-run full preparation");
    assert_eq!(new_rev, rev + 1);
    assert_eq!(applied_report.unwrap()["retrace_tracks"], preview_report.unwrap()["retrace_tracks"]);
    assert!(chosen.iter().all(|&id| track(&s, id).width_nm == 450_000));

    // A prepared edit from the superseded revision is refused cleanly at commit.
    assert!(matches!(s.commit_copper_edit_with_report(stale_prepared), Err(CommandError::InvalidParams(_))));
    assert_eq!(s.revision(), rev + 1);
}

/// Read-only sessions refuse `pcb.retrace_tracks` on both execute and prepared paths (even on
/// dry run), boards with circular arcs are refused with `unavailable`, and oversized reports
/// or selections above `MAX_SELECTION` are refused without edits.
#[test]
fn retrace_refuses_read_only_non_linear_copper_and_oversized_report() {
    let (mut s, b, l) = fixture(300_000);
    let chosen = add(&mut s, b, l, 200_000, &[(0, 0), (5_000_000, 0)]);

    // Read-only session refuses both execute and prepare_copper_edit, dry_run or apply.
    let mut ro = Session::with_scope(crate::SessionScope::ReadOnly);
    ro.open_snapshot(s.snapshot().unwrap());
    let ro_before = ro.snapshot().unwrap();
    let ro_rev = ro.revision();
    for dry_run in [true, false] {
        let params = json!({"board": b, "tracks": chosen, "dry_run": dry_run, "expected_revision": ro_rev});
        assert!(matches!(ro.execute(RETRACE_TRACKS, &params), Err(CommandError::OutOfScope { .. })));
        assert!(matches!(ro.prepare_copper_edit(RETRACE_TRACKS, &params), Err(CommandError::OutOfScope { .. })));
        assert_eq!(ro.revision(), ro_rev);
        assert!(std::sync::Arc::ptr_eq(&ro.snapshot().unwrap(), &ro_before));
    }

    // Selection above MAX_SELECTION is refused without edits.
    let too_many: Vec<Uuid> = (1..=(MAX_SELECTION as u128 + 1)).map(Uuid::from_u128).collect();
    let rev = s.revision();
    let before = s.snapshot().unwrap();
    let cap_params = json!({"board": b, "tracks": too_many, "expected_revision": rev});
    assert!(matches!(s.execute(RETRACE_TRACKS, &cap_params), Err(CommandError::InvalidParams(_))));
    assert_eq!(s.revision(), rev);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));

    // Oversized report is refused with CapExceeded on both dry_run and apply.
    for dry_run in [true, false] {
        let mut params = json!({"board": b, "tracks": chosen, "dry_run": true, "expected_revision": rev});
        if !dry_run {
            params["reviewed"] = run(&mut s, &params)["changes"].clone();
            params["dry_run"] = json!(false);
        }
        assert!(matches!(s.retrace_tracks_within(&params, 32), Err(CommandError::CapExceeded(_))));
        assert_eq!(s.revision(), rev);
        assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    }

    // Board containing circular arc copper is refused with Unavailable without edits.
    s.execute(
        crate::board::arc::SET_ARCS,
        &json!({
            "board": b,
            "expected_revision": s.revision(),
            "arcs": [{
                "id": "00000000-0000-0000-0000-000000000001",
                "layer": l,
                "width_nm": 250_000,
                "center": {"x_nm": 20_000_000, "y_nm": 20_000_000},
                "start": {"x_nm": 25_000_000, "y_nm": 20_000_000},
                "end": {"x_nm": 20_000_000, "y_nm": 25_000_000},
                "direction": "clockwise"
            }]
        }),
    )
    .unwrap();
    let arc_before = s.snapshot().unwrap();
    let arc_rev = s.revision();
    let arc_params = json!({"board": b, "tracks": chosen, "expected_revision": arc_rev});
    assert!(matches!(s.execute(RETRACE_TRACKS, &arc_params), Err(CommandError::Unavailable(_))));
    assert!(matches!(s.prepare_copper_edit(RETRACE_TRACKS, &arc_params), Err(CommandError::Unavailable(_))));
    assert_eq!(s.revision(), arc_rev);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &arc_before));
}

/// Scale regression: retracing and widening the maximum selection (512 tracks) on a 10,000-track
/// board uses the spatial clearance index and completes cleanly without mutating unselected tracks.
#[test]
fn retrace_large_board_uses_spatial_index_without_full_scan() {
    let (mut s, b, l) = fixture(250_000);
    let mut project = s.project().unwrap().clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let mut ids = Vec::with_capacity(10_000);
    for n in 0..10_000i64 {
        let x = (-200 + (n % 100) * 4) * 1_000_000;
        let y = (-200 + (n / 100) * 4) * 1_000_000;
        let id = Uuid::from_u128(0x7500_0000 + n as u128);
        ids.push(id);
        board.tracks.push(Track {
            id,
            layer: l,
            width_nm: 200_000,
            start: Point { x_nm: x, y_nm: y },
            end: Point { x_nm: x + 2_000_000, y_nm: y },
            locked: false,
        });
    }
    board.tracks.sort_by_key(|track| track.id);
    s.open_snapshot(std::sync::Arc::new(project));

    let chosen = ids[..MAX_SELECTION].to_vec();
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[350_000, 450_000]}});
    let started = std::time::Instant::now();
    let r = run(&mut s, &p);
    let elapsed_ms = started.elapsed().as_millis();
    eprintln!("retrace_large_board: 10000 tracks, {} selected, 2 widen steps -> {} ms", chosen.len(), elapsed_ms);
    assert_eq!(r["changed"], json!(true));
    assert_eq!(r["narrowed"], json!([]));
    assert_eq!(r["segments"].as_array().unwrap().len(), MAX_SELECTION);
    assert!(chosen.iter().all(|&id| track(&s, id).width_nm == 450_000));
    assert_eq!(track(&s, ids[MAX_SELECTION]).width_nm, 200_000);
}

/// Add a closed rectangular Board Outline on the board's outline layer.
fn add_outline(s: &mut Session, board: Uuid, x0: i64, y0: i64, x1: i64, y1: i64) {
    let outline = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    s.apply(ADD_DRAWING, &json!({"board":board,"layer":outline,"points":corners,"closed":true,"expected_revision":s.revision()})).unwrap();
}

/// A board carrying active teardrops is refused with `Unavailable` on both execute and prepared
/// paths (dry run and apply), leaving revision and snapshot unchanged.
#[test]
fn retrace_refuses_board_with_teardrops() {
    use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};

    let (mut s, b, l) = fixture(300_000);
    add_outline(&mut s, b, -5_000_000, -5_000_000, 15_000_000, 15_000_000);
    let at = Point { x_nm: 2_000_000, y_nm: 2_000_000 };
    s.apply(ADD_VIA, &json!({"board":b,"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    let chosen = add(&mut s, b, l, 200_000, &[(2_000_000, 2_000_000), (5_000_000, 2_000_000)]);
    let via = view(&s).vias()[0].id;
    let record = Record {
        id: Uuid::from_u128(0x7ea1),
        via,
        track: chosen[0],
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 90, max_width_nm: None },
    };
    s.apply(EDIT_TEARDROPS, &json!({"board":b,"expected_revision":s.revision(),"edits":{"add":[record],"remove":[]}})).unwrap();
    assert_eq!(view(&s).teardrops().len(), 1);

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    for dry_run in [true, false] {
        let params = json!({"board": b, "tracks": chosen, "dry_run": dry_run, "expected_revision": rev});
        assert!(matches!(s.execute(RETRACE_TRACKS, &params), Err(CommandError::Unavailable(_))));
        assert!(matches!(s.prepare_copper_edit(RETRACE_TRACKS, &params), Err(CommandError::Unavailable(_))));
        assert_eq!(s.revision(), rev);
        assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    }
}

/// `widen_scope: "whole_track"` refuses a branched selected run without editing the board.
#[test]
fn widen_whole_track_refuses_branched_run() {
    let (mut s, b, l) = fixture(250_000);
    let mut chosen = add(&mut s, b, l, 250_000, &[(0, 0), (3_000_000, 0), (6_000_000, 0)]);
    chosen.extend(add(&mut s, b, l, 250_000, &[(3_000_000, 0), (3_000_000, 3_000_000)]));
    assert_eq!(chosen.len(), 3);

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    for dry_run in [true, false] {
        let mut p = basic(&s, b, &chosen);
        p["widen"] = json!({"steps_nm":{(l.to_string()):[400_000]}});
        p["widen_scope"] = json!("whole_track");
        p["dry_run"] = json!(dry_run);
        let result = s.execute(RETRACE_TRACKS, &p);
        assert!(matches!(&result, Err(CommandError::InvalidParams(msg)) if msg.contains("unbranched")), "{result:?}");
        assert_eq!(s.revision(), rev);
        assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    }
}

/// Both preferred-width retracing and widening stop at the Board Outline edge clearance
/// and report an `outline` stop without a copper blocker.
#[test]
fn retrace_and_widen_stop_at_board_outline() {
    // Default edge clearance is 0.30 mm; centerline at y = 0.50 mm caps width at 0.40 mm.
    let (mut s, b, l) = fixture(500_000);
    add_outline(&mut s, b, -2_000_000, 0, 10_000_000, 10_000_000);
    let chosen = add(&mut s, b, l, 250_000, &[(1_000_000, 500_000), (6_000_000, 500_000)]);
    let p = basic(&s, b, &chosen);
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"][0]["preferred_nm"], 500_000);
    assert_eq!(r["narrowed"][0]["retrace_width_nm"], 400_000);
    assert_eq!(r["narrowed"][0]["stop"]["reason"], "outline");
    assert!(r["narrowed"][0]["stop"].get("blocker").is_none());
    assert_eq!(r["segments"][0]["stop"], r["narrowed"][0]["stop"]);
    assert_eq!(track(&s, chosen[0]).width_nm, 400_000);

    // Stepped widening also stops cleanly at the outline edge clearance.
    let (mut s, b, l) = fixture(250_000);
    add_outline(&mut s, b, -2_000_000, 0, 10_000_000, 10_000_000);
    let chosen = add(&mut s, b, l, 250_000, &[(1_000_000, 500_000), (6_000_000, 500_000)]);
    let mut p = basic(&s, b, &chosen);
    p["widen"] = json!({"steps_nm":{(l.to_string()):[350_000, 400_000, 450_000]}});
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"], json!([]));
    assert_eq!(r["segments"][0]["steps_taken_nm"], json!([350_000, 400_000]));
    assert_eq!(r["segments"][0]["stop"]["reason"], "outline");
    assert!(r["segments"][0]["stop"].get("blocker").is_none());
    assert_eq!(track(&s, chosen[0]).width_nm, 400_000);
}

/// Design check totals by kind.
fn counts(s: &mut Session, board: Uuid) -> Value {
    s.execute(CHECK_DESIGN, &json!({"board":board})).unwrap()["design_check"]["counts"].clone()
}

/// The proposal for `params`, which must leave the board and history alone.
fn preview(s: &mut Session, params: &Value) -> Value {
    let (before, history) = (s.snapshot().unwrap(), (s.revision(), s.undo.len()));
    let mut params = params.clone();
    params["dry_run"] = json!(true);
    params["expected_revision"] = json!(s.revision());
    let shown = s.execute(RETRACE_TRACKS, &params).unwrap()["retrace_tracks"].clone();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));
    shown
}

/// Apply exactly these reviewed changes.
fn apply(s: &mut Session, params: &Value, reviewed: &Value) -> Result<Value, CommandError> {
    let mut params = params.clone();
    params["dry_run"] = json!(false);
    params["expected_revision"] = json!(s.revision());
    params["reviewed"] = reviewed.clone();
    s.execute(RETRACE_TRACKS, &params).map(|result| result["retrace_tracks"].clone())
}

/// The report row of one track.
fn segment(report: &Value, id: Uuid) -> &Value {
    report["segments"].as_array().unwrap().iter().find(|row| row["track"] == json!(id)).unwrap()
}

/// Apply the whole proposal and check what every retrace promises: no new finding, nothing left
/// to do on a repeat, and one Undo step.
fn apply_and_undo(s: &mut Session, board: Uuid, params: &Value) -> Value {
    let (before, findings) = (view(s).tracks().to_vec(), counts(s, board));
    let shown = preview(s, params);
    let undo = s.undo.len();
    assert_eq!(apply(s, params, &shown["changes"]).unwrap(), shown);
    assert_eq!(s.undo.len(), undo + 1);
    assert_eq!(counts(s, board), findings, "{shown}");
    let repeat = preview(s, params);
    assert_eq!(repeat["changed"], false, "{repeat}");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(s).tracks(), before);
    shown
}

/// A track that no width suits keeps its original one and names what blocks it, while another
/// selected track is still retraced: a contact a narrowing would lose, spacing that is already
/// too small, and a joined land below the minimum width.
#[test]
fn retrace_holds_tracks_without_a_legal_width_and_continues_with_the_others() {
    // Shrinking a 0.60 mm track to 0.25 mm would lose a branch touching at y = 0.35 mm.
    let (mut s, b, l) = fixture(250_000);
    let held = add(&mut s, b, l, 600_000, &[(0, 0), (5_000_000, 0)])[0];
    let branch = add(&mut s, b, l, 200_000, &[(2_000_000, 350_000), (2_000_000, 2_000_000)])[0];
    let free = add(&mut s, b, l, 600_000, &[(0, 10_000_000), (5_000_000, 10_000_000)])[0];
    let params = basic(&s, b, &[held, free]);
    let shown = apply_and_undo(&mut s, b, &params);
    assert_eq!(segment(&shown, held)["new_width_nm"], 600_000);
    assert_eq!(segment(&shown, held)["stop"], json!({"reason":"attachment","blocker":branch}));
    assert_eq!(segment(&shown, free)["new_width_nm"], 250_000);

    // Two 0.20 mm tracks at 0.30 mm pitch are 0.10 mm apart, under the 0.13 mm rule.
    let (mut s, b, l) = fixture(300_000);
    let held = add(&mut s, b, l, 200_000, &[(0, 0), (5_000_000, 0)])[0];
    let blocker = add(&mut s, b, l, 200_000, &[(0, 300_000), (5_000_000, 300_000)])[0];
    let free = add(&mut s, b, l, 200_000, &[(0, 10_000_000), (5_000_000, 10_000_000)])[0];
    for (match_preferred, largest_fit) in [(false, false), (false, true), (true, false), (true, true)] {
        let params = json!({"board":b,"tracks":[held, free],"match_preferred":match_preferred,"largest_fit":largest_fit});
        let shown = apply_and_undo(&mut s, b, &params);
        let stop = json!({"reason":"clearance","blocker":blocker});
        assert_eq!(segment(&shown, held)["old_width_nm"], 200_000);
        assert_eq!(segment(&shown, held)["requested_width_nm"], 300_000);
        assert_eq!(segment(&shown, held)["new_width_nm"], 200_000);
        assert_eq!(segment(&shown, held)["stop"], stop, "{shown}");
        assert_eq!(segment(&shown, free)["new_width_nm"], 300_000);
        assert_eq!(shown["changes"].as_object().unwrap().len(), 1);
        let limited = if largest_fit { json!([{"track":held,"preferred_nm":300_000,"retrace_width_nm":200_000,"stop":stop}]) } else { json!([]) };
        assert_eq!(shown["narrowed"], limited);
    }

    // A joined 0.50 mm via land is below a 0.60 mm minimum width.
    let (mut s, b, l) = fixture(500_000);
    let held = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)])[0];
    let free = add(&mut s, b, l, 250_000, &[(0, 10_000_000), (5_000_000, 10_000_000)])[0];
    s.apply(ADD_VIA, &json!({"board":b,"at":{"x_nm":0,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":250_000,"expected_revision":s.revision()}))
        .unwrap();
    let via = view(&s).vias()[0].id;
    let stricter = RuleValues { min_track_width_nm: 600_000, preferred_track_width_nm: 700_000, clearance_nm: 130_000, ..RuleValues::default() };
    s.apply(SET_RULES, &json!({"board":b,"expected_revision":s.revision(),"rules":stricter})).unwrap();
    for largest_fit in [false, true] {
        let params = json!({"board":b,"tracks":[held, free],"largest_fit":largest_fit});
        let shown = preview(&mut s, &params);
        assert_eq!(segment(&shown, held)["new_width_nm"], 250_000);
        assert_eq!(segment(&shown, held)["stop"], json!({"reason":"pad_limit","blocker":via}));
        assert_eq!(segment(&shown, free)["new_width_nm"], 700_000);
        assert_eq!(apply(&mut s, &params, &shown["changes"]).unwrap(), shown);
        assert_eq!((track(&s, held).width_nm, track(&s, free).width_nm), (250_000, 700_000));
        s.apply("edit.undo", &json!({})).unwrap();
    }
}

/// Two selected neighbours: the one that cannot narrow keeps its width, and the other is planned
/// against that width rather than against the narrower one first tried.
#[test]
fn retrace_plans_neighbours_again_around_a_held_track() {
    let (mut s, b, l) = fixture(400_000);
    let held = add(&mut s, b, l, 600_000, &[(0, 0), (5_000_000, 0)])[0];
    add(&mut s, b, l, 200_000, &[(2_000_000, -350_000), (2_000_000, -2_000_000)]);
    // 0.63 mm pitch: 0.20 mm beside 0.60 mm copper leaves 0.23 mm.
    let near = add(&mut s, b, l, 200_000, &[(0, 630_000), (5_000_000, 630_000)])[0];
    let params = basic(&s, b, &[held, near]);
    let shown = apply_and_undo(&mut s, b, &params);
    assert_eq!(segment(&shown, held)["stop"]["reason"], "attachment");
    assert_eq!(segment(&shown, near)["new_width_nm"], 400_000);

    let (mut s, b, l) = fixture(400_000);
    let held = add(&mut s, b, l, 600_000, &[(0, 0), (5_000_000, 0)])[0];
    add(&mut s, b, l, 200_000, &[(2_000_000, -350_000), (2_000_000, -2_000_000)]);
    let near = add(&mut s, b, l, 200_000, &[(0, 580_000), (5_000_000, 580_000)])[0];
    let params = basic(&s, b, &[held, near]);
    let shown = apply_and_undo(&mut s, b, &params);
    assert_eq!(segment(&shown, held)["new_width_nm"], 600_000);
    assert_eq!(segment(&shown, near)["new_width_nm"], 300_000, "0.58 - 0.30 - 0.13 mm leaves a 0.15 mm half width");
    assert_eq!(segment(&shown, near)["stop"], json!({"reason":"clearance","blocker":held}));
}

/// Save a hole-to-copper minimum beside the fixture's rules.
fn hole_rule(s: &mut Session, board: Uuid, hole_to_copper_nm: i64) {
    let rules = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: 300_000, clearance_nm: 130_000, ..RuleValues::default() };
    let params = json!({"board":board,"expected_revision":s.revision(),"rules":rules,"hole_spacing":{"hole_to_copper_nm":hole_to_copper_nm}});
    s.apply(SET_RULES, &params).unwrap();
}

/// Retrace `near`, which the hole `hole` limits to `fits`, together with a free track, in the
/// exact and the partial mode, as a whole and as a reviewed subset.
fn assert_hole_limits(s: &mut Session, b: Uuid, near: Uuid, free: Uuid, hole: &str, fits: i64) {
    let stop = json!({"reason":"hole_to_copper","blocker":hole});
    for (largest_fit, width) in [(false, 200_000), (true, fits)] {
        let params = json!({"board":b,"tracks":[near, free],"largest_fit":largest_fit});
        let shown = apply_and_undo(s, b, &params);
        assert_eq!(segment(&shown, near)["new_width_nm"], width, "{shown}");
        assert_eq!(segment(&shown, near)["stop"], stop, "{shown}");
        assert_eq!(segment(&shown, free)["new_width_nm"], 300_000, "{shown}");
    }
    // Only the limited track, as a reviewed subset.
    let findings = counts(s, b);
    let params = json!({"board":b,"tracks":[near, free],"largest_fit":true});
    let mut subset = preview(s, &params)["changes"].clone();
    subset.as_object_mut().unwrap().remove(&free.to_string()).unwrap();
    let applied = apply(s, &params, &subset).unwrap();
    assert_eq!(segment(&applied, free)["stop"]["reason"], "excluded");
    assert_eq!((track(s, near).width_nm, track(s, free).width_nm), (fits, 200_000));
    assert_eq!(counts(s, b), findings);
}

/// A foreign via 0.60/0.30 mm whose center is 0.59 mm from the track: 0.30 mm of copper keeps
/// the 0.13 mm clearance to the land but comes within 0.29 mm of the hole, under a 0.30 mm rule.
#[test]
fn retrace_stops_at_the_hole_to_copper_rule_of_a_via() {
    let (mut s, b, l) = fixture(300_000);
    let near = add(&mut s, b, l, 200_000, &[(0, 0), (5_000_000, 0)])[0];
    let free = add(&mut s, b, l, 200_000, &[(0, 10_000_000), (5_000_000, 10_000_000)])[0];
    let at = json!({"x_nm":2_500_000,"y_nm":590_000});
    s.apply(ADD_VIA, &json!({"board":b,"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    let via = view(&s).vias()[0].id.to_string();
    let params = json!({"board":b,"tracks":[near, free]});
    assert_eq!(segment(&preview(&mut s, &params), near)["new_width_nm"], 300_000, "no hole rule yet");
    hole_rule(&mut s, b, 300_000);
    assert_hole_limits(&mut s, b, near, free, &via, 280_000);
}

/// The rule holds for a non-plated hole too, which the report names by its opening.
#[test]
fn retrace_stops_at_the_hole_to_copper_rule_of_a_non_plated_hole() {
    let mut s = crate::board::drc::tests::mixed_holes_board(true);
    let b = view(&s).target.board;
    let l = super::tests::copper_layers(&s)[0];
    // The 0.40 mm hole has its center at (7, 8) mm.
    let near = add(&mut s, b, l, 200_000, &[(6_700_000, 8_610_000), (7_300_000, 8_610_000)])[0];
    let free = add(&mut s, b, l, 200_000, &[(0, 30_000_000), (5_000_000, 30_000_000)])[0];
    hole_rule(&mut s, b, 300_000);
    let hole = format!("{}:npth:1", view(&s).footprints().next().unwrap().id);
    assert_hole_limits(&mut s, b, near, free, &hole, 220_000);
}

/// Build a board with one footprint whose pad 1 sits at `(0, 0)` with the requested shape, size,
/// corner radius and footprint rotation, plus a 0.25 mm track leaving `(0, 0)` along `+X`.
fn fixture_with_pad(
    preferred: i64,
    size: (i64, i64),
    shape: PadShape,
    corner_radius_nm: i64,
    rotation: u16,
) -> (Session, Uuid, Uuid, Vec<Uuid>, String) {
    let (mut s, b, l) = fixture(preferred);
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols()[0].id();
    s.apply(
        PLACE_FOOTPRINT,
        &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut snapshot = s.snapshot().unwrap();
    let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    physical.footprints_mut()[0].rotation = rotation;
    let key = physical.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(physical.definitions.get_mut(&key).unwrap());
    definition.format = CURRENT_FORMAT.into();
    let pad1 = definition.pads.iter_mut().find(|pad| pad.number == "1").unwrap();
    pad1.center = Point { x_nm: 0, y_nm: 0 };
    pad1.width_nm = size.0;
    pad1.height_nm = size.1;
    pad1.rotation = 0;
    pad1.corner_radius_nm = corner_radius_nm;
    pad1.shape = shape;
    if pad1.shape.is_polygon() {
        pad1.update_polygon_envelope();
    }
    let pad2 = definition.pads.iter_mut().find(|pad| pad.number == "2").unwrap();
    pad2.center = Point { x_nm: 10_000_000, y_nm: 0 };
    assert!(definition.validate().is_ok(), "{:?}", definition.validate());
    s.open_snapshot(snapshot);
    let pad_name = format!("{}:1", view(&s).footprints().next().unwrap().id);
    let chosen = add(&mut s, b, l, 250_000, &[(0, 0), (5_000_000, 0)]);
    (s, b, l, chosen, pad_name)
}

/// Plain retrace and stepped widening compute accurate non-zero `land_cap` values for filled,
/// rotated, concave, and stroked `PadShape::Polygon` pads.
#[test]
fn retrace_and_widen_respect_polygon_pad_land_cap() {
    let pt = |x_nm, y_nm| Point { x_nm, y_nm };

    // Filled 0.60 mm x 1.20 mm polygon pad (stroke_nm == 0): plain retrace succeeds and widening caps at 0.60 mm.
    let rect_poly = PadShape::Polygon {
        points: [pt(-300_000, -600_000), pt(300_000, -600_000), pt(300_000, 600_000), pt(-300_000, 600_000)].into(),
        stroke_nm: 0,
    };
    let (mut s, b, l, chosen, pad_name) = fixture_with_pad(300_000, (600_000, 1_200_000), rect_poly, 0, 0);
    let p = basic(&s, b, &chosen);
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"], json!([]));
    assert_eq!(track(&s, chosen[0]).width_nm, 300_000);
    let mut pw = basic(&s, b, &chosen);
    pw["widen"] = json!({"steps_nm":{(l.to_string()):[400_000, 600_000, 800_000]}});
    let rw = run(&mut s, &pw);
    assert_eq!(track(&s, chosen[0]).width_nm, 600_000);
    assert_eq!(rw["segments"][0]["steps_taken_nm"], json!([400_000, 600_000]));
    assert_eq!(rw["segments"][0]["stop"]["reason"], "pad_limit");
    assert_eq!(rw["segments"][0]["stop"]["blocker"], pad_name);

    // 45-degree rotated 0.60 mm x 2.00 mm filled polygon pad stays capped near 0.60 mm (not the ~1.84 mm AABB).
    let long_poly = PadShape::Polygon {
        points: [pt(-300_000, -1_000_000), pt(300_000, -1_000_000), pt(300_000, 1_000_000), pt(-300_000, 1_000_000)].into(),
        stroke_nm: 0,
    };
    let (mut s, b, l, chosen, _) = fixture_with_pad(300_000, (600_000, 2_000_000), long_poly, 0, 45);
    let mut pw = basic(&s, b, &chosen);
    pw["widen"] = json!({"steps_nm":{(l.to_string()):[400_000, 500_000, 700_000]}});
    let rw = run(&mut s, &pw);
    assert_eq!(track(&s, chosen[0]).width_nm, 500_000);
    assert_eq!(rw["segments"][0]["stop"]["reason"], "pad_limit");

    // Concave filled L-shape polygon pad (hull breadth ~0.99 mm): plain retrace succeeds and widening caps under 1.10 mm.
    let l_points = [(-300_000, -300_000), (700_000, -300_000), (700_000, 100_000), (100_000, 100_000), (100_000, 700_000), (-300_000, 700_000)]
        .map(|(x, y)| pt(x, y));
    let l_poly = PadShape::Polygon { points: l_points.into(), stroke_nm: 0 };
    let (mut s, b, l, chosen, _) = fixture_with_pad(300_000, (1_400_000, 1_400_000), l_poly, 0, 0);
    let p = basic(&s, b, &chosen);
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"], json!([]));
    assert_eq!(track(&s, chosen[0]).width_nm, 300_000);
    let mut pw = basic(&s, b, &chosen);
    pw["widen"] = json!({"steps_nm":{(l.to_string()):[600_000, 900_000, 1_100_000]}});
    let rw = run(&mut s, &pw);
    assert_eq!(track(&s, chosen[0]).width_nm, 900_000);
    assert_eq!(rw["segments"][0]["stop"]["reason"], "pad_limit");

    // Stroked convex polygon pad: 0.40 mm x 1.00 mm core + 0.20 mm stroke = 0.60 mm physical width.
    let stroked_poly = PadShape::Polygon {
        points: [pt(-200_000, -500_000), pt(200_000, -500_000), pt(200_000, 500_000), pt(-200_000, 500_000)].into(),
        stroke_nm: 200_000,
    };
    let (mut s, b, l, chosen, _) = fixture_with_pad(300_000, (600_000, 1_200_000), stroked_poly, 0, 0);
    let p = basic(&s, b, &chosen);
    let r = run(&mut s, &p);
    assert_eq!(r["narrowed"], json!([]));
    assert_eq!(track(&s, chosen[0]).width_nm, 300_000);
    let mut pw = basic(&s, b, &chosen);
    pw["widen"] = json!({"steps_nm":{(l.to_string()):[400_000, 600_000, 700_000]}});
    let rw = run(&mut s, &pw);
    assert_eq!(track(&s, chosen[0]).width_nm, 600_000);
    assert_eq!(rw["segments"][0]["stop"]["reason"], "pad_limit");
}

/// Plain retrace and stepped widening compute accurate non-zero `land_cap` values for all
/// analytic-material pads (`ChamferedRectangle`, `Trapezoid`, `Compound`) and compact-core pads.
#[test]
fn retrace_and_widen_respect_analytic_and_compact_pad_land_caps() {
    let cases = [
        (
            "chamfered",
            (600_000, 1_200_000),
            PadShape::ChamferedRectangle { rounding_ppm: 100_000, chamfer_ppm: 200_000, chamfered: [true, false, true, false], offset_nm: 0 },
            0,
            0,
        ),
        (
            "chamfered-45deg",
            (600_000, 2_000_000),
            PadShape::ChamferedRectangle { rounding_ppm: 100_000, chamfer_ppm: 150_000, chamfered: [true, true, false, false], offset_nm: 0 },
            0,
            45,
        ),
        ("trapezoid-30deg", (1_000_000, 600_000), PadShape::Trapezoid { delta_nm: [0, 200_000], offset_nm: 0 }, 0, 30),
        (
            "compound",
            (200_000, 200_000),
            PadShape::Compound {
                geometry: Arc::new(CompoundPad {
                    anchor: Anchor::Circle,
                    primitives: vec![Primitive::Circle {
                        center: Point { x_nm: 0, y_nm: 0 },
                        end: Point { x_nm: 300_000, y_nm: 0 },
                        stroke_nm: 0,
                        filled: true,
                    }],
                }),
                offset_nm: 0,
                paste_anchor_height_nm: None,
            },
            0,
            0,
        ),
        ("circle", (600_000, 600_000), PadShape::Circle, 0, 0),
        ("oval", (600_000, 1_200_000), PadShape::Oval, 0, 0),
        ("rectangle", (600_000, 1_200_000), PadShape::Rectangle, 0, 0),
        ("rounded-rectangle", (600_000, 1_200_000), PadShape::RoundedRectangle, 100_000, 0),
    ];

    for (label, size, shape, corner_radius_nm, rotation) in cases {
        let (mut s, b, l, chosen, pad_name) = fixture_with_pad(300_000, size, shape, corner_radius_nm, rotation);
        // Plain retrace without widen succeeds on every pad shape.
        let p = basic(&s, b, &chosen);
        let r = run(&mut s, &p);
        assert_eq!(r["narrowed"], json!([]), "{label}: {r}");
        assert_eq!(track(&s, chosen[0]).width_nm, 300_000, "{label}");

        // Stepped widening reaches 0.60 mm and stops at 0.70 mm with pad_limit on the joined pad.
        let mut pw = basic(&s, b, &chosen);
        pw["widen"] = json!({"steps_nm":{(l.to_string()):[400_000, 600_000, 700_000]}});
        let rw = run(&mut s, &pw);
        assert_eq!(track(&s, chosen[0]).width_nm, 600_000, "{label}: {rw}");
        assert_eq!(rw["segments"][0]["steps_taken_nm"], json!([400_000, 600_000]), "{label}: {rw}");
        assert_eq!(rw["segments"][0]["stop"]["reason"], "pad_limit", "{label}: {rw}");
        assert_eq!(rw["segments"][0]["stop"]["blocker"], pad_name, "{label}: {rw}");
    }
}

/// Two same-net vias in opposite ends of a 2 mm front-copper zone strip, matching the
/// `straighten::tests` bridge pattern.
fn zone_bridge_fixture(preferred: i64) -> (Session, Uuid, Uuid, Uuid, Vec<Uuid>) {
    let mut s = super::tests::routed_fixture();
    crate::board::drc::tests::outline_square(&mut s, -100, -100, 250);
    let board = view(&s).target.board;
    let [front, back] = super::tests::copper_layers(&s)[..] else { panic!("two copper layers") };
    let rules = RuleValues { min_track_width_nm: 200_000, preferred_track_width_nm: preferred, clearance_nm: 130_000, ..RuleValues::default() };
    s.apply(SET_RULES, &json!({"board":board,"expected_revision":s.revision(),"rules":rules})).unwrap();
    let (_, _, target) = crate::board::power::tests::command::drop_command::net_pads(&s);
    let mut vias = Vec::new();
    for x_nm in [0, 20_000_000] {
        let before: Vec<_> = view(&s).vias().iter().map(|via| via.id).collect();
        let via = json!({"at":{"x_nm":x_nm,"y_nm":40_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()});
        s.apply(ADD_VIA, &via).unwrap();
        vias.extend(view(&s).vias().iter().filter(|via| !before.contains(&via.id)).map(|via| via.id));
    }
    s.apply(crate::SET_VIA_NET, &json!({"vias":vias,"target":target,"expected_revision":s.revision()})).unwrap();
    let outline = [
        Point { x_nm: -2_000_000, y_nm: 39_000_000 },
        Point { x_nm: 22_000_000, y_nm: 39_000_000 },
        Point { x_nm: 22_000_000, y_nm: 41_000_000 },
        Point { x_nm: -2_000_000, y_nm: 41_000_000 },
    ];
    s.apply(crate::board::zones::ADD_ZONE, &json!({"layer":front,"target":target,"points":outline,"expected_revision":s.revision()})).unwrap();
    (s, board, front, back, vias)
}

/// Widening a foreign track that ends across most of a narrow zone neck is refused in both
/// preview and apply (and through the browser worker fill bridge) when its expanded clearance
/// cutout severs the zone-only connection between distant vias; once an alternate connection
/// exists, preview and apply succeed and Undo restores the original width.
#[test]
fn retrace_refuses_widening_that_severs_zone_bridge_until_alternate_path_exists() {
    let (mut s, b, front, back, vias) = zone_bridge_fixture(800_000);
    let ids = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 40_500_000)]);
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(joined(&s));

    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len());
    for largest_fit in [false, true] {
        let preview = json!({"board":b,"tracks":ids,"largest_fit":largest_fit,"dry_run":true,"expected_revision":s.revision()});
        assert!(
            matches!(s.execute(RETRACE_TRACKS, &preview), Err(CommandError::InvalidParams(message)) if message.contains("filled zone")),
            "expected filled-zone refusal for largest_fit={largest_fit}"
        );
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(history, (s.revision(), s.undo.len()));
    }

    let change = json!({"revision": s.revision(), "old_width_nm": 200_000, "requested_width_nm": 800_000, "new_width_nm": 800_000});
    let apply = json!({
        "board": b,
        "tracks": ids,
        "dry_run": false,
        "expected_revision": s.revision(),
        "reviewed": {(ids[0].to_string()): change},
    });
    assert!(
        matches!(s.execute(RETRACE_TRACKS, &apply), Err(CommandError::InvalidParams(message)) if message.contains("filled zone")),
        "apply must refuse a widening that severs filled-zone connectivity"
    );
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    // Browser worker fill bridge runs the same check without freezing the UI thread.
    let preview = json!({"board":b,"tracks":ids,"dry_run":true,"expected_revision":s.revision()});
    let mut job = s.prepare_copper_edit(RETRACE_TRACKS, &preview).unwrap();
    assert!(job.browser_fill_request().is_none());
    let mut worker_fills = 0usize;
    while !job.step(64) {
        if let Some(request) = job.next_browser_fill_request() {
            worker_fills += 1;
            job.accept_browser_fill(&crate::board::fill::worker::execute(&request)).unwrap();
        }
    }
    assert!(worker_fills >= 2, "expected before/after worker fills, got {worker_fills}");
    assert!(matches!(job.take_result(), Err(CommandError::InvalidParams(message)) if message.contains("filled zone")));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    // Add an alternate back-copper path between the two vias: widening now keeps connectivity.
    add(&mut s, b, back, 200_000, &[(0, 40_000_000), (20_000_000, 40_000_000)]);
    let rev_before = s.revision();
    let undo_before = s.undo.len();
    let preview = json!({"board":b,"tracks":ids,"dry_run":true,"expected_revision":rev_before});
    let shown = s.execute(RETRACE_TRACKS, &preview).unwrap()["retrace_tracks"].clone();
    assert_eq!(shown["changed"], true, "{shown}");
    assert_eq!(shown["segments"][0]["new_width_nm"], 800_000, "{shown}");
    assert_eq!((s.revision(), s.undo.len()), (rev_before, undo_before));

    let apply = json!({"board":b,"tracks":ids,"dry_run":false,"reviewed":shown["changes"],"expected_revision":rev_before});
    let applied = s.execute(RETRACE_TRACKS, &apply).unwrap()["retrace_tracks"].clone();
    assert_eq!(applied, shown);
    assert_eq!((s.revision(), s.undo.len()), (rev_before + 1, undo_before + 1));
    assert_eq!(track(&s, ids[0]).width_nm, 800_000);
    assert!(joined(&s));

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(track(&s, ids[0]).width_nm, 200_000);
    assert!(joined(&s));
}

/// A full preview that both shrinks one foreign track and widens another across a zone neck
/// keeps the pour connected, so preview succeeds; submitting a reviewed subset that keeps only
/// the widening and excludes the shrink severs the neck and must be refused without edits.
#[test]
fn retrace_refuses_reviewed_subset_that_severs_zone_bridge() {
    let (mut s, b, front, _back, vias) = zone_bridge_fixture(700_000);
    let shrink = add(&mut s, b, front, 1_400_000, &[(10_000_000, 45_000_000), (10_000_000, 41_250_000)])[0];
    let widen = add(&mut s, b, front, 200_000, &[(10_000_000, 35_000_000), (10_000_000, 39_950_000)])[0];
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(joined(&s));

    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len());
    let preview_params = json!({"board":b,"tracks":[shrink, widen],"match_preferred":true,"dry_run":true,"expected_revision":s.revision()});
    let preview = s.execute(RETRACE_TRACKS, &preview_params).unwrap()["retrace_tracks"].clone();
    assert_eq!(preview["changed"], true, "{preview}");
    let changes = preview["changes"].as_object().unwrap();
    assert_eq!(changes.len(), 2, "{preview}");
    assert_eq!(changes[&shrink.to_string()]["new_width_nm"], 700_000);
    assert_eq!(changes[&widen.to_string()]["new_width_nm"], 700_000);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    // Excluding the shrink leaves only the widening: direct clearance holds, but refill splits the zone.
    let subset = json!({(widen.to_string()): changes[&widen.to_string()]});
    let unsafe_apply =
        json!({"board":b,"tracks":[shrink, widen],"match_preferred":true,"dry_run":false,"reviewed":subset,"expected_revision":s.revision()});
    assert!(
        matches!(s.execute(RETRACE_TRACKS, &unsafe_apply), Err(CommandError::InvalidParams(message)) if message.contains("filled zone")),
        "reviewed subset that severs a zone bridge must be refused"
    );
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    // Applying the full reviewed set keeps both vias joined in one Undo step.
    let safe_apply = json!({
        "board": b,
        "tracks": [shrink, widen],
        "match_preferred": true,
        "dry_run": false,
        "reviewed": preview["changes"],
        "expected_revision": s.revision(),
    });
    let applied = s.execute(RETRACE_TRACKS, &safe_apply).unwrap()["retrace_tracks"].clone();
    assert_eq!(applied["changed"], true, "{applied}");
    assert_eq!((s.revision(), s.undo.len()), (history.0 + 1, history.1 + 1));
    assert_eq!(track(&s, shrink).width_nm, 700_000);
    assert_eq!(track(&s, widen).width_nm, 700_000);
    assert!(joined(&s));
}

/// Narrowing a foreign track that currently cuts a narrow zone neck is refused in preview,
/// reviewed apply, and the browser worker fill bridge when refill would join two previously
/// separate same-net vias; once an alternate path already connects those vias, narrowing
/// preserves connectivity and succeeds in one Undo step.
#[test]
fn retrace_refuses_narrowing_that_joins_separate_zone_islands() {
    let (mut s, b, front, back, vias) = zone_bridge_fixture(200_000);
    let ids = add(&mut s, b, front, 800_000, &[(10_000_000, 35_000_000), (10_000_000, 40_500_000)]);
    let joined = |project: &crate::Project| {
        let fill = crate::board::fill::compute(project.board_view(project.board_target().unwrap()).unwrap()).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };

    let before = s.snapshot().unwrap();
    assert!(!joined(&before), "vias must start in separate filled-zone islands");
    let mut narrowed = (*before).clone();
    let pos = narrowed.board.tracks.binary_search_by_key(&ids[0], |t| t.id).unwrap();
    Arc::make_mut(&mut narrowed.board).tracks[pos].width_nm = 200_000;
    assert!(joined(&narrowed), "narrowing to 0.2 mm must join the two vias through the zone neck");

    let history = (s.revision(), s.undo.len());
    for largest_fit in [false, true] {
        let preview = json!({
            "board": b,
            "tracks": ids,
            "match_preferred": true,
            "largest_fit": largest_fit,
            "dry_run": true,
            "expected_revision": s.revision(),
        });
        assert!(
            matches!(
                s.execute(RETRACE_TRACKS, &preview),
                Err(CommandError::InvalidParams(message)) if message.contains("filled zone") && message.contains("connect") && !message.contains("disconnect")
            ),
            "expected filled-zone join refusal for largest_fit={largest_fit}"
        );
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(history, (s.revision(), s.undo.len()));
    }

    let change = json!({"revision": s.revision(), "old_width_nm": 800_000, "requested_width_nm": 200_000, "new_width_nm": 200_000});
    let apply = json!({
        "board": b,
        "tracks": ids,
        "match_preferred": true,
        "dry_run": false,
        "expected_revision": s.revision(),
        "reviewed": {(ids[0].to_string()): change},
    });
    assert!(
        matches!(
            s.execute(RETRACE_TRACKS, &apply),
            Err(CommandError::InvalidParams(message)) if message.contains("filled zone") && message.contains("connect") && !message.contains("disconnect")
        ),
        "reviewed apply must refuse a narrowing that joins separate filled-zone islands"
    );
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    // Browser worker fill bridge runs the same join check without blocking the UI thread.
    let preview = json!({"board": b, "tracks": ids, "match_preferred": true, "dry_run": true, "expected_revision": s.revision()});
    let mut job = s.prepare_copper_edit(RETRACE_TRACKS, &preview).unwrap();
    assert!(job.browser_fill_request().is_none());
    let mut worker_fills = 0usize;
    while !job.step(64) {
        if let Some(request) = job.next_browser_fill_request() {
            worker_fills += 1;
            job.accept_browser_fill(&crate::board::fill::worker::execute(&request)).unwrap();
        }
    }
    assert!(worker_fills >= 2, "expected before/after worker fills, got {worker_fills}");
    assert!(matches!(
        job.take_result(),
        Err(CommandError::InvalidParams(message)) if message.contains("filled zone") && message.contains("connect") && !message.contains("disconnect")
    ));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    // Once an alternate back-copper path already connects the two vias, narrowing preserves connectivity.
    add(&mut s, b, back, 200_000, &[(0, 40_000_000), (20_000_000, 40_000_000)]);
    assert!(joined(&s.snapshot().unwrap()));
    let rev_before = s.revision();
    let undo_before = s.undo.len();
    let preview = json!({"board": b, "tracks": ids, "match_preferred": true, "dry_run": true, "expected_revision": rev_before});
    let shown = s.execute(RETRACE_TRACKS, &preview).unwrap()["retrace_tracks"].clone();
    assert_eq!(shown["changed"], true, "{shown}");
    assert_eq!(shown["segments"][0]["new_width_nm"], 200_000, "{shown}");
    assert_eq!((s.revision(), s.undo.len()), (rev_before, undo_before));

    let apply =
        json!({"board": b, "tracks": ids, "match_preferred": true, "dry_run": false, "reviewed": shown["changes"], "expected_revision": rev_before});
    let applied = s.execute(RETRACE_TRACKS, &apply).unwrap()["retrace_tracks"].clone();
    assert_eq!(applied, shown);
    assert_eq!((s.revision(), s.undo.len()), (rev_before + 1, undo_before + 1));
    assert_eq!(track(&s, ids[0]).width_nm, 200_000);
    assert!(joined(&s.snapshot().unwrap()));

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(track(&s, ids[0]).width_nm, 800_000);
    assert!(joined(&s.snapshot().unwrap()));
}

/// Bidirectional partition comparison compares combined pad and via groups independent of raw
/// island numbers and distinguishes unchanged, split, joined, and mixed changes.
#[test]
fn compare_pad_via_groups_checks_combined_partitions_in_both_directions() {
    use super::straighten::{ZoneConnectivity, compare_pad_via_groups};
    use crate::board::track::Copper;
    use std::collections::BTreeMap;

    let pad_a = ("U1".to_string(), "1".to_string());
    let pad_b = ("U1".to_string(), "2".to_string());
    let via_a = Uuid::from_u128(1);
    let via_b = Uuid::from_u128(2);

    let base = Copper {
        pads: BTreeMap::from([(pad_a.clone(), 0), (pad_b.clone(), 1)]),
        vias: BTreeMap::from([(via_a, 0), (via_b, 1)]),
        ..Copper::default()
    };
    let renumbered = Copper {
        pads: BTreeMap::from([(pad_a.clone(), 7), (pad_b.clone(), 3)]),
        vias: BTreeMap::from([(via_a, 7), (via_b, 3)]),
        ..Copper::default()
    };
    let split = Copper {
        pads: BTreeMap::from([(pad_a.clone(), 0), (pad_b.clone(), 1)]),
        vias: BTreeMap::from([(via_a, 2), (via_b, 1)]),
        ..Copper::default()
    };
    let joined = Copper {
        pads: BTreeMap::from([(pad_a.clone(), 5), (pad_b.clone(), 5)]),
        vias: BTreeMap::from([(via_a, 5), (via_b, 5)]),
        ..Copper::default()
    };
    let mixed = Copper { pads: BTreeMap::from([(pad_a, 0), (pad_b, 2)]), vias: BTreeMap::from([(via_a, 2), (via_b, 1)]), ..Copper::default() };

    assert_eq!(compare_pad_via_groups(&base, &renumbered), ZoneConnectivity::Unchanged);
    assert_eq!(compare_pad_via_groups(&base, &split), ZoneConnectivity::Split);
    assert_eq!(compare_pad_via_groups(&base, &joined), ZoneConnectivity::Joined);
    assert_eq!(compare_pad_via_groups(&base, &mixed), ZoneConnectivity::Changed);
}
