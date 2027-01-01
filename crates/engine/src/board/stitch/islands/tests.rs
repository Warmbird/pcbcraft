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

#[test]
fn shared_track_site_beats_single_patch_pour_site() {
    use crate::board::zones::{Connection, PourKeepout};

    let (mut s, front, back, net_a, _) = board_with_layers(4);
    let board = view(&s).target.board;
    let copper = track::copper_stack(s.project().unwrap());
    let (inner, route) = (copper[1], copper[2]);
    let pad = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    let via_at = route_pad_via(&mut s, board, front, pad, 6);
    s.apply(
        ADD_TRACKS,
        &json!({"board": board, "layer": route, "width_nm": 1_000_000, "points": [via_at, mm(17, 6)], "expected_revision": s.revision()}),
    )
    .unwrap();
    let opts = Options { connection: Connection::Solid, ..Options::default() };
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layers": [front, inner], "target": net_a, "points": rect(10, 5, 18, 9), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    let zone = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": back, "net": net, "points": rect(1, 3, 13, 11), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    // Only the front patch overlaps the back reference pour. The reference track extends
    // past the inner keepout so a single via there can connect both floating patches.
    let mut project = s.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut project.board).pour_keepouts.push(PourKeepout {
        name: "Trim inner patch".into(),
        layers: vec![inner],
        points: rect(9, 4, 15, 10),
        holes: vec![],
    });
    s.open_snapshot(Arc::new(project));
    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();
    let baseline = drc_fingerprints(&s);
    let (zone_net, terminals, front_points) = reference_terminals_for_zone(&s, zone, front);
    let (_, _, inner_points) = reference_terminals_for_zone(&s, zone, inner);
    assert_eq!(front_points.len(), 1);
    assert_eq!(inner_points.len(), 1);
    let via_count = view(&s).vias().len();

    // Control: the competing single-patch pour site is legal when only the front is selected.
    let mut params = json!({"via_diameter_nm": 600_000, "via_drill_nm": 300_000, "dry_run": true});
    let mut front_only = params.clone();
    front_only["layer"] = json!(front);
    let single = stitch_islands(&mut s, zone, front_only).unwrap();
    assert_eq!(single["stitch_islands"]["placed"], 1);
    assert!(single["stitch_islands"]["vias"][0]["at"]["x_nm"].as_i64().unwrap() < 13_000_000);

    let preview = stitch_islands(&mut s, zone, params.clone()).unwrap();
    let dry = &preview["stitch_islands"];
    assert_eq!(dry["placed"], 1, "{dry:#}");
    assert_eq!(dry["vias"][0]["repaired_patches"], 2);
    assert_eq!(dry["repaired"].as_array().unwrap().len(), 2);
    assert_eq!(view(&s).vias().len(), via_count);
    params["dry_run"] = json!(false);
    let result = stitch_islands(&mut s, zone, params).unwrap();
    let applied = &result["stitch_islands"];
    assert_eq!(applied["placed"], 1);
    assert_eq!(applied["vias"][0]["at"], dry["vias"][0]["at"]);
    assert_eq!(applied["repaired"], dry["repaired"]);
    assert_eq!(applied["still_disconnected"], json!([]));
    assert_eq!(view(&s).vias().len(), via_count + 1);
    assert_witnesses_reach_terminals(&s, zone, zone_net, front, &front_points, &terminals);
    assert_witnesses_reach_terminals(&s, zone, zone_net, inner, &inner_points, &terminals);
    assert_no_new_drc_findings(&baseline, &drc_fingerprints(&s));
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
    let src_layer = Uuid::from_u128(99);
    let layer = Uuid::from_u128(1);
    let layers = [layer];
    let at = mm(10, 10);
    let canceled = AtomicBool::new(false);
    // 0.20 mm diameter destination pad centered at (10, 10) vs 0.60 mm via with 0.30 mm drill.
    let small_pad = Contour::capsule(at, at, 100_000.0);
    let dst_small =
        Destination::CopperItem { layers: &layers, contour: &small_pad, bounds: small_pad.bounds(), anchor: at, copper: std::sync::OnceLock::new() };
    let hole_tree = finish(BlockedTree::build_incremental::<[f64; 4]>(&[], |&b| b, &canceled)).unwrap();
    let drills = DrillContext { drilled_holes: &[], hole_tree: &hole_tree, accepted_vias: &[] };
    assert!(
        !finish(destination_contacts_via(&dst_small, src_layer, at, 600_000, 300_000, drills)).unwrap(),
        "destination wholly inside the 0.30 mm drill must not pass annular contact"
    );

    // Shifting the via by 0.20 mm puts the pad into the annular ring (r in [0.15, 0.30] mm).
    let shifted = Point { x_nm: at.x_nm + 200_000, y_nm: at.y_nm };
    assert!(
        finish(destination_contacts_via(&dst_small, src_layer, shifted, 600_000, 300_000, drills)).unwrap(),
        "shifted via overlapping the pad in its annular ring must pass annular contact"
    );
    let holes = [(String::new(), Contour::capsule(at, at, 125_000.0), Some(vec![layer]))];
    let tree = finish(BlockedTree::build_incremental(&holes, |(_, contour, _)| contour.bounds(), &canceled)).unwrap();
    let drills = DrillContext { drilled_holes: &holes, hole_tree: &tree, accepted_vias: &[] };
    assert!(!finish(destination_contacts_via(&dst_small, src_layer, shifted, 600_000, 300_000, drills)).unwrap());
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
    let src_layer = Uuid::from_u128(1);
    let layer = Uuid::from_u128(2);
    let layers = [layer];
    let canceled = AtomicBool::new(false);
    // Source island bounds [0, 0]..[2, 2] mm; with 0.6 mm via (r=0.3 mm), permitted centers are [0.3, 1.7] mm.
    let src_bounds = [0.0, 0.0, 2_000_000.0, 2_000_000.0];
    // Track centerline at x = 2.0 mm with width 0.20 mm -> track left edge at x = 1.90 mm,
    // which is 0.20 mm from x = 1.70 mm (inside 0.30 mm outer radius, outside 0.15 mm half-radius).
    let track = Contour::capsule(Point { x_nm: 2_000_000, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 2_000_000 }, 100_000.0);
    let dst = Destination::CopperItem {
        layers: &layers,
        contour: &track,
        bounds: track.bounds(),
        anchor: Point { x_nm: 2_000_000, y_nm: 1_000_000 },
        copper: std::sync::OnceLock::new(),
    };
    let box_opt = overlap_box(src_bounds, &dst, 600_000);
    assert!(box_opt.is_some(), "full-radius expansion must discover side-overlapping track at 0.20 mm offset");
    let (cands, _) = generate_candidates(src_bounds, None, &dst, 600_000);
    assert!(!cands.is_empty());
    let hole_tree = finish(BlockedTree::build_incremental::<[f64; 4]>(&[], |&b| b, &canceled)).unwrap();
    let drills = DrillContext { drilled_holes: &[], hole_tree: &hole_tree, accepted_vias: &[] };
    assert!(
        cands.iter().any(|&p| finish(destination_contacts_via(&dst, src_layer, p, 600_000, 300_000, drills)).unwrap()),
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
    let canceled = AtomicBool::new(false);
    let items = vec![[0., 0., 1., 1.]; 127];
    let tree = finish(BlockedTree::build_incremental(&items, |&b| b, &canceled)).unwrap();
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

/// 12. F1 (end-to-end): A solid reference pour over a tiny 0.20 mm SMD terminal opposite a
///     via-sized (0.60 mm) patch must NOT place a 0.30 mm drill that destroys the terminal,
///     while a wider patch that allows an offset site repairs cleanly while preserving the pad.
#[test]
fn f1_solid_reference_pour_over_tiny_smd_terminal_rejects_destructive_center_and_uses_offset() {
    use crate::board::definition::{CURRENT_FORMAT, CopperBinding, FootprintDefinition, PadShape, RectPad, Source};

    let build_board = |source_half_nm: i64| -> (Session, Uuid, Uuid, Point) {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board": true})).unwrap();
        s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();

        let tiny_def = FootprintDefinition {
            format: CURRENT_FORMAT.into(),
            library: "tiny-smd-lib".into(),
            id: "tiny-smd-res".into(),
            revision: 1,
            name: "Tiny SMD".into(),
            license: "MIT".into(),
            source: Source { kind: "test".into(), reference: "local".into(), locator: "tiny-smd".into() },
            pads: vec![
                RectPad {
                    number: "1".into(),
                    center: Point { x_nm: 0, y_nm: 0 },
                    width_nm: 200_000,
                    height_nm: 200_000,
                    rotation: 0,
                    shape: PadShape::Circle,
                    corner_radius_nm: 0,
                    copper: CopperBinding::ComponentSide,
                    drill_nm: None,
                    plated_slot: None,
                    finished_hole: None,
                    castellated: false,
                    machining: Vec::new(),
                    opposite_copper: None,
                    pad_stack: None,
                    process: None,
                },
                RectPad {
                    number: "2".into(),
                    center: Point { x_nm: 5_000_000, y_nm: 0 },
                    width_nm: 600_000,
                    height_nm: 600_000,
                    rotation: 0,
                    shape: PadShape::Rectangle,
                    corner_radius_nm: 0,
                    copper: CopperBinding::ComponentSide,
                    drill_nm: None,
                    plated_slot: None,
                    finished_hole: None,
                    castellated: false,
                    machining: Vec::new(),
                    opposite_copper: None,
                    pad_stack: None,
                    process: None,
                },
            ],
            non_plated_holes: Vec::new(),
            mechanical_slots: Vec::new(),
            user_layers: Vec::new(),
            layer_artwork: Vec::new(),
            fields: Vec::new(),
            process: None,
            net_ties: Vec::new(),
            jumper_groups: Vec::new(),
            rule_areas: Vec::new(),
            assets: Vec::new(),
            imported_body_models: Vec::new(),
            reference_images: Vec::new(),
            outline_cutouts: Vec::new(),
            outline_segments: Vec::new(),
            graphics: Vec::new(),
            artwork: Vec::new(),
            silkscreen: Vec::new(),
            reference: None,
            reference_offset: None,
            assembly_label: None,
            orientation: None,
            courtyard_required: false,
        };
        let manifest = json!({"format": crate::library::LIBRARY_FORMAT, "id": "tiny-smd-lib", "name": "Tiny SMD Lib", "license": "MIT"});
        s.execute(
            "library.load_source",
            &json!({"source": "tiny-smd-test", "documents": {
                "library.json": manifest.to_string(),
                "footprints/tiny.json": serde_json::to_string(&tiny_def).unwrap(),
            }}),
        )
        .unwrap();

        for (x, y) in [(10, 10), (24, 10)] {
            s.apply(
                "schematic.place_symbol",
                &json!({"definition": "resistor", "x_nm": x * 1_000_000, "y_nm": y * 1_000_000, "expected_revision": s.revision()}),
            )
            .unwrap();
        }
        let syms: Vec<_> = s.project().unwrap().symbols().iter().map(|sym| sym.id()).collect();
        s.apply(
            "schematic.connect_pins",
            &json!({"from": {"symbol": syms[0], "terminal": "1"}, "to": {"symbol": syms[1], "terminal": "1"}, "expected_revision": s.revision()}),
        )
        .unwrap();
        let comps: Vec<_> = s.project().unwrap().components().map(|c| c.id()).collect();
        // Place R1 on the bottom (back) layer at (10, 10) mm so its tiny 0.20 mm pad 1 sits at (10, 10) mm on back.
        s.apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({"component": comps[0], "library": "tiny-smd-lib", "definition": "tiny-smd-res", "definition_revision": 1, "mapping": {"1": "1", "2": "2"}, "expected_revision": s.revision()}),
        )
        .unwrap();
        s.apply(
            crate::PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component": comps[0], "x_nm": 10_000_000, "y_nm": 10_000_000, "side": "back", "expected_revision": s.revision()}),
        )
        .unwrap();
        s.apply(
            crate::PLACE_FOOTPRINT,
            &json!({"symbol": syms[1], "definition": "resistor-0402", "mapping": {"1": "1", "2": "2"}, "x_nm": 24_000_000, "y_nm": 10_000_000, "expected_revision": s.revision()}),
        )
        .unwrap();
        s.apply(crate::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();

        let layers = view(&s).layers();
        let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let copper = track::copper_stack(s.project().unwrap());
        let (front, back) = (copper[0], copper[1]);
        s.apply(crate::ADD_DRAWING, &json!({"layer": outline, "points": rect(0, 0, 30, 20), "closed": true, "expected_revision": s.revision()}))
            .unwrap();

        let board = view(&s).target.board;
        let r1 = view(&s).footprints().next().unwrap();
        let tiny_pad = r1.pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
        assert_eq!(tiny_pad, mm(10, 10));
        let net_a = view(&s).net_class_target_for_copper(&format!("{}:1", r1.id)).unwrap().unwrap();
        let opts = Options { min_island_area_nm2: 0, connection: crate::board::zones::Connection::Solid, ..Options::default() };

        // Solid reference pour on back covering tiny_pad at (10, 10).
        s.apply(
            ADD_ZONE,
            &json!({"board": board, "layer": back, "target": net_a, "points": rect(4, 4, 18, 16), "options": opts, "expected_revision": s.revision()}),
        )
        .unwrap();
        let net = view(&s).zones()[0].net;

        // Floating source patch on front centered directly over tiny_pad (10, 10).
        let source = [
            Point { x_nm: tiny_pad.x_nm - source_half_nm, y_nm: tiny_pad.y_nm - source_half_nm },
            Point { x_nm: tiny_pad.x_nm + source_half_nm, y_nm: tiny_pad.y_nm - source_half_nm },
            Point { x_nm: tiny_pad.x_nm + source_half_nm, y_nm: tiny_pad.y_nm + source_half_nm },
            Point { x_nm: tiny_pad.x_nm - source_half_nm, y_nm: tiny_pad.y_nm + source_half_nm },
        ];
        s.apply(ADD_ZONE, &json!({"board": board, "layer": front, "net": net, "points": source, "options": opts, "expected_revision": s.revision()}))
            .unwrap();
        let front_zone = view(&s).zones().iter().find(|z| z.layers.contains(&front)).unwrap().id;
        s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();
        (s, front_zone, front, tiny_pad)
    };

    // Case A: 0.60 mm square patch -> only possible via center is (10, 10), which drills away
    // the 0.20 mm SMD terminal with its 0.30 mm drill. Must be rejected despite solid back pour!
    let (mut s_tight, tight_zone, front, tiny_pad) = build_board(300_000);
    let rev = s_tight.revision();
    let res_tight = stitch_islands(&mut s_tight, tight_zone, json!({"layer": front, "via_diameter_nm": 600_000, "via_drill_nm": 300_000})).unwrap();
    assert_eq!(res_tight["stitch_islands"]["placed"], 0, "must reject drill that consumes tiny SMD terminal: {res_tight:#}");
    assert_eq!(s_tight.revision(), rev);
    assert_eq!(res_tight["stitch_islands"]["still_disconnected"].as_array().unwrap().len(), 1);
    assert_eq!(res_tight["stitch_islands"]["still_disconnected"][0]["reason"], "terminal_drill_conflict");

    // Case B: 2.0 mm square patch -> center (10, 10) is rejected, but an offset site preserves
    // the tiny SMD terminal and repairs the patch cleanly.
    let (mut s_wide, wide_zone, front, _) = build_board(1_000_000);
    let res_wide = stitch_islands(&mut s_wide, wide_zone, json!({"layer": front, "via_diameter_nm": 600_000, "via_drill_nm": 300_000})).unwrap();
    assert_eq!(res_wide["stitch_islands"]["placed"], 1, "offset site must repair while preserving tiny pad: {res_wide:#}");
    let placed_at: Point = serde_json::from_value(res_wide["stitch_islands"]["vias"][0]["at"].clone()).unwrap();
    let dx = placed_at.x_nm - tiny_pad.x_nm;
    let dy = placed_at.y_nm - tiny_pad.y_nm;
    assert!(dx * dx + dy * dy > 50_000_i64.pow(2), "a 150 µm radius drill must not enclose the 100 µm radius pad");
    assert_eq!(res_wide["stitch_islands"]["still_disconnected"].as_array().unwrap().len(), 0);
}

/// 13. F2 (concentric inner-layer keepout): With a 0.60 mm front source, an inner-layer pour
///     keepout leaving only a concentric 0.20 mm square of the same selected zone, and a solid
///     reference plane behind both, the sole 0.60/0.30 mm via drills away the entire inner patch
///     and must be rejected rather than crediting both patches. When the inner patch is large
///     enough (0.60 mm square) to survive the drill with annular contact, one via repairs both.
#[test]
fn f2_concentric_inner_patch_drilled_away_is_rejected_while_surviving_inner_patch_repairs() {
    use crate::board::zones::PourKeepout;

    let build = |inner_half_nm: i64| -> (Session, Uuid, Vec<Uuid>) {
        let (mut s, front, _, net_a, _) = board_with_layers(4);
        let copper = track::copper_stack(s.project().unwrap());
        let (inner1, back) = (copper[1], copper[3]);
        let board = view(&s).target.board;
        let pad = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
        route_pad_via(&mut s, board, front, pad, 6);

        let opts = Options { min_island_area_nm2: 0, ..Options::default() };
        let cx = 14_000_000i64;
        let cy = 8_000_000i64;
        let square = |half: i64| {
            vec![
                Point { x_nm: cx - half, y_nm: cy - half },
                Point { x_nm: cx + half, y_nm: cy - half },
                Point { x_nm: cx + half, y_nm: cy + half },
                Point { x_nm: cx - half, y_nm: cy + half },
            ]
        };
        // Selected multi-layer zone on front and inner1: 0.60 mm square.
        s.apply(
            ADD_ZONE,
            &json!({"board": board, "layers": [front, inner1], "target": net_a, "points": square(300_000), "options": opts, "expected_revision": s.revision()}),
        )
        .unwrap();
        let multi_zone = view(&s).zones()[0].id;
        let net = view(&s).zones()[0].net;

        // Solid reference plane on back covering both R1:1's via and (14, 8).
        s.apply(
            ADD_ZONE,
            &json!({"board": board, "layer": back, "net": net, "points": rect(1, 2, 18, 14), "options": opts, "expected_revision": s.revision()}),
        )
        .unwrap();

        // If inner_half_nm < 300_000, add a pour keepout ring on inner1 leaving only a concentric
        // 2*inner_half_nm square of retained copper on inner1.
        if inner_half_nm < 300_000 {
            let keepout = PourKeepout {
                name: "Inner ring keepout".into(),
                layers: vec![inner1],
                points: square(1_000_000),
                holes: vec![square(inner_half_nm)],
            };
            let mut project = s.snapshot().unwrap().as_ref().clone();
            Arc::make_mut(&mut project.board).pour_keepouts.push(keepout);
            s.open_snapshot(Arc::new(project));
        }

        s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();
        (s, multi_zone, copper)
    };

    // Case A: inner patch is 0.20 mm square (half = 100_000 nm) -> wholly inside 0.30 mm drill.
    let (mut s_destroy, zone_destroy, layers) = build(100_000);
    let fill = compute(view(&s_destroy)).unwrap();
    let inner = fill.zones.iter().find(|z| z.id == zone_destroy && z.layer == layers[1]).unwrap();
    assert_eq!(inner.islands.len(), 1);
    assert_eq!(inner.islands[0].region.bounds_nm().unwrap(), [13_900_000.0, 7_900_000.0, 14_100_000.0, 8_100_000.0]);
    let rev = s_destroy.revision();
    let res = stitch_islands(&mut s_destroy, zone_destroy, json!({"via_diameter_nm": 600_000, "via_drill_nm": 300_000})).unwrap();
    assert_eq!(res["stitch_islands"]["placed"], 0, "destructive drill over inner 0.20 mm patch must be rejected: {res:#}");
    assert_eq!(s_destroy.revision(), rev);
    assert_eq!(res["stitch_islands"]["still_disconnected"].as_array().unwrap().len(), 2);
    assert!(res["stitch_islands"]["skipped"].as_array().unwrap().iter().any(|row| row["reason"] == "destructive_drill"), "{res:#}");

    // Case B: inner patch is full 0.60 mm square (half = 300_000 nm) -> survives 0.30 mm drill
    // with full annular contact; one via repairs both front and inner1 patches.
    let (mut s_ok, zone_ok, _) = build(300_000);
    let res_ok = stitch_islands(&mut s_ok, zone_ok, json!({"via_diameter_nm": 600_000, "via_drill_nm": 300_000})).unwrap();
    assert_eq!(res_ok["stitch_islands"]["placed"], 1, "surviving concentric patches should share one via: {res_ok:#}");
    assert_eq!(res_ok["stitch_islands"]["repaired"].as_array().unwrap().len(), 2);
    assert_eq!(res_ok["stitch_islands"]["still_disconnected"].as_array().unwrap().len(), 0);
}

thread_local! {
    // Count only bounds supplied to the planner's destination index, not query-time lookups.
    pub(super) static INDEXED_SPANNING: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static INDEXED_OBSTACLES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A long, single-layer route and a reachable overlap exercise both contact builds
/// (baseline DRC and planning) and the lazy obstacle build on the first legal site.
#[test]
fn reachable_large_route_yields_during_contact_and_first_obstacle_builds() {
    let (mut s, front, back, net_a, _) = two_layer_board();
    let board = view(&s).target.board;
    let pad = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    let via = route_pad_via(&mut s, board, front, pad, 4);
    let path: Vec<_> = (0..=256).map(|i| Point { x_nm: via.x_nm + i * 80_000, y_nm: via.y_nm + (i % 2) * 100_000 }).collect();
    for segment in [&path[..=128], &path[128..]] {
        s.apply(ADD_TRACKS, &json!({"board":board,"layer":back,"width_nm":200_000,"points":segment,"expected_revision":s.revision()})).unwrap();
    }
    assert!(view(&s).tracks().iter().filter(|t| t.layer == back).count() >= 256);
    let opts = Options { min_island_area_nm2: 0, ..Options::default() };
    s.apply(ADD_ZONE, &json!({"board":board,"layer":front,"target":net_a,"points":rect(12,6,16,10),"options":opts,"expected_revision":s.revision()}))
        .unwrap();
    let zone = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;
    s.apply(ADD_ZONE, &json!({"board":board,"layer":back,"net":net,"points":rect(1,2,25,14),"options":opts,"expected_revision":s.revision()}))
        .unwrap();

    for mixed in [false, true] {
        if mixed {
            let start = path[256];
            let center = Point { x_nm: start.x_nm, y_nm: start.y_nm + 1_000_000 };
            let end = Point { x_nm: center.x_nm + 1_000_000, y_nm: center.y_nm };
            let arc =
                json!({"id":Uuid::from_u128(0xabc),"layer":back,"width_nm":200_000,"center":center,"start":start,"end":end,"direction":"clockwise"});
            s.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":s.revision()})).unwrap();
        }
        s.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
        let bv = view(&s);
        let (expected, copper, routed) = BoardGeometry::try_with_physical_islands(bv).unwrap();
        let count = expected.items.len();
        let canceled = AtomicBool::new(false);
        track::INDEXED_CONTACTS.set(0);
        let (actual, map, members) = finish(BoardGeometry::try_with_physical_islands_incremental(bv, &canceled)).unwrap();
        assert_eq!(track::INDEXED_CONTACTS.get(), count, "pad joins must reuse the routed index");
        assert_eq!(map, copper);
        assert_eq!(members, routed);
        assert_eq!(actual.members, expected.members);
        // Compare source order, layer filtering and spanning hits with the ordinary query.
        let tree = finish(BlockedTree::build_incremental(&actual.items, |item| item.contour.bounds(), &canceled)).unwrap();
        let bounds = [0., 0., 30_000_000., 20_000_000.];
        for layers in [vec![front], vec![back], vec![front, back]] {
            let intersects = |idx: &usize| actual.items[*idx].layers.iter().any(|l| layers.contains(l));
            let hits = finish(tree.candidates_incremental(bounds, 0., &mut RouteBatch::default()));
            assert_eq!(
                hits.into_iter().filter(intersects).collect::<Vec<_>>(),
                expected.candidates_near(bounds, 0., &layers).into_iter().filter(intersects).collect::<Vec<_>>()
            );
        }

        let source = s.snapshot().unwrap();
        let rev = s.revision();
        let params = json!({"board":board,"zone":zone,"layer":front,"expected_revision":rev});
        let _guard = crate::board::clearance::forbid_synchronous_geometry_for_tests();
        for stage in 0..3 {
            let mut job = s.prepare_copper_edit(STITCH_POUR_ISLANDS, &params).unwrap();
            track::INDEXED_CONTACTS.set(0);
            INDEXED_OBSTACLES.set(0);
            let progress = || (track::INDEXED_CONTACTS.get(), INDEXED_OBSTACLES.get());
            loop {
                assert!(!job.step(1), "did not suspend during build {stage}");
                let (contacts, obstacles) = progress();
                if stage < 2 && contacts > stage * count {
                    assert!(contacts - stage * count <= 64);
                    assert_eq!(obstacles, 0);
                    break;
                }
                if stage == 2 && obstacles > 0 {
                    assert_eq!(contacts, 2 * count);
                    assert_eq!(obstacles, 128);
                    break;
                }
            }
            let before = progress();
            job.cancellation().store(true, std::sync::atomic::Ordering::Release);
            assert!(job.step(1));
            assert_eq!(progress(), before);
            assert!(job.take_result().unwrap().is_none());
            assert_eq!(s.revision(), rev);
            assert!(Arc::ptr_eq(&source, &s.snapshot().unwrap()));
        }
        INDEXED_OBSTACLES.set(0);
        let preview = stitch_islands(&mut s, zone, json!({"layer":front,"dry_run":true})).unwrap();
        assert_eq!(INDEXED_OBSTACLES.get(), count, "reuse the first obstacle index across sites");
        assert_eq!(preview["stitch_islands"]["placed"], 1, "{preview:#}");
        assert_eq!(preview["stitch_islands"]["vias"][0]["at"], json!(mm(14, 8)));
        assert_eq!(s.revision(), rev);
    }
}

/// 14. F3 (cooperative index build on large spanning reference): BlockedTree builds in bounded
///     chunks and observes cancellation immediately on a tiny step(1) budget, and spanning vias
///     are stored once rather than duplicated per layer.
#[test]
fn f3_large_spanning_reference_cancels_during_incremental_index_build() {
    let canceled = AtomicBool::new(false);
    let items: Vec<[f64; 4]> = (0..1024).map(|i| [i as f64 * 100.0, 0.0, i as f64 * 100.0 + 10.0, 10.0]).collect();
    let mut build = std::pin::pin!(BlockedTree::build_incremental(&items, |&b| b, &canceled));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    // First poll builds only one 128-item block and yields.
    assert!(build.as_mut().poll(&mut cx).is_pending(), "index build must yield after one bounded block");
    // Canceling now aborts on the very next poll without building the remaining blocks.
    canceled.store(true, std::sync::atomic::Ordering::Release);
    match build.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(Err(msg)) => assert!(msg.contains("canceled"), "unexpected error: {msg}"),
        std::task::Poll::Ready(Ok(_)) => panic!("expected immediate cancellation error during index build, got Ok"),
        std::task::Poll::Pending => panic!("expected immediate cancellation error during index build, got Pending"),
    }

    // End-to-end 16-layer spanning reference with 260 through-vias: tiny step(1) budget yields
    // cooperatively and cancels promptly without duplicating spanning vias across all 16 layers.
    let (mut s, front, back, net_a, _) = board_with_layers(16);
    let board = view(&s).target.board;
    let pad = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number.as_str() == "1").unwrap().center;
    route_pad_via(&mut s, board, front, pad, 6);
    let opts = Options { min_island_area_nm2: 0, ..Options::default() };
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": back, "target": net_a, "points": rect(1, 2, 26, 18), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    let net = view(&s).zones()[0].net;
    let mut project = s.snapshot().unwrap().as_ref().clone();
    let address = NetAddress { project: project.id, scope: project.net_scope(), net };
    let vias = &mut Arc::make_mut(&mut project.board).vias;
    for i in 0..260_i64 {
        vias.push(Via {
            id: Uuid::from_u128(0xF300_0000 + i as u128),
            net_assignment: Some(address),
            locked: false,
            stitch_group: None,
            protection: None,
            at: mm(5 + i % 20, 3 + i / 20),
            diameter_nm: 600_000,
            drill_nm: 300_000,
            span: None,
            test_points: Default::default(),
        });
    }
    vias.sort_by_key(|v| v.id);
    s.open_snapshot(Arc::new(project));
    s.apply(
        ADD_ZONE,
        &json!({"board": board, "layer": front, "net": net, "points": rect(27, 2, 29, 6), "options": opts, "expected_revision": s.revision()}),
    )
    .unwrap();
    let target_zone = view(&s).zones().iter().find(|z| z.layers.contains(&front)).unwrap().id;
    s.execute(REFILL_ZONES, &json!({"board": board})).unwrap();

    let source = s.snapshot().unwrap();
    let params = json!({"board": board, "zone": target_zone, "layer": front, "expected_revision": s.revision()});
    let _guard = crate::board::clearance::forbid_synchronous_geometry_for_tests();
    let mut job = s.prepare_copper_edit(STITCH_POUR_ISLANDS, &params).unwrap();
    INDEXED_SPANNING.set(0);
    while INDEXED_SPANNING.get() == 0 {
        assert!(!job.step(1), "planner finished without indexing the spanning reference");
    }
    let first_block = INDEXED_SPANNING.get();
    assert!((1..=128).contains(&first_block), "one poll indexed {first_block} spanning items");
    job.cancellation().store(true, std::sync::atomic::Ordering::Release);
    assert!(job.step(1), "canceled job must retire on the next step(1)");
    assert_eq!(INDEXED_SPANNING.get(), first_block);
    assert!(job.take_result().unwrap().is_none());
    assert!(Arc::ptr_eq(&source, &s.snapshot().unwrap()));
}
