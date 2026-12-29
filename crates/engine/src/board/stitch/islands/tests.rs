use super::*;
use crate::board::{
    fill::{REFILL_ZONES, UNFILL_ZONES, compute, worker},
    setup::LayerPurpose,
    track::{ADD_TRACKS, ADD_VIA, tests::view},
    zones::{ADD_ZONE, Options},
};
use crate::persistence::{decode_documents, encode_documents};

fn rect(x0: i64, y0: i64, x1: i64, y1: i64) -> Vec<Point> {
    [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|[x, y]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 }).to_vec()
}

fn mm(x: i64, y: i64) -> Point {
    Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 }
}

/// Build a clean 2-layer board with a 30x20 mm outline and two 0402 resistors on Net A (R1:1 - R2:1)
/// and two on Net B (R3:1 - R4:1). R1 is at (3, 10) mm, R2 at (26, 10) mm, R3 at (3, 17) mm, R4 at (26, 17) mm.
/// Returns `(session, front_layer, back_layer, net_a_target, net_b_target)`.
fn two_layer_board() -> (Session, Uuid, Uuid, Value, Value) {
    board_with_layers(2)
}

fn board_with_layers(count: usize) -> (Session, Uuid, Uuid, Value, Value) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": count, "expected_revision": s.revision()})).unwrap();
    for (x, y) in [(3, 10), (26, 10), (3, 17), (26, 17)] {
        s.apply(
            "schematic.place_symbol",
            &json!({"definition": "resistor", "x_nm": x * 1_000_000, "y_nm": y * 1_000_000, "expected_revision": s.revision()}),
        )
        .unwrap();
        let sym = s.project().unwrap().symbols().last().unwrap().id();
        s.apply(
            crate::PLACE_FOOTPRINT,
            &json!({"symbol": sym, "definition": "resistor-0402", "mapping": {"1": "1", "2": "2"}, "x_nm": x * 1_000_000, "y_nm": y * 1_000_000, "expected_revision": s.revision()}),
        )
        .unwrap();
    }
    let syms: Vec<_> = s.project().unwrap().symbols().iter().map(|sym| sym.id()).collect();
    s.apply(
        "schematic.connect_pins",
        &json!({"from": {"symbol": syms[0], "terminal": "1"}, "to": {"symbol": syms[1], "terminal": "1"}, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        "schematic.connect_pins",
        &json!({"from": {"symbol": syms[2], "terminal": "1"}, "to": {"symbol": syms[3], "terminal": "1"}, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(crate::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();

    let layers = view(&s).layers();
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let copper = track::copper_stack(s.project().unwrap());
    assert_eq!(copper.len(), count);
    s.apply(crate::ADD_DRAWING, &json!({"layer": outline, "points": rect(0, 0, 30, 20), "closed": true, "expected_revision": s.revision()})).unwrap();

    let fps: Vec<_> = view(&s).footprints().map(|f| f.id.clone()).collect();
    let net_a = view(&s).net_class_target_for_copper(&format!("{}:1", fps[0])).unwrap().unwrap();
    let net_b = view(&s).net_class_target_for_copper(&format!("{}:1", fps[2])).unwrap().unwrap();
    (s, copper[0], copper[count - 1], json!(net_a), json!(net_b))
}

fn route_pad_via(s: &mut Session, board: Uuid, layer: Uuid, pad: Point, via_y_mm: i64) -> Point {
    let via_at = Point { x_nm: pad.x_nm, y_nm: via_y_mm * 1_000_000 };
    s.apply(ADD_TRACKS, &json!({"board": board, "layer": layer, "width_nm": 250_000, "points": [pad, via_at], "expected_revision": s.revision()}))
        .unwrap();
    s.apply(ADD_VIA, &json!({"board": board, "at": via_at, "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": s.revision()}))
        .unwrap();
    via_at
}

fn route_barrier(s: &mut Session, board: Uuid, layer: Uuid, r3_pad1: Point, barrier_x_mm: i64) {
    let up = Point { x_nm: r3_pad1.x_nm, y_nm: 19_000_000 };
    s.apply(
        ADD_TRACKS,
        &json!({"board": board, "layer": layer, "width_nm": 500_000, "points": [r3_pad1, up, mm(barrier_x_mm, 19), mm(barrier_x_mm, 1)], "expected_revision": s.revision()}),
    )
    .unwrap();
}

/// Place a foreign-net barrier track across a top-layer zone to split it into two islands
/// (left connected to R1:1, right floating) while a bottom-layer zone spans both sides and
/// connects to the same net via a via near R1:1.
fn repairable_plus_connected_fixture() -> (Session, Uuid, Uuid, Uuid) {
    let (mut s, front, back, net_a, _net_b) = two_layer_board();
    let board = view(&s).target.board;
    let r1_pad1 = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_pad_via(&mut s, board, front, r1_pad1, 6);

    let r3_pad1 = view(&s).footprints().nth(2).unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_barrier(&mut s, board, front, r3_pad1, 12);

    let opts = Options { min_island_area_nm2: 0, ..Options::default() };
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": front, "target": net_a, "points": rect(1, 2, 22, 14), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    let top_zone = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;

    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": back, "net": net, "points": rect(1, 2, 22, 14), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();
    (s, top_zone, front, back)
}

fn stitch_islands(s: &mut Session, zone: Uuid, extra: Value) -> Result<Value, CommandError> {
    let mut params = json!({
        "board": view(s).target.board,
        "zone": zone,
        "expected_revision": s.revision(),
    });
    if let Some(obj) = extra.as_object() {
        for (k, v) in obj {
            params[k] = v.clone();
        }
    }
    s.execute(STITCH_POUR_ISLANDS, &params)
}

type DrcFingerprints = BTreeMap<String, usize>;

fn drc_fingerprints(s: &Session) -> DrcFingerprints {
    let report = s.check_design(&json!({"board": view(s).target.board})).unwrap();
    let mut counts = BTreeMap::new();
    let violations = report["violations"].as_array().unwrap();
    assert_eq!(report["total"], violations.len(), "test requires complete DRC output");
    for v in violations {
        *counts.entry(v.to_string()).or_insert(0) += 1;
    }
    counts
}

fn assert_no_new_drc_findings(before: &DrcFingerprints, after: &DrcFingerprints) {
    for (key, &after_count) in after {
        let before_count = before.get(key).copied().unwrap_or(0);
        assert!(after_count <= before_count, "new or regressed DRC finding {key:?}: before={before_count}, after={after_count}");
    }
}

fn reference_terminals_for_zone(s: &Session, zone_id: Uuid, layer: Uuid) -> (Uuid, BTreeSet<Terminal>, Vec<Point>) {
    let bv = view(s);
    let fill = compute(bv).unwrap();
    let lands = crate::board::track::lands(bv);
    let (groups, refs) = finish(analyze_components_incremental(bv, &fill, &lands, &AtomicBool::new(false))).unwrap();
    let (z_idx, z_fill) = fill.zones.iter().enumerate().find(|(_, z)| z.id == zone_id && z.layer == layer).unwrap();
    let ref_comp = refs[&z_fill.net];
    let terminals = groups[&ref_comp].pads.clone();
    assert!(!terminals.is_empty(), "reference component must have physical terminals");
    let mut disconnected_witnesses = Vec::new();
    for (i_idx, island) in z_fill.islands.iter().enumerate() {
        if fill.island_connectivity(z_idx, i_idx).unwrap().status != IslandStatus::Connected {
            disconnected_witnesses.push(fill::island_point(island).expect("disconnected island witness"));
        }
    }
    (z_fill.net, terminals, disconnected_witnesses)
}

fn assert_witnesses_reach_terminals(
    s: &Session,
    zone_id: Uuid,
    zone_net: Uuid,
    layer: Uuid,
    witnesses: &[Point],
    orig_terminals: &BTreeSet<Terminal>,
) {
    let bv = view(s);
    let fill = compute(bv).unwrap();
    let (zi, zone) = fill.zones.iter().enumerate().find(|(_, z)| z.id == zone_id && z.layer == layer).unwrap();
    assert_eq!(zone.net, zone_net);
    // Independent of the planner's proof: look up each original pad address in the
    // refilled copper partition and compare only within that fresh partition.
    for &w in witnesses {
        let ii = zone.islands.iter().position(|i| i.region.contains([w.x_nm, w.y_nm]).unwrap() == Some(true)).expect("old patch must survive");
        let conn = fill.island_connectivity(zi, ii).unwrap();
        assert_eq!(conn.status, IslandStatus::Connected);
        for terminal in orig_terminals {
            assert_eq!(conn.component, IslandComponent::Copper(fill.copper.pads[terminal]), "witness {w:?} lost {terminal:?}");
        }
    }
}

/// 1. Repairable patch beside an already-connected patch: dry-run parity, atomic single-undo
///    commit with a fresh stitch group, post-fill connectivity proof, zero new DRC findings,
///    repeat no-op without duplicates, undo, redo, and save/reopen parity.
#[test]
fn repairable_patch_beside_connected_dry_run_apply_repeat_undo_redo_reopen() {
    let (mut s, top_zone, front, _back) = repairable_plus_connected_fixture();
    let board = view(&s).target.board;
    let baseline_drc = drc_fingerprints(&s);
    let (zone_net, orig_terminals, old_disconnected_witnesses) = reference_terminals_for_zone(&s, top_zone, front);
    assert_eq!(old_disconnected_witnesses.len(), 1);

    let fill_before = compute(view(&s)).unwrap();
    let (tz_idx, tz_fill) = fill_before.zones.iter().enumerate().find(|(_, z)| z.id == top_zone && z.layer == front).unwrap();
    assert_eq!(tz_fill.islands.len(), 2, "expected 1 connected + 1 floating island on top zone");
    let statuses_before: Vec<_> = (0..tz_fill.islands.len()).map(|i| fill_before.island_connectivity(tz_idx, i).unwrap().status).collect();
    assert!(statuses_before.contains(&IslandStatus::Connected));
    assert!(statuses_before.contains(&IslandStatus::Floating));

    let rev0 = s.revision();
    let snap0 = s.snapshot().unwrap();
    let undo0 = s.undo.len();
    let dry = stitch_islands(&mut s, top_zone, json!({"layer": front, "dry_run": true})).unwrap();
    assert_eq!(s.revision(), rev0);
    assert!(Arc::ptr_eq(&snap0, &s.snapshot().unwrap()));
    assert_eq!(s.undo.len(), undo0);
    assert_eq!(dry["stitch_islands"]["dry_run"], true);
    assert_eq!(dry["stitch_islands"]["placed"], 1);
    assert_eq!(dry["stitch_islands"]["repaired"].as_array().unwrap().len(), 1);
    assert_eq!(dry["stitch_islands"]["already_connected"].as_array().unwrap().len(), 1);
    assert_eq!(dry["stitch_islands"]["still_disconnected"].as_array().unwrap().len(), 0);
    assert!(dry["stitch_islands"]["group"].is_null());
    let dry_at = dry["stitch_islands"]["vias"][0]["at"].clone();
    assert!(dry["stitch_islands"]["vias"][0].get("id").is_none());

    let applied = stitch_islands(&mut s, top_zone, json!({"layer": front, "dry_run": false})).unwrap();
    assert_eq!(s.revision(), rev0 + 1);
    assert_eq!(s.undo.len(), undo0 + 1);
    assert_eq!(applied["stitch_islands"]["placed"], 1);
    assert_eq!(applied["stitch_islands"]["vias"][0]["at"], dry_at);
    let via_id: Uuid = serde_json::from_value(applied["stitch_islands"]["vias"][0]["id"].clone()).unwrap();
    let group_id: Uuid = serde_json::from_value(applied["stitch_islands"]["group"].clone()).unwrap();
    let via = view(&s).vias().iter().find(|v| v.id == via_id).expect("placed via exists");
    assert_eq!(via.stitch_group, Some(group_id));

    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();
    assert_witnesses_reach_terminals(&s, top_zone, zone_net, front, &old_disconnected_witnesses, &orig_terminals);
    assert_no_new_drc_findings(&baseline_drc, &drc_fingerprints(&s));

    let rev1 = s.revision();
    let via_count1 = view(&s).vias().len();
    let repeat = stitch_islands(&mut s, top_zone, json!({"layer": front})).unwrap();
    assert_eq!(repeat["stitch_islands"]["placed"], 0);
    assert_eq!(repeat["stitch_islands"]["still_disconnected"].as_array().unwrap().len(), 0);
    assert_eq!(s.revision(), rev1);
    assert_eq!(view(&s).vias().len(), via_count1);

    s.execute("edit.undo", &json!({})).unwrap();
    assert!(view(&s).vias().iter().all(|v| v.id != via_id));
    s.execute("edit.redo", &json!({})).unwrap();
    assert!(view(&s).vias().iter().any(|v| v.id == via_id && v.stitch_group == Some(group_id)));

    let encoded = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&encoded).unwrap();
    let mut s2 = Session::default();
    s2.open_snapshot(reopened);
    assert!(view(&s2).vias().iter().any(|v| v.id == via_id && v.stitch_group == Some(group_id)));
}

/// 2. Same-zone multi-layer overlap and non-zone same-net copper (track) overlap.
#[test]
fn same_zone_multilayer_and_non_zone_track_overlap() {
    let (mut s, front, back, net_a, _net_b) = two_layer_board();
    let board = view(&s).target.board;
    let r1_pad1 = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_pad_via(&mut s, board, front, r1_pad1, 6);
    let r3_pad1 = view(&s).footprints().nth(2).unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_barrier(&mut s, board, front, r3_pad1, 12);
    let opts = Options { min_island_area_nm2: 0, ..Options::default() };
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layers": [front, back], "target": net_a, "points": rect(1, 2, 22, 14), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    let multi_zone = view(&s).zones()[0].id;
    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();

    let res = stitch_islands(&mut s, multi_zone, json!({})).unwrap();
    assert_eq!(res["stitch_islands"]["placed"], 1);
    assert_eq!(res["stitch_islands"]["still_disconnected"].as_array().unwrap().len(), 0);

    let (mut s2, front2, back2, net_a2, _) = two_layer_board();
    let board2 = view(&s2).target.board;
    let r1_p1 = view(&s2).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    let via_at = route_pad_via(&mut s2, board2, front2, r1_p1, 6);
    s2.apply(
        ADD_TRACKS,
        &json!({"board": board2, "layer": back2, "width_nm": 1_000_000, "points": [via_at, mm(20, 6)], "expected_revision": s2.revision()}),
    )
    .unwrap();
    let r3_p1 = view(&s2).footprints().nth(2).unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_barrier(&mut s2, board2, front2, r3_p1, 12);
    s2.apply(
        ADD_ZONE,
        &json!({"board": board2, "layer": front2, "target": net_a2, "points": rect(1, 2, 22, 14), "options": opts, "expected_revision": s2.revision()}),
    )
    .unwrap();
    let z2 = view(&s2).zones()[0].id;
    s2.execute(REFILL_ZONES, &json!({"board": board2})).unwrap();

    let res2 = stitch_islands(&mut s2, z2, json!({"layer": front2})).unwrap();
    assert_eq!(res2["stitch_islands"]["placed"], 1);
    assert_eq!(res2["stitch_islands"]["still_disconnected"].as_array().unwrap().len(), 0);
}

/// 3. Two disconnected patches sharing one component are repaired by a single via (no redundant vias).
#[test]
fn two_patches_sharing_component_use_single_via() {
    let (mut s, front, back, net_a, _) = two_layer_board();
    let board = view(&s).target.board;
    let r1_pad1 = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_pad_via(&mut s, board, front, r1_pad1, 6);

    let r3_pad1 = view(&s).footprints().nth(2).unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_barrier(&mut s, board, front, r3_pad1, 10);
    s.apply(ADD_TRACKS, &json!({"board": board, "layer": front, "width_nm": 500_000, "points": [mm(10, 19), mm(16, 19), mm(16, 1)], "expected_revision": s.revision()})).unwrap();

    // Connect middle and right patches together to R2:1 (Net A) via a back-layer bridge so they
    // form one shared Split component (disconnected from R1:1's reference component).
    let r2_pad1 = view(&s).footprints().nth(1).unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    s.apply(
        ADD_TRACKS,
        &json!({"board": board, "layer": front, "width_nm": 250_000, "points": [r2_pad1, mm(19, 12)], "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        ADD_VIA,
        &json!({"board": board, "at": mm(19, 12), "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        ADD_TRACKS,
        &json!({"board": board, "layer": back, "width_nm": 250_000, "points": [mm(19, 12), mm(13, 12)], "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        ADD_VIA,
        &json!({"board": board, "at": mm(13, 12), "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": s.revision()}),
    )
    .unwrap();

    let opts = Options { min_island_area_nm2: 0, ..Options::default() };
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": front, "target": net_a, "points": rect(1, 2, 22, 14), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    let top_zone = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;
    // Bottom connected zone covers only y=2..9 so it overlaps both middle and right patches without touching the bridge at y=12.
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": back, "net": net, "points": rect(1, 2, 22, 9), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();

    let (net, terminals, witnesses) = reference_terminals_for_zone(&s, top_zone, front);
    assert_eq!(witnesses.len(), 2);
    let res = stitch_islands(&mut s, top_zone, json!({"layer": front})).unwrap();
    assert_witnesses_reach_terminals(&s, top_zone, net, front, &witnesses, &terminals);
    assert_eq!(res["stitch_islands"]["placed"], 1, "one via must repair both patches sharing a component: {res:#}");
    assert_eq!(res["stitch_islands"]["repaired"].as_array().unwrap().len(), 2);
    assert_eq!(res["stitch_islands"]["vias"][0]["repaired_patches"], 2);
    assert_eq!(res["stitch_islands"]["still_disconnected"].as_array().unwrap().len(), 0);
}

/// 4. Connecting only to another orphan/isolated destination on another layer is NOT a repair.
#[test]
fn isolated_destination_is_not_repaired() {
    let (mut s, front, back, net_a, _) = two_layer_board();
    let board = view(&s).target.board;
    let r3_pad1 = view(&s).footprints().nth(2).unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_barrier(&mut s, board, front, r3_pad1, 12);

    let opts = Options { min_island_area_nm2: 0, ..Options::default() };
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": front, "target": net_a, "points": rect(1, 2, 22, 14), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    let top_zone = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;
    // Bottom zone ONLY under the right floating island [14, 2]..[22, 14] — itself an orphan with no connection to R1:1.
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": back, "net": net, "points": rect(14, 2, 22, 14), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();

    let rev = s.revision();
    let res = stitch_islands(&mut s, top_zone, json!({"layer": front})).unwrap();
    assert_eq!(res["stitch_islands"]["placed"], 0);
    assert_eq!(s.revision(), rev, "no-op must not change revision");
    let remaining = res["stitch_islands"]["still_disconnected"].as_array().unwrap();
    assert_eq!(remaining.len(), 1);
    assert!(remaining[0]["reason"].as_str().is_some_and(|r| !r.is_empty()));
}

/// 5. Blocked first choice (foreign obstacle + void) finds an alternative site, while
///    a second patch with no reachable overlap stays visible (partial success).
#[test]
fn blocked_first_choice_void_foreign_obstacle_and_partial_success() {
    let (mut s, front, back, net_a, _) = two_layer_board();
    let board = view(&s).target.board;
    let r1_pad1 = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_pad_via(&mut s, board, front, r1_pad1, 6);

    let r3_pad1 = view(&s).footprints().nth(2).unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_barrier(&mut s, board, front, r3_pad1, 10);
    s.apply(ADD_TRACKS, &json!({"board": board, "layer": front, "width_nm": 500_000, "points": [mm(10, 19), mm(18, 19), mm(18, 1)], "expected_revision": s.revision()})).unwrap();

    // Foreign-net obstacle on BACK layer right through the center of the middle patch (x=14, y=2..14).
    s.apply(
        ADD_VIA,
        &json!({"board": board, "at": mm(14, 19), "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        ADD_TRACKS,
        &json!({"board": board, "layer": back, "width_nm": 1_000_000, "points": [mm(14, 19), mm(14, 2)], "expected_revision": s.revision()}),
    )
    .unwrap();

    let opts = Options { min_island_area_nm2: 0, ..Options::default() };
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": front, "target": net_a, "points": rect(1, 2, 24, 14), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    let top_zone = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;

    // Bottom connected zone covers [1, 2]..[17, 14] with a void cutout under x=12..13, y=6..10,
    // and does NOT extend under the right patch [19, 2]..[24, 14] -> partial success.
    s.apply(
        ADD_ZONE,
        &json!({
            "board": board,
            "layer": back,
            "net": net,
            "points": rect(1, 2, 17, 14),
            "holes": [rect(12, 6, 13, 10)],
            "options": opts,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();

    let baseline_drc = drc_fingerprints(&s);
    let res = stitch_islands(&mut s, top_zone, json!({"layer": front})).unwrap();
    assert_eq!(res["stitch_islands"]["placed"], 1, "middle patch must find alternative site around obstacle+void: {res:#}");
    assert_eq!(res["stitch_islands"]["repaired"].as_array().unwrap().len(), 1);
    let remaining = res["stitch_islands"]["still_disconnected"].as_array().unwrap();
    assert_eq!(remaining.len(), 1, "right patch with no bottom overlap must remain visible in still_disconnected");
    assert_no_new_drc_findings(&baseline_drc, &drc_fingerprints(&s));
}

/// 6. Stale revision, canceled cooperative job, browser-worker parity, unfilled refusal, and reused group refusal.
#[test]
fn stale_canceled_browser_parity_unfilled_and_group_checks() {
    let (mut s, top_zone, front, _back) = repairable_plus_connected_fixture();
    let board = view(&s).target.board;
    let rev = s.revision();
    let snap = s.snapshot().unwrap();

    let err = s
        .execute(STITCH_POUR_ISLANDS, &json!({"board": board, "zone": top_zone, "layer": front, "expected_revision": rev.saturating_sub(1)}))
        .unwrap_err();
    assert!(matches!(err, CommandError::StaleRevision { .. }), "expected StaleRevision, got {err:?}");
    assert!(Arc::ptr_eq(&snap, &s.snapshot().unwrap()));

    let params = json!({"board": board, "zone": top_zone, "layer": front, "expected_revision": rev});
    let mut job = s.prepare_copper_edit(STITCH_POUR_ISLANDS, &params).unwrap();
    job.cancellation().store(true, std::sync::atomic::Ordering::Release);
    while !job.step(16) {}
    assert!(job.take_result().unwrap().is_none());
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&snap, &s.snapshot().unwrap()));

    // Browser-worker fill parity: drive with_browser_fill(true) through fill::worker::execute
    // and assert full report parity (vias, repaired, already_connected, still_disconnected, placed).
    let native_dry = stitch_islands(&mut s, top_zone, json!({"layer": front, "dry_run": true})).unwrap();
    let browser_params = json!({"board": board, "zone": top_zone, "layer": front, "expected_revision": rev, "dry_run": true});
    let mut bjob = s.prepare_copper_edit(STITCH_POUR_ISLANDS, &browser_params).unwrap().with_browser_fill(true);
    for _ in 0..10_000 {
        if bjob.step(16) {
            break;
        }
        if let Some(req) = bjob.next_browser_fill_request() {
            let resp = worker::execute(&req);
            bjob.accept_browser_fill(&resp).unwrap();
        }
    }
    let prepared = bjob.take_result().unwrap().unwrap();
    let (_, browser_report) = s.commit_copper_edit_with_report(prepared).unwrap();
    let browser_report = browser_report.unwrap();
    assert_eq!(browser_report["stitch_islands"], native_dry["stitch_islands"]);
    assert_eq!(s.revision(), rev);

    s.execute(UNFILL_ZONES, &json!({"board": board})).unwrap();
    let unfilled_err = stitch_islands(&mut s, top_zone, json!({"layer": front})).unwrap_err();
    assert!(matches!(unfilled_err, CommandError::Unavailable(_)), "expected Unavailable on unfilled board, got {unfilled_err:?}");
    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();

    let first = stitch_islands(&mut s, top_zone, json!({"layer": front})).unwrap();
    let used_group = first["stitch_islands"]["group"].clone();
    let reuse_err = stitch_islands(&mut s, top_zone, json!({"layer": front, "group": used_group})).unwrap_err();
    assert!(matches!(reuse_err, CommandError::InvalidParams(_)), "expected InvalidParams on reused group, got {reuse_err:?}");
}

fn finish<T>(future: impl Future<Output = T>) -> T {
    let mut work = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(output) = work.as_mut().poll(&mut cx) {
            return output;
        }
    }
}

/// 7. F1: A small destination copper item wholly inside the proposed via's drill has zero
///    annular contact and must NOT be treated as a legal repair site.
#[test]
fn f1_annular_contact_rejects_destination_wholly_inside_drill() {
    let layer = Uuid::from_u128(1);
    let at = mm(10, 10);
    // 0.20 mm diameter destination pad centered at (10, 10) vs 0.60 mm via with 0.30 mm drill.
    let small_pad = Contour::capsule(at, at, 100_000.0);
    let dst_small =
        Destination::CopperItem { layer, contour: &small_pad, bounds: small_pad.bounds(), anchor: at, copper: std::sync::OnceLock::new() };
    let hole_tree = Tree::new(Vec::new());
    assert!(
        !finish(destination_contacts_via(&dst_small, at, 600_000, 300_000, &[], &hole_tree, &[])).unwrap(),
        "destination wholly inside the 0.30 mm drill must not pass annular contact"
    );

    // Shifting the via by 0.20 mm puts the pad into the annular ring (r in [0.15, 0.30] mm).
    let shifted = Point { x_nm: at.x_nm + 200_000, y_nm: at.y_nm };
    assert!(
        finish(destination_contacts_via(&dst_small, shifted, 600_000, 300_000, &[], &hole_tree, &[])).unwrap(),
        "shifted via overlapping the pad in its annular ring must pass annular contact"
    );
    let holes = [(String::new(), Contour::capsule(at, at, 125_000.0), Some(vec![layer]))];
    let tree = Tree::new(vec![holes[0].1.bounds()]);
    assert!(!finish(destination_contacts_via(&dst_small, shifted, 600_000, 300_000, &holes, &tree, &[])).unwrap());
}

/// 8. F2: A cutout in one reference layer must not poison the same XY coordinate for another
///    solid reference layer over a tight via-sized patch.
#[test]
fn f2_first_destination_cutout_does_not_poison_second_solid_reference_layer() {
    for cutout_layer in [1, 2] {
        let (mut s, front, _, net_a, _) = board_with_layers(4);
        let copper = track::copper_stack(s.project().unwrap());
        let board = view(&s).target.board;
        let pad = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
        route_pad_via(&mut s, board, front, pad, 6);
        let opts = Options { min_island_area_nm2: 0, ..Options::default() };
        // Exactly one possible center. The void covers half the source so the two
        // pours still intersect, but the first destination cannot cover a full disk.
        let source =
            rect(-3, -3, 3, 3).into_iter().map(|p| Point { x_nm: 14_000_000 + p.x_nm / 10, y_nm: 8_000_000 + p.y_nm / 10 }).collect::<Vec<_>>();
        s.apply(
            ADD_ZONE,
            &json!({"board": board, "layer": front, "target": net_a, "points": source, "options": opts, "expected_revision": s.revision()}),
        )
        .unwrap();
        let zone = view(&s).zones()[0].id;
        let net = view(&s).zones()[0].net;
        for (i, layer) in copper.iter().enumerate().take(3).skip(1) {
            let holes = if i == cutout_layer { vec![rect(14, 6, 15, 10)] } else { vec![] };
            s.apply(ADD_ZONE, &json!({"board": board, "layer": layer, "net": net, "points": rect(1, 2, 16, 14), "holes": holes, "options": opts, "expected_revision": s.revision()})).unwrap();
        }
        s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();
        let res = stitch_islands(&mut s, zone, json!({"layer": front, "via_diameter_nm": 600_000, "via_drill_nm": 300_000})).unwrap();
        assert_eq!(res["stitch_islands"]["placed"], 1, "{res:#}");
        assert_eq!(res["stitch_islands"]["vias"][0]["at"], json!(mm(14, 8)));
    }
}

/// 9. F3: Offset track within full outer radius (0.20 mm from closest permitted source center
///    for a 0.60 mm via) is discovered by overlap_box and repaired cleanly.
#[test]
fn f3_offset_track_within_outer_radius_is_discovered() {
    let layer = Uuid::from_u128(2);
    // Source island bounds [0, 0]..[2, 2] mm; with 0.6 mm via (r=0.3 mm), permitted centers are [0.3, 1.7] mm.
    let src_bounds = [0.0, 0.0, 2_000_000.0, 2_000_000.0];
    // Track centerline at x = 2.0 mm with width 0.20 mm -> track left edge at x = 1.90 mm,
    // which is 0.20 mm from x = 1.70 mm (inside 0.30 mm outer radius, outside 0.15 mm half-radius).
    let track = Contour::capsule(Point { x_nm: 2_000_000, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }, 100_000.0);
    let dst = Destination::CopperItem {
        layer,
        contour: &track,
        bounds: track.bounds(),
        anchor: Point { x_nm: 2_000_000, y_nm: 1_000_000 },
        copper: std::sync::OnceLock::new(),
    };
    let box_opt = overlap_box(src_bounds, &dst, 600_000);
    assert!(box_opt.is_some(), "full-radius expansion must discover side-overlapping track at 0.20 mm offset");
    let (cands, _) = generate_candidates(src_bounds, None, &dst, 600_000);
    assert!(!cands.is_empty());
    let hole_tree = Tree::new(Vec::new());
    assert!(
        cands.iter().any(|&p| finish(destination_contacts_via(&dst, p, 600_000, 300_000, &[], &hole_tree, &[])).unwrap()),
        "generated candidates must include a valid annular contact point on the offset track"
    );
}

#[test]
fn narrow_unsampled_destination_reports_search_limit_not_absence() {
    let (mut s, front, back, net_a, _) = two_layer_board();
    let board = view(&s).target.board;
    let pad = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_pad_via(&mut s, board, front, pad, 6);
    let opts = Options { min_island_area_nm2: 0, ..Options::default() };
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": front, "target": net_a, "points": rect(6, 7, 8, 9), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    let zone = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;
    // A 600002 nm strip accepts a disk at x=6710001 nm, between the grid probes.
    let mut left = rect(4, 6, 5, 11);
    let mut right = rect(7, 6, 12, 11);
    for i in [1, 2] {
        left[i].x_nm = 6_410_000;
    }
    for i in [0, 3] {
        right[i].x_nm = 7_010_002;
    }
    s.apply(ADD_ZONE, &json!({"board": board, "layer": back, "net": net, "points": rect(1, 2, 17, 14), "holes": [left,right], "options": opts, "expected_revision": s.revision()})).unwrap();
    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();
    let res = stitch_islands(&mut s, zone, json!({"layer": front, "via_diameter_nm": 600_000, "via_drill_nm": 300_000})).unwrap();
    assert_eq!(res["stitch_islands"]["still_disconnected"][0]["reason"], "bounded_search_exhausted", "{res:#}");
}

#[test]
fn disjoint_destination_walk_yields_even_without_a_single_hit() {
    let tree = Tree::new(vec![[0., 0., 1., 1.]; 127]);
    let mut batch = RouteBatch::default();
    let mut walk = std::pin::pin!(tree.candidates_incremental([100., 100., 200., 200.], 1., &mut batch));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    for _ in 0..3 {
        assert!(walk.as_mut().poll(&mut cx).is_pending());
    }
    assert!(finish(walk).is_empty());
}

#[test]
fn large_disjoint_reference_job_resumes_and_cancels_without_publishing() {
    let (mut s, front, back, net_a, _) = two_layer_board();
    let board = view(&s).target.board;
    let pad = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    let via = route_pad_via(&mut s, board, front, pad, 6);
    let path: Vec<_> = (0..=160).map(|i| Point { x_nm: via.x_nm + i * 100_000, y_nm: via.y_nm + (i % 2) * 100_000 }).collect();
    s.apply(ADD_TRACKS, &json!({"board":board,"layer":back,"width_nm":200_000,"points":path,"expected_revision":s.revision()})).unwrap();
    assert!(view(&s).tracks().len() > 128);
    s.apply(ADD_ZONE, &json!({"board":board,"layer":front,"target":net_a,"points":rect(8, 11, 18, 13),"expected_revision":s.revision()})).unwrap();
    let zone = view(&s).zones()[0].id;
    s.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    let source = s.snapshot().unwrap();
    let params = json!({"board":board, "zone":zone, "expected_revision":s.revision()});
    let _guard = crate::board::clearance::forbid_synchronous_geometry_for_tests();
    let mut full = s.prepare_copper_edit(STITCH_POUR_ISLANDS, &params).unwrap();
    let mut steps = 0;
    while !full.step(1) {
        steps += 1;
        assert!(steps < 100_000);
    }
    assert!(steps > 20);
    let candidate = full.take_result().unwrap().unwrap();
    assert!(!candidate.is_effectful());
    let report = s.commit_copper_edit_with_report(candidate).unwrap().1.unwrap();
    assert_eq!(report["stitch_islands"]["still_disconnected"][0]["reason"], "no_reachable_overlap");
    let mut job = s.prepare_copper_edit(STITCH_POUR_ISLANDS, &params).unwrap();
    for _ in 0..steps / 2 {
        assert!(!job.step(1));
    }
    job.cancellation().store(true, std::sync::atomic::Ordering::Release);
    assert!(job.step(1));
    assert!(job.take_result().unwrap().is_none());
    assert!(Arc::ptr_eq(&source, &s.snapshot().unwrap()));
}

/// 10. F4: Cooperative stitch job never invokes synchronous whole-board physical contact builds
///     and observes cancellation promptly on tiny step(1) budgets.
#[test]
fn f4_cooperative_job_forbids_sync_geometry_and_cancels_on_tiny_budget() {
    let (s, top_zone, front, _back) = repairable_plus_connected_fixture();
    let board = view(&s).target.board;
    let params = json!({"board": board, "zone": top_zone, "layer": front, "expected_revision": s.revision(), "dry_run": true});
    let mut job = s.prepare_copper_edit(STITCH_POUR_ISLANDS, &params).unwrap();
    let _guard = crate::board::clearance::forbid_synchronous_geometry_for_tests();
    let mut full = s.prepare_copper_edit(STITCH_POUR_ISLANDS, &params).unwrap();
    while !full.step(1) {}
    assert!(full.take_result().unwrap().is_some());
    assert!(!job.step(1), "tiny budget step(1) should yield cooperatively");
    job.cancellation().store(true, std::sync::atomic::Ordering::Release);
    let mut steps = 0usize;
    while !job.step(1) {
        steps += 1;
        assert!(steps < 64, "canceled job must retire within a few tiny cooperative steps");
    }
    assert!(job.take_result().unwrap().is_none());
}

/// 11. F5: Cold native, warm native, and browser worker dry-run reports agree on a center-void island.
#[test]
fn f5_cold_warm_and_browser_preview_parity_on_center_void_island() {
    let (mut s, front, back, net_a, _) = two_layer_board();
    let board = view(&s).target.board;
    let r1_pad1 = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_pad_via(&mut s, board, front, r1_pad1, 6);
    let r3_pad1 = view(&s).footprints().nth(2).unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_barrier(&mut s, board, front, r3_pad1, 12);

    let opts = Options { min_island_area_nm2: 0, ..Options::default() };
    // Right floating patch has a center void cutout so its bounding-box center is empty.
    s.apply(ADD_ZONE, &json!({"board": board, "layer": front, "target": net_a, "points": rect(1, 2, 22, 14), "holes": [rect(15, 6, 19, 10)], "options": opts, "expected_revision": s.revision()})).unwrap();
    let top_zone = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": back, "net": net, "points": rect(1, 2, 22, 14), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();

    // Cold native (freshly reopened snapshot without warm fill cache) vs warm native vs browser worker.
    let encoded = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut cold = Session::default();
    cold.open_snapshot(decode_documents(&encoded).unwrap());
    let cold_dry = stitch_islands(&mut cold, top_zone, json!({"layer": front, "dry_run": true})).unwrap();

    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();
    let warm_dry = stitch_islands(&mut s, top_zone, json!({"layer": front, "dry_run": true})).unwrap();

    let mut browser = Session::default();
    browser.open_snapshot(decode_documents(&encoded).unwrap());
    for dry_run in [true, false] {
        let params = json!({"board": board, "zone": top_zone, "layer": front, "expected_revision": browser.revision(), "dry_run": dry_run});
        let mut job = browser.prepare_copper_edit(STITCH_POUR_ISLANDS, &params).unwrap().with_browser_fill(true);
        let mut requests = 0;
        for _ in 0..10_000 {
            if job.step(16) {
                break;
            }
            if let Some(req) = job.next_browser_fill_request() {
                requests += 1;
                job.accept_browser_fill(&worker::execute(&req)).unwrap();
            }
        }
        assert!(requests >= 2, "worker must compute both the uncached baseline and the trial");
        let prepared = job.take_result().unwrap().unwrap();
        let report = browser.commit_copper_edit_with_report(prepared).unwrap().1.unwrap();
        if dry_run {
            assert_eq!(report["stitch_islands"], warm_dry["stitch_islands"], "browser and warm native reports must match");
        } else {
            assert_eq!(report["stitch_islands"]["vias"][0]["at"], warm_dry["stitch_islands"]["vias"][0]["at"]);
            assert_eq!(report["stitch_islands"]["repaired"], warm_dry["stitch_islands"]["repaired"]);
        }
    }
    assert_eq!(cold_dry["stitch_islands"], warm_dry["stitch_islands"], "cold and warm native reports must match");
    assert_eq!(cold_dry["stitch_islands"]["placed"], 1);
    for session in [&mut cold, &mut s] {
        let applied = stitch_islands(session, top_zone, json!({"layer": front})).unwrap();
        assert_eq!(applied["stitch_islands"]["vias"][0]["at"], cold_dry["stitch_islands"]["vias"][0]["at"]);
        assert_eq!(applied["stitch_islands"]["repaired"], cold_dry["stitch_islands"]["repaired"]);
    }
}
