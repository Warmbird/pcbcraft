//! Dynamic per-inner-layer land resolution for unconnected inner layers on vias and through-hole
//! pads: Done test, custom shapes, opposite-net clearance/DRC, arcs, filled zones, storage format
//! gating (board/96, clipboard/17, footprint/26), and command/validation boundaries.

use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, REFILL_ZONES, SET_VIA_PAD_STACK, SET_VIA_SIZE, Session,
    board::{
        arc::{ArcTrack, Direction, SET_ARCS},
        clipboard::{COPY, PASTE},
        definition::{
            CURRENT_FORMAT as CURRENT_FOOTPRINT_FORMAT, CopperBinding, FootprintDefinition, PadShape, RectPad, Source,
            UNCONNECTED_INNER_FOOTPRINT_FORMAT,
        },
        drc::{Kind, Rules, tests::outline},
        fill::UNFILL_ZONES,
        track::{DELETE_TRACKS, tests::view},
        zones::{ADD_ZONE, Options as ZoneOptions},
    },
    persistence::{CURRENT_BOARD_FORMAT, Documents, decode_documents, encode_documents, test_board_path},
    schematic::Point,
};
use serde_json::{Value, json};
use uuid::Uuid;

const UNCONNECTED_INNER_BOARD_FORMAT: &str = "pcbcraft-board/97";
const VIA_PADSTACK_BOARD_FORMAT: &str = "pcbcraft-board/96";
const VIA_PROTECTION_BOARD_FORMAT: &str = "pcbcraft-board/68";

fn pt(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn four_layer_fixture() -> Session {
    let mut session = crate::board::ratsnest::tests::fixture();
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    session
        .apply(
            crate::CONNECT_PINS,
            &json!({
                "from": {"symbol": symbols[1], "terminal": "2"},
                "to": {"symbol": symbols[2], "terminal": "2"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "resolve_existing_footprints": true, "expected_revision": session.revision()}))
        .unwrap();
    session.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision": session.revision()})).unwrap();
    outline(&mut session);
    session
}

fn save_board(session: &Session) -> (Documents, String, Value) {
    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    let path = test_board_path(&documents);
    let board = serde_json::from_slice(&documents[&path]).unwrap();
    (documents, path, board)
}

fn four_copper(session: &Session) -> [Uuid; 4] {
    let order = view(session).copper_order();
    assert_eq!(order.len(), 4, "expected 4 copper layers");
    [order[0], order[1], order[2], order[3]]
}

fn layer_entry(inspected: &Value, layer: Uuid) -> &Value {
    inspected["resolved_lands"]
        .as_array()
        .expect("resolved_lands array")
        .iter()
        .find(|entry| entry["layer"] == json!(layer))
        .expect("layer entry present")
}

/// Done test: 4-layer board with a via whose `unconnected_inner` is `none`.
/// Same-net track on In1 -> full land in inspection, Gerber, 2D display and 3D copper groups.
/// Nothing on In2 -> no land on In2 (barrel only in 2D display, omitted in Gerber and 3D groups).
/// Outer layers (Front and Back) keep their full land regardless of connection.
/// Delete In1 track -> In1 immediately becomes unconnected with no land; undo -> In1 land restored;
/// redo -> In1 loses land again (no stale caches anywhere).
#[test]
fn done_test_four_layer_via_unconnected_inner_none_track_delete_and_undo() {
    let mut session = four_layer_fixture();
    let [front, inner1, inner2, back] = four_copper(&session);
    let via_at = pt(20_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_id = view(&session).vias()[0].id;

    // Route a same-net track on In1 into the via; leave In2 empty.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": inner1,
                "width_nm": 200_000,
                "points": [pt(16_000_000, 20_000_000), via_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let in1_track = view(&session).tracks()[0].id;

    let assert_in1_connected = |s: &Session| {
        let board = view(s);
        let vias = board.inspect_vias();
        assert_eq!(vias.len(), 1);
        let front_e = layer_entry(&vias[0], front);
        let in1_e = layer_entry(&vias[0], inner1);
        let in2_e = layer_entry(&vias[0], inner2);
        let back_e = layer_entry(&vias[0], back);
        assert_eq!(front_e["land"], json!({"shape": "circle", "diameter_nm": 600_000}));
        assert_eq!(in1_e["connected"], json!(true));
        assert_eq!(in1_e["land"], json!({"shape": "circle", "diameter_nm": 600_000}));
        assert_eq!(in2_e["connected"], json!(false));
        assert_eq!(in2_e["land"], json!("none"));
        assert_eq!(in2_e["reason"], "unconnected");
        assert_eq!(back_e["land"], json!({"shape": "circle", "diameter_nm": 600_000}));

        // 2D display diameters: In1 = full land, In2 = drill barrel, Front/Back = full land.
        assert_eq!(board.resolve_all_via_display_diameters(Some(inner1))[&via_id], 600_000);
        assert_eq!(board.resolve_all_via_display_diameters(Some(inner2))[&via_id], 300_000);
        assert_eq!(board.resolve_all_via_display_diameters(Some(front))[&via_id], 600_000);
        assert_eq!(board.resolve_all_via_display_diameters(Some(back))[&via_id], 600_000);

        // 3D copper groups: Front, In1, Back carry 600_000 nm land; In2 is absent.
        let groups = board.resolve_all_via_copper_groups();
        let layers_with_land: Vec<Uuid> = groups[&via_id].iter().flat_map(|(_, ls)| ls.iter().copied()).collect();
        assert!(layers_with_land.contains(&front));
        assert!(layers_with_land.contains(&inner1));
        assert!(!layers_with_land.contains(&inner2));
        assert!(layers_with_land.contains(&back));

        // Gerber fabrication output: In1 has ViaPad flash, In2 does NOT, Front and Back do.
        let files = board.fabrication_outputs().unwrap();
        let in1_gbr = files.iter().find(|f| f.contents.contains("Copper,L2,Inr")).unwrap();
        let in2_gbr = files.iter().find(|f| f.contents.contains("Copper,L3,Inr")).unwrap();
        let top_gbr = files.iter().find(|f| f.contents.contains("Copper,L1,Top")).unwrap();
        let bot_gbr = files.iter().find(|f| f.contents.contains("Copper,L4,Bot")).unwrap();
        assert!(top_gbr.contents.contains("ViaPad"), "Top Gerber must keep via pad");
        assert!(in1_gbr.contents.contains("ViaPad"), "Connected In1 Gerber must emit via pad");
        assert!(!in2_gbr.contents.contains("ViaPad"), "Unconnected In2 Gerber must omit via pad");
        assert!(bot_gbr.contents.contains("ViaPad"), "Bottom Gerber must keep via pad");
    };

    let assert_in1_unconnected = |s: &Session| {
        let board = view(s);
        let vias = board.inspect_vias();
        let in1_e = layer_entry(&vias[0], inner1);
        let in2_e = layer_entry(&vias[0], inner2);
        assert_eq!(in1_e["connected"], json!(false));
        assert_eq!(in1_e["land"], json!("none"));
        assert_eq!(in2_e["connected"], json!(false));
        assert_eq!(in2_e["land"], json!("none"));
        assert_eq!(in2_e["reason"], "unconnected");
        assert_eq!(layer_entry(&vias[0], front)["land"], json!({"shape": "circle", "diameter_nm": 600_000}));
        assert_eq!(layer_entry(&vias[0], back)["land"], json!({"shape": "circle", "diameter_nm": 600_000}));

        assert_eq!(board.resolve_all_via_display_diameters(Some(inner1))[&via_id], 300_000);
        let groups = board.resolve_all_via_copper_groups();
        let layers_with_land: Vec<Uuid> = groups[&via_id].iter().flat_map(|(_, ls)| ls.iter().copied()).collect();
        assert!(!layers_with_land.contains(&inner1));
        assert!(!layers_with_land.contains(&inner2));
        assert!(layers_with_land.contains(&front));
        assert!(layers_with_land.contains(&back));

        let files = board.fabrication_outputs().unwrap();
        let in1_gbr = files.iter().find(|f| f.contents.contains("Copper,L2,Inr")).unwrap();
        assert!(!in1_gbr.contents.contains("ViaPad"), "Unconnected In1 Gerber must omit via pad after track delete");
    };

    assert_in1_connected(&session);

    // Delete In1 track -> In1 loses its land immediately.
    session.apply(DELETE_TRACKS, &json!({"tracks": [in1_track], "expected_revision": session.revision()})).unwrap();
    assert_in1_unconnected(&session);

    // Undo -> In1 track and land are restored immediately.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_in1_connected(&session);

    // Redo -> In1 loses its land again.
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_in1_unconnected(&session);

    // A foreign pour must clear the drill barrel, not the missing annulus. At a
    // 0.20 mm clearance its edge is just outside 0.35 mm, not 0.50 mm.
    session.apply("edit.undo", &Value::Null).unwrap();
    let fp = view(&session).footprints().next().unwrap();
    let pad = fp.pads.iter().find(|pad| pad.net.is_some()).unwrap();
    let address = format!("{}:{}", fp.id, pad.number);
    let target = view(&session).net_class_target_for_copper(&address).unwrap().unwrap();
    session
        .apply(
            ADD_ZONE,
            &json!({
                "layer": inner2, "target": target, "options": ZoneOptions::default(),
                "points": [pt(17_000_000, 17_000_000), pt(23_000_000, 17_000_000), pt(23_000_000, 23_000_000), pt(17_000_000, 23_000_000)],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session.execute(REFILL_ZONES, &json!({})).unwrap();
    let fill = view(&session).filled_zones().unwrap().unwrap();
    let covered =
        |offset| fill.zones[0].islands.iter().any(|island| island.region.contains([via_at.x_nm + offset, via_at.y_nm]).unwrap() == Some(true));
    assert!(!covered(340_000));
    assert!(covered(400_000));
    assert_in1_connected(&session);
}

fn inner_zone(session: &mut Session, target: Value, left: i64, right: i64) {
    let layer = four_copper(session)[2];
    session
        .apply(
            ADD_ZONE,
            &json!({
                "layer": layer, "target": target, "options": ZoneOptions::default(),
                "points": [pt(left, 17_000_000), pt(right, 17_000_000), pt(right, 23_000_000), pt(left, 23_000_000)],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
}

#[test]
fn restored_land_recuts_the_adjacent_foreign_pour_before_export() {
    let mut session = four_layer_fixture();
    let nets = session.project().unwrap().inspect_net_registry().unwrap();
    let target = |i: usize| json!({"kind": "derived", "anchor": nets["nets"][i]["anchor"]});
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": pt(20_000_000, 20_000_000), "target": target(0),
                "via_diameter_nm": 1_000_000, "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"}, "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    inner_zone(&mut session, target(0), 17_000_000, 20_050_000);
    inner_zone(&mut session, target(1), 20_400_000, 23_000_000);
    let board = view(&session);
    let report = board.check_design(Rules::default());
    assert!(!report.violations.iter().any(|v| v.kind == Kind::Clearance), "{report:?}");
    let fill = board.filled_zones().unwrap().unwrap();
    let covered = |x| fill.zones.iter().flat_map(|z| &z.islands).any(|island| island.region.contains([x, 20_000_000]).unwrap() == Some(true));
    assert!(!covered(20_690_000));
    assert!(covered(20_710_000));
    let files = board.fabrication_outputs().unwrap();
    let inner = &files.iter().find(|f| f.contents.contains("Copper,L3,Inr")).unwrap().contents;
    assert!(inner.contains("ViaPad"));
    // The clearance arc's rightmost vertex includes the two-nanometre fill reserve.
    assert!(inner.contains("X20700002Y-20000000"), "{inner}");
}

#[test]
fn annulus_only_zone_contact_joins_pad_islands_and_removes_an_airwire() {
    let mut session = four_layer_fixture();
    let front = four_copper(&session)[0];
    let mut pads: Vec<_> = view(&session)
        .footprints()
        .map(|fp| {
            let pad = fp.pads.into_iter().find(|p| p.number == "2").unwrap();
            (pad.center, (fp.id, pad.number))
        })
        .collect();
    pads.sort_by_key(|p| p.0.x_nm);
    for (center, _) in &pads[..2] {
        let at = pt(center.x_nm, 20_000_000);
        add_via(&mut session, at, Some(json!({"unconnected_lands": "remove"})));
        session
            .apply(ADD_TRACKS, &json!({"layer": front, "width_nm": 200_000, "points": [center, at], "expected_revision": session.revision()}))
            .unwrap();
    }
    let board = view(&session);
    let target = board.net_class_target_for_copper(&board.vias()[0].id.to_string()).unwrap().unwrap();
    let before = board.ratsnest_with_copper(&board.copper().unwrap()).unwrap().lines.len();
    // The right via anchors the island; only a restored annulus reaches it on the left.
    inner_zone(&mut session, json!(target), pads[0].0.x_nm + 220_000, pads[1].0.x_nm + 1_000_000);
    session.execute(REFILL_ZONES, &json!({})).unwrap();
    let board = view(&session);
    let fill = board.filled_zones().unwrap().unwrap();
    let root = fill.copper.pads[&pads[0].1];
    assert_eq!(root, fill.copper.pads[&pads[1].1]);
    assert!(board.vias().iter().all(|via| fill.copper.vias[&via.id] == root));
    assert_eq!(board.ratsnest_with_copper(&fill.copper).unwrap().lines.len() + 1, before);
}

#[test]
fn neighboring_via_restores_only_the_layer_where_its_copper_reaches_the_barrel() {
    let mut session = four_layer_fixture();
    let [_, in1, in2, _] = four_copper(&session);
    add_via(&mut session, pt(20_000_000, 20_000_000), Some(json!({"unconnected_lands": "remove"})));
    let id = view(&session).vias()[0].id;
    add_via(
        &mut session,
        pt(20_700_000, 20_000_000),
        Some(json!({"copper": [
            {"layer": {"side": "inner", "index": 1}, "feature": {"kind": "circle", "diameter_nm": 1_200_000}},
            {"layer": {"side": "inner", "index": 2}, "feature": {"kind": "omitted"}}
        ]})),
    );
    let board = view(&session);
    let via = board.vias().iter().find(|v| v.id == id).unwrap();
    assert_eq!(board.via_copper_diameter_on(via, in1), Some(600_000));
    assert_eq!(board.via_copper_diameter_on(via, in2), None);
    let files = board.fabrication_outputs().unwrap();
    let flashes = |layer: &str| files.iter().find(|f| f.contents.contains(layer)).unwrap().contents.matches("D03*").count();
    assert_eq!(flashes("Copper,L2,Inr"), 2);
    assert_eq!(flashes("Copper,L3,Inr"), 0);
}

/// Opposite-net track near an unconnected inner layer neither falsely connects nor triggers
/// clearance against the suppressed land; the same geometry on a connected inner layer violates
/// clearance. Also checks custom `unconnected_inner: circle` diameter and DRC annular ring checks.
#[test]
fn opposite_net_clearance_and_custom_unconnected_circle_drc() {
    let mut session = four_layer_fixture();
    let [front, inner1, inner2, _back] = four_copper(&session);

    // Locate two pads on distinct nets from the fixture.
    let footprints: Vec<_> = view(&session).footprints().collect();
    let pad_a = footprints[0].pads.iter().find(|p| p.net.is_some()).unwrap();
    let net_a = pad_a.net.clone().unwrap();
    let pad_a_center = pad_a.center;
    let pad_b = footprints.iter().flat_map(|fp| &fp.pads).find(|p| p.net.as_ref().is_some_and(|n| n != &net_a)).unwrap();
    let pad_b_center = pad_b.center;

    let via_at = pt(20_000_000, 20_000_000);
    // Via: 800_000 nm diameter (r=400_000), 300_000 nm drill (r=150_000), unconnected_inner=none.
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_at,
                "via_diameter_nm": 800_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // Connect via to Net A on Front so the via belongs to Net A.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_a_center, pt(pad_a_center.x_nm, via_at.y_nm), via_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // Connect Net A on In1 as well so In1 has the full 800_000 nm land.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": inner1,
                "width_nm": 200_000,
                "points": [pt(18_000_000, 20_000_000), via_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Route an opposite-net (Net B) track on In2 at dy = 420_000 nm from via center (width 100_000 -> half 50_000).
    // Gap to 300_000 nm barrel = 420_000 - 150_000 - 50_000 = 220_000 nm >= 200_000 nm (clean!).
    // Gap to an 800_000 nm land would be 420_000 - 400_000 - 50_000 = -30_000 nm (short!).
    let y_pass = via_at.y_nm + 420_000;
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": inner2,
                "width_nm": 100_000,
                "points": [pad_b_center, pt(pad_b_center.x_nm, y_pass), pt(via_at.x_nm + 2_000_000, y_pass)],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    let vias = view(&session).inspect_vias();
    assert_eq!(layer_entry(&vias[0], inner2)["connected"], json!(false), "opposite-net track must not connect on In2");
    assert_eq!(layer_entry(&vias[0], inner2)["land"], json!("none"));

    let rules = Rules { clearance_nm: 200_000, min_via_diameter_nm: 500_000, min_annular_ring_nm: 100_000, ..Rules::default() };
    let report = view(&session).check_design(rules);
    assert!(
        !report.violations.iter().any(|v| matches!(v.kind, Kind::Clearance | Kind::Short)),
        "In2 opposite-net track should clear the bare barrel cleanly: {:?}",
        report.violations
    );

    // Now switch unconnected_inner to a custom circle of 440_000 nm (r=220_000):
    // 1. In2 gap becomes 420_000 - 220_000 - 50_000 = 150_000 nm < 200_000 nm -> Clearance violation!
    // 2. Annular ring on In2 becomes (440_000 - 300_000)/2 = 70_000 nm < 100_000 nm -> AnnularRing violation!
    // 3. In1 (connected) stays at 800_000 nm.
    let via_id = view(&session).vias()[0].id;
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_id],
                "pad_stack": {"unconnected_lands": {"kind": "circle", "diameter_nm": 440_000}},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let vias = view(&session).inspect_vias();
    assert_eq!(layer_entry(&vias[0], inner1)["land"], json!({"shape": "circle", "diameter_nm": 800_000}));
    assert_eq!(layer_entry(&vias[0], inner2)["land"], json!({"shape": "circle", "diameter_nm": 440_000}));
    let report = view(&session).check_design(rules);
    assert!(report.violations.iter().any(|v| v.kind == Kind::Clearance), "custom 0.44 mm unconnected land should violate 0.20 mm clearance");
    assert!(report.violations.iter().any(|v| v.kind == Kind::AnnularRing), "custom 0.44 mm unconnected land should report annular ring violation");
}

/// Circular arcs and filled copper zones on inner layers dynamically connect and disconnect
/// `unconnected_inner: none` lands with zero stale state.
#[test]
fn inner_layer_arc_track_and_filled_zone_connect_dynamically() {
    let mut session = four_layer_fixture();
    let [front, inner1, inner2, _back] = four_copper(&session);

    // Give the via an active net by connecting it on Front to a pad.
    let pad = view(&session).footprints().next().unwrap().pads.into_iter().find(|p| p.net.is_some()).unwrap();
    let via_at = pt(20_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_id = view(&session).vias()[0].id;
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad.center, pt(pad.center.x_nm, via_at.y_nm), via_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Add a circular arc on In1 ending at `via_at`.
    let board_id = view(&session).target.board;
    let arc = ArcTrack {
        id: Uuid::from_u128(0x4444_0001),
        layer: inner1,
        center: pt(20_000_000, 18_000_000),
        start: pt(18_000_000, 18_000_000),
        end: via_at,
        direction: Direction::Counterclockwise,
        width_nm: 200_000,
    };
    session.apply(SET_ARCS, &json!({"board": board_id, "arcs": [arc], "expected_revision": session.revision()})).unwrap();
    let vias = view(&session).inspect_vias();
    assert_eq!(layer_entry(&vias[0], inner1)["connected"], json!(true), "arc on In1 should connect via");
    assert_eq!(layer_entry(&vias[0], inner1)["land"], json!({"shape": "circle", "diameter_nm": 600_000}));
    assert_eq!(layer_entry(&vias[0], inner2)["connected"], json!(false));
    assert_eq!(layer_entry(&vias[0], inner2)["land"], json!("none"));

    // Clear the arc -> In1 immediately becomes unconnected with no land, and the board is free
    // of arcs so zone authoring commands can run.
    session.apply(SET_ARCS, &json!({"board": board_id, "arcs": [], "expected_revision": session.revision()})).unwrap();
    let vias = view(&session).inspect_vias();
    assert_eq!(layer_entry(&vias[0], inner1)["connected"], json!(false), "removing arc must disconnect In1");
    assert_eq!(layer_entry(&vias[0], inner1)["land"], json!("none"));

    // The unassigned track clears the 0.15 mm barrel by 0.29 mm, but the full
    // 0.30 mm land by only 0.14 mm. Only a pour connection restores that land.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": inner2, "width_nm": 100_000,
                "points": [pt(18_000_000, 20_490_000), pt(22_000_000, 20_490_000)],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let neighbor = view(&session).tracks().iter().find(|track| track.layer == inner2).unwrap().id;

    // Add a same-net zone on In2 covering `via_at`: before fill, In2 stays unconnected;
    // after REFILL_ZONES, In2 becomes connected with full land; after UNFILL_ZONES, reverts to none!
    let target = view(&session).net_class_target_for_copper(&via_id.to_string()).unwrap().unwrap();
    session
        .apply(
            ADD_ZONE,
            &json!({
                "layer": inner2,
                "target": target,
                "options": ZoneOptions::default(),
                "points": [pt(17_000_000, 17_000_000), pt(23_000_000, 17_000_000), pt(23_000_000, 23_000_000), pt(17_000_000, 23_000_000)],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    assert_eq!(layer_entry(&view(&session).inspect_vias()[0], inner2)["land"], json!("none"), "unfilled zone must not connect");

    // Start both paths cold, with independent fill slots. A second, warm check
    // must not discover a clearance violation missing from the first pass.
    let reopened = decode_documents(&save_board(&session).0).unwrap();
    let cold = reopened.board_view(view(&session).target).unwrap();
    let params = json!({"board": board_id});
    let mut job = session.design_check_job(&params).unwrap();
    while !job.step(1) {}
    let report = job.take_report().unwrap();
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.kind == Kind::Clearance && v.items.contains(&via_id.to_string()) && v.items.contains(&neighbor.to_string())),
        "{report:?}"
    );
    assert_eq!(report, cold.check_design(cold.effective_rules().values));
    assert_eq!(json!(report), session.check_design(&params).unwrap());
    let files = view(&session).fabrication_outputs().unwrap();
    assert!(files.iter().any(|file| file.contents.contains("Copper,L3,Inr") && file.contents.contains("ViaPad")));
    assert_eq!(layer_entry(&view(&session).inspect_vias()[0], inner2)["state"], "land");

    session.execute(REFILL_ZONES, &json!({})).unwrap();
    let vias = view(&session).inspect_vias();
    assert_eq!(layer_entry(&vias[0], inner2)["connected"], json!(true), "filled same-net zone on In2 should connect");
    assert_eq!(layer_entry(&vias[0], inner2)["land"], json!({"shape": "circle", "diameter_nm": 600_000}));

    session.execute(UNFILL_ZONES, &json!({})).unwrap();
    let vias = view(&session).inspect_vias();
    assert_eq!(layer_entry(&vias[0], inner2)["connected"], json!(false), "unfilled zone must disconnect immediately");
    assert_eq!(layer_entry(&vias[0], inner2)["land"], json!("none"));
}

/// Through-hole pad `unconnected_inner` (`none` and custom `shape`) via `pcb.set_pad_properties`,
/// plus footprint format 26 round-trip and strict gating.
#[test]
fn through_hole_pad_unconnected_inner_and_footprint_format_26() {
    let mut session = super::tests::route_edit_fixture();
    let [front, inner1, inner2, back] = four_copper(&session);

    // Find the placed through-hole footprint and pad 1, preserving its pinned center/copper.
    let fp_id = view(&session).footprints().next().unwrap().id;
    let pad_center = view(&session).footprints().next().unwrap().pads.iter().find(|p| p.number == "1").unwrap().center;
    let mut th_pad = view(&session).pad_properties(&fp_id, "1").unwrap().effective.clone();
    th_pad.opposite_copper = None;
    th_pad.process = None;
    th_pad.rotation = 0;
    th_pad.width_nm = 1_600_000;
    th_pad.height_nm = 1_600_000;
    th_pad.shape = PadShape::Circle;
    th_pad.corner_radius_nm = 0;
    th_pad.drill_nm = Some(800_000);
    th_pad.pad_stack = Some(Box::new(PadStack { unconnected_inner: Some(UnconnectedInner::None), ..PadStack::default() }));
    session
        .apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": "1", "properties": th_pad, "expected_revision": session.revision()}))
        .unwrap();

    // Route a same-net track on In1 to pad 1; leave In2 empty.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": inner1,
                "width_nm": 250_000,
                "points": [pad_center, pt(pad_center.x_nm + 2_000_000, pad_center.y_nm)],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let in1_track = view(&session).tracks()[0].id;

    // PadView::copper_land_on dynamically omits In2 while keeping Front, In1, Back.
    let pad_view = |s: &Session| view(s).footprints().find(|f| f.id == fp_id).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap();
    assert!(pad_view(&session).copper_land_on(front).is_some());
    assert!(pad_view(&session).copper_land_on(inner1).is_some(), "connected In1 pad must retain land");
    assert!(pad_view(&session).copper_land_on(inner2).is_none(), "unconnected In2 pad must omit land");
    assert!(pad_view(&session).copper_land_on(back).is_some());

    // Board inspection reports `resolved_lands` on the pad pin entry.
    let inspected = session.inspect();
    let fp_json = inspected["project"]["board"]["footprints"].as_array().unwrap().iter().find(|f| f["id"] == fp_id).unwrap();
    let pin1 = fp_json["pins"].as_array().unwrap().iter().find(|p| p["pad"]["pad"] == "1").unwrap();
    assert_eq!(layer_entry(pin1, inner1)["connected"], json!(true));
    assert_ne!(layer_entry(pin1, inner1)["land"], json!("none"));
    assert_eq!(layer_entry(pin1, inner2)["connected"], json!(false));
    assert_eq!(layer_entry(pin1, inner2)["land"], json!("none"));

    // Delete In1 track -> In1 pad land vanishes; undo -> restored!
    session.apply(DELETE_TRACKS, &json!({"tracks": [in1_track], "expected_revision": session.revision()})).unwrap();
    assert!(pad_view(&session).copper_land_on(inner1).is_none());
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(pad_view(&session).copper_land_on(inner1).is_some());

    // Custom shape on unconnected inner layer: 1.1 mm circle on In2, 1.6 mm on In1.
    let custom_pad = RectPad {
        pad_stack: Some(Box::new(PadStack {
            unconnected_inner: Some(UnconnectedInner::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 1_100_000, height_nm: 1_100_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                    offset: pt(0, 0),
                },
            }),
            ..PadStack::default()
        })),
        ..th_pad.clone()
    };
    session
        .apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": "1", "properties": custom_pad, "expected_revision": session.revision()}))
        .unwrap();
    assert_eq!(pad_view(&session).copper_land_on(inner1).unwrap().size_nm.0, 1_600_000);
    assert_eq!(pad_view(&session).copper_land_on(inner2).unwrap().size_nm.0, 1_100_000);

    // Footprint format 26 strict gating: format 26 accepts unconnected_inner, format 21 refuses it,
    // and format 26 without unconnected_inner is refused.
    let mut def = FootprintDefinition {
        courtyard_required: false,
        format: UNCONNECTED_INNER_FOOTPRINT_FORMAT.into(),
        library: "basic-components".into(),
        id: "th-unconn".into(),
        revision: 1,
        name: "TH Unconnected Test".into(),
        license: "MIT".into(),
        source: Source { kind: "datasheet".into(), reference: "test-ref".into(), locator: "test-loc".into() },
        pads: vec![th_pad],
        non_plated_holes: Vec::new(),
        graphics: Default::default(),
        artwork: Vec::new(),
        silkscreen: Vec::new(),
        reference: None,
        reference_offset: None,
        orientation: None,
        user_layers: Vec::new(),
        layer_artwork: Vec::new(),
        outline_cutouts: Vec::new(),
        outline_segments: Vec::new(),
        mechanical_slots: Vec::new(),
        fields: Vec::new(),
        process: None,
        assets: Vec::new(),
        imported_body_models: Vec::new(),
        reference_images: Vec::new(),
        net_ties: Vec::new(),
        jumper_groups: Vec::new(),
        rule_areas: Vec::new(),
        assembly_label: None,
    };
    let encoded = serde_json::to_string(&def).unwrap();
    let decoded: FootprintDefinition = serde_json::from_str(&encoded).unwrap();
    decoded.validate().unwrap();

    def.format = CURRENT_FOOTPRINT_FORMAT.into();
    assert!(def.validate().unwrap_err().contains("pcbcraft-footprint/26"));

    def.format = UNCONNECTED_INNER_FOOTPRINT_FORMAT.into();
    def.pads[0].pad_stack = None;
    assert!(def.validate().unwrap_err().contains("pcbcraft-footprint/26"));
}

/// Board format 97 and clipboard format 17 lazy activation, byte-for-byte round-trip, downgrade
/// refusal, empty-upgrade refusal, and format revert when cleared.
#[test]
fn board_format_97_and_clipboard_format_17_round_trip_and_strict_gating() {
    let mut session = four_layer_fixture();
    let at = pt(20_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_id = view(&session).vias()[0].id;

    let (saved, path, board) = save_board(&session);
    assert_eq!(board["format"], UNCONNECTED_INNER_BOARD_FORMAT);
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    // Downgrading format 97 -> 96, 68 or current with unconnected_inner must be refused.
    let text = String::from_utf8(saved[&path].clone()).unwrap();
    for older in [VIA_PADSTACK_BOARD_FORMAT, VIA_PROTECTION_BOARD_FORMAT, CURRENT_BOARD_FORMAT] {
        let mut downgraded = saved.clone();
        downgraded.insert(path.clone(), text.replacen(UNCONNECTED_INNER_BOARD_FORMAT, older, 1).into_bytes());
        assert!(decode_documents(&downgraded).unwrap_err().contains("format 97"), "expected format 97 refusal for {older}");
    }

    // Clipboard format 17 round-trip and strict gating.
    let copied = session.execute(COPY, &json!({"items": {"vias": [via_id]}, "expected_revision": session.revision()})).unwrap();
    let clip_text = copied["clipboard"].as_str().unwrap().to_owned();
    assert!(clip_text.contains("\"pcbcraft-clipboard/17\""), "clipboard with unconnected_inner must use format 17: {clip_text}");
    let downgraded_clip = clip_text.replacen("pcbcraft-clipboard/17", "pcbcraft-clipboard/16", 1);
    assert!(
        session
            .apply(PASTE, &json!({"text": downgraded_clip, "x_nm": 24_000_000, "y_nm": 20_000_000, "expected_revision": session.revision()}))
            .is_err()
    );

    session.apply(PASTE, &json!({"text": clip_text, "x_nm": 24_000_000, "y_nm": 20_000_000, "expected_revision": session.revision()})).unwrap();
    assert_eq!(view(&session).vias().len(), 2);
    assert!(view(&session).vias().iter().all(crate::board::track::Via::has_unconnected_inner));

    // Clearing unconnected_inner reverts board format to CURRENT_BOARD_FORMAT; format 97 without
    // unconnected_inner is refused.
    let all_vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
    session.apply(SET_VIA_PAD_STACK, &json!({"vias": all_vias, "pad_stack": null, "expected_revision": session.revision()})).unwrap();
    let (plain, path, board) = save_board(&session);
    assert_eq!(board["format"], CURRENT_BOARD_FORMAT);
    let plain_text = String::from_utf8(plain[&path].clone()).unwrap();
    let mut raised = plain.clone();
    raised.insert(path, plain_text.replacen(CURRENT_BOARD_FORMAT, UNCONNECTED_INNER_BOARD_FORMAT, 1).into_bytes());
    assert!(decode_documents(&raised).unwrap_err().contains("format 97"));
}

/// Validation boundaries, refusals, dry-run, and single-step undo on `unconnected_inner`.
#[test]
fn validation_boundaries_refusals_and_dry_run() {
    let mut session = four_layer_fixture();
    let at = pt(20_000_000, 20_000_000);

    // First invalid: unconnected_inner circle diameter_nm == drill_nm (300_000).
    let err = session
        .apply(
            ADD_VIA,
            &json!({
                "at": at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": {"kind": "circle", "diameter_nm": 300_000}},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("drill"), "unexpected error: {err}");

    // Unknown field or mismatched payload field in unconnected_inner is refused (both via and pad).
    for bad_policy in [json!({"kind": "none", "extra": 1}), json!({"kind": "same", "diameter_nm": 400_000}), json!({"kind": "circle"})] {
        assert!(
            session
                .apply(
                    ADD_VIA,
                    &json!({
                        "at": at,
                        "via_diameter_nm": 600_000,
                        "via_drill_nm": 300_000,
                        "pad_stack": {"unconnected_lands": bad_policy},
                        "expected_revision": session.revision(),
                    }),
                )
                .is_err()
        );
    }
    assert!(serde_json::from_value::<UnconnectedInner>(json!({"kind": "none", "extra": 1})).is_err());
    assert!(serde_json::from_value::<UnconnectedInner>(json!({"kind": "shape"})).is_err());

    // Last valid: diameter_nm == drill_nm + 1 (300_001) is accepted.
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": {"kind": "circle", "diameter_nm": 300_001}},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_id = view(&session).vias()[0].id;

    // Raising drill_nm to >= unconnected_inner diameter via SET_VIA_SIZE is refused.
    assert!(
        session
            .apply(
                SET_VIA_SIZE,
                &json!({"vias": [via_id], "via_diameter_nm": 700_000, "via_drill_nm": 350_000, "expected_revision": session.revision()}),
            )
            .is_err()
    );

    // No-op stability: repeating identical pad_stack does not advance revision.
    let rev_before = session.revision();
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({"vias": [via_id], "pad_stack": {"unconnected_lands": {"kind": "circle", "diameter_nm": 300_001}}, "expected_revision": rev_before}),
        )
        .unwrap();
    assert_eq!(session.revision(), rev_before);

    // Single undo step for SET_VIA_PAD_STACK.
    session
        .apply(SET_VIA_PAD_STACK, &json!({"vias": [via_id], "pad_stack": {"unconnected_lands": "remove"}, "expected_revision": rev_before}))
        .unwrap();
    assert_eq!(session.revision(), rev_before + 1);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(
        view(&session).vias()[0].pad_stack.as_deref().and_then(|s| s.unconnected_inner),
        Some(ViaUnconnectedInner::Circle { diameter_nm: 300_001 })
    );

    // SMD pad with unconnected_inner is refused even when center and copper match the pinned default.
    let fp_id = view(&session).footprints().next().unwrap().id;
    let mut bad_smd = view(&session).pad_properties(&fp_id, "1").unwrap().effective.clone();
    bad_smd.process = None;
    assert_eq!(bad_smd.copper, CopperBinding::ComponentSide);
    bad_smd.pad_stack = Some(Box::new(PadStack { unconnected_inner: Some(UnconnectedInner::None), ..PadStack::default() }));
    assert!(!bad_smd.valid(), "SMD pad with unconnected_inner must be rejected by RectPad::valid");
    assert!(
        session
            .apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": "1", "properties": bad_smd, "expected_revision": session.revision()}))
            .is_err()
    );
}

/// Synchronous (unbudgeted) resolutions on this test thread so far.
fn resolutions() -> usize {
    super::inner_lands::SYNCHRONOUS_RESOLUTIONS.get()
}

/// Forget every memoised resolution and dynamic-policy flag of the session's project history.
fn forget_resolutions(session: &Session) {
    *session.snapshot().unwrap().board_inner_lands.lock().unwrap() = super::inner_lands::Cache::default();
}

/// Add one through via at `at`, with the given pad stack (or none).
fn add_via(session: &mut Session, at: Point, pad_stack: Option<Value>) {
    let mut params = json!({"at": at, "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": session.revision()});
    if let Some(pad_stack) = pad_stack {
        params["pad_stack"] = pad_stack;
    }
    session.apply(ADD_VIA, &params).unwrap();
}

/// Every lookup a frame, an inspection or an edit check makes on one snapshot: single and ranged
/// placements, each via's derived dimensions, the batch helpers, inspection, and the board pass.
fn every_lookup(session: &Session) {
    let board = view(session);
    let order = board.copper_order();
    let ids: Vec<String> = board.footprints().map(|footprint| footprint.id).collect();
    for id in &ids {
        assert!(board.footprint(id).is_some());
    }
    assert_eq!(board.footprints_batch(&mut Default::default(), 0, 32).count(), ids.len().min(32));
    for via in board.vias() {
        let _ = board.via_grouped_copper_lands(via);
        let _ = board.via_max_copper_diameter_nm(via);
        for &layer in &order {
            let _ = board.via_copper_diameter_on(via, layer);
            let _ = board.via_conductive_diameter_on(via, layer);
        }
    }
    let _ = board.resolve_all_via_display_diameters(None);
    let _ = board.resolve_all_via_copper_groups();
    let _ = super::inner_lands::InnerLandResolution::for_board(board);
}

/// A board without any dynamic `unconnected_inner` policy never resolves for placements, via
/// dimensions or the board pass; only inspection resolves, once per snapshot. Once a via carries
/// a dynamic policy, every lookup on one snapshot shares a single resolution, an edit's new
/// snapshot resolves once more, and undo to a snapshot still held reuses its resolution.
#[test]
fn inner_land_lookups_share_one_resolution_per_snapshot() {
    let mut session = four_layer_fixture();
    let [_front, inner1, ..] = four_copper(&session);
    add_via(&mut session, pt(4_000_000, 20_000_000), None);

    let start = resolutions();
    for _ in 0..3 {
        every_lookup(&session);
    }
    assert_eq!(resolutions(), start, "a static board resolved inner lands for a lookup");
    for _ in 0..3 {
        let _ = view(&session).inspect_vias();
        let _ = session.inspect();
    }
    assert_eq!(resolutions(), start + 1, "inspection resolves once per snapshot");

    add_via(&mut session, pt(20_000_000, 20_000_000), Some(json!({"unconnected_lands": "remove"})));
    let after_edit = resolutions();
    every_lookup(&session);
    let first_round = resolutions();
    assert!(first_round - after_edit <= 1, "one snapshot resolved {} times", first_round - after_edit);
    for _ in 0..3 {
        every_lookup(&session);
        let _ = view(&session).inspect_vias();
        let _ = session.inspect();
    }
    assert_eq!(resolutions(), first_round, "repeated lookups on one snapshot resolved again");

    // A new snapshot resolves at most once for all of its lookups.
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer": inner1, "width_nm": 200_000, "points": [pt(16_000_000, 20_000_000), pt(20_000_000, 20_000_000)], "expected_revision": session.revision()}),
        )
        .unwrap();
    let routed = resolutions();
    every_lookup(&session);
    let routed_round = resolutions();
    for _ in 0..3 {
        every_lookup(&session);
    }
    assert_eq!(resolutions(), routed_round);
    assert!(routed_round - routed <= 1);
    let in1 = |session: &Session| {
        let board = view(session);
        let via = board.vias().iter().find(|via| via.at == pt(20_000_000, 20_000_000)).unwrap();
        board.resolve_via_lands(via).into_iter().find(|layer| layer.layer == inner1).unwrap()
    };
    assert!(in1(&session).connected);

    // Undo returns to the earlier snapshot, which the cache still holds among its newest two.
    session.apply("edit.undo", &Value::Null).unwrap();
    let undone = resolutions();
    every_lookup(&session);
    assert_eq!(resolutions(), undone, "undo resolved a snapshot the cache still held");
    assert!(!in1(&session).connected && in1(&session).land_diameter_nm.is_none());
}

/// Adding a track on a board with a dynamic via adds a bounded number of whole-board
/// resolutions (one per distinct snapshot the edit checks, each a counted island pass), not one
/// per lookup or per item; after the first draw of the new snapshot, further draws add none.
#[test]
fn an_edit_on_a_dynamic_board_resolves_a_bounded_number_of_times() {
    use crate::board::track::WHOLE_BOARD_ISLANDS;
    let mut session = four_layer_fixture();
    let [_front, inner1, ..] = four_copper(&session);
    add_via(&mut session, pt(20_000_000, 20_000_000), Some(json!({"unconnected_lands": "remove"})));
    every_lookup(&session);
    let (resolved, islands) = (resolutions(), WHOLE_BOARD_ISLANDS.get());
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer": inner1, "width_nm": 200_000, "points": [pt(16_000_000, 20_000_000), pt(20_000_000, 20_000_000)], "expected_revision": session.revision()}),
        )
        .unwrap();
    let draw = |session: &Session| {
        let board = view(session);
        let _ = board.footprints().count();
        let _ = board.resolve_all_via_display_diameters(Some(inner1));
        let _ = board.resolve_all_via_copper_groups();
    };
    draw(&session);
    let edit = resolutions() - resolved;
    assert!(edit <= 3, "one track edit and its first draw resolved inner lands {edit} times");
    assert!(WHOLE_BOARD_ISLANDS.get() - islands >= edit, "inner-land resolutions are counted as whole-board island passes");
    let drawn = resolutions();
    for _ in 0..3 {
        draw(&session);
    }
    assert_eq!(resolutions(), drawn, "drawing the edited snapshot again resolved again");
}

/// The resumable design check resolves inner lands in its own budgeted steps: with a budget of
/// one, it does no synchronous resolution, needs many steps, and reports exactly what the
/// synchronous check reports on the same snapshot.
#[test]
fn design_check_job_resolves_inner_lands_in_budgeted_steps() {
    let mut session = four_layer_fixture();
    let [_front, inner1, ..] = four_copper(&session);
    add_via(&mut session, pt(20_000_000, 20_000_000), Some(json!({"unconnected_lands": "remove"})));
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer": inner1, "width_nm": 200_000, "points": [pt(16_000_000, 20_000_000), pt(20_000_000, 20_000_000)], "expected_revision": session.revision()}),
        )
        .unwrap();
    forget_resolutions(&session);
    let target = view(&session).target.board;
    let mut job = session.design_check_job(&json!({"board": target})).unwrap();
    let before = resolutions();
    let mut steps = 0usize;
    while !job.step(1) {
        steps += 1;
        assert!(steps < 1_000_000, "the check did not finish");
    }
    assert_eq!(resolutions(), before, "a budgeted check step resolved inner lands synchronously");
    let report = job.take_report().unwrap();
    assert_eq!(json!(report), session.check_design(&json!({"board": target})).unwrap());
    assert_eq!(resolutions(), before, "the synchronous check reused the job's published resolution");
    assert!(steps > view(&session).footprints().count() + 4);
}

/// Resolution work resumes in units of the caller's budget and gives the same lands as the
/// synchronous pass; contact queries visit only nearby copper, not every item on a layer.
#[test]
fn resumable_resolution_matches_and_contact_queries_stay_local() {
    let mut session = four_layer_fixture();
    let [_front, inner1, inner2, _back] = four_copper(&session);
    add_via(&mut session, pt(20_000_000, 20_000_000), Some(json!({"unconnected_lands": "remove"})));
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer": inner1, "width_nm": 200_000, "points": [pt(16_000_000, 20_000_000), pt(20_000_000, 20_000_000)], "expected_revision": session.revision()}),
        )
        .unwrap();
    // Two hundred unrelated track segments on In2, far from the via.
    let zigzag: Vec<Point> = (0..=200).map(|i| pt(-4_000_000 + i * 100_000, if i % 2 == 0 { 31_000_000 } else { 32_000_000 })).collect();
    session.apply(ADD_TRACKS, &json!({"layer": inner2, "width_nm": 100_000, "points": zigzag, "expected_revision": session.revision()})).unwrap();
    assert!(view(&session).tracks().len() > 200);

    let board = view(&session);
    let order = board.copper_order();
    forget_resolutions(&session);
    let visits = super::inner_lands::CONTACT_VISITS.get();
    let synchronous = super::inner_lands::InnerLandResolution::for_board(board);
    let visited = super::inner_lands::CONTACT_VISITS.get() - visits;
    assert!(visited < 100, "one via's contact queries visited {visited} index records for 200 distant tracks");

    forget_resolutions(&session);
    let mut work = super::inner_lands::Work::new(board, board.filled_zones().and_then(Result::ok));
    let mut steps = 0usize;
    while !work.step(board, 1) {
        steps += 1;
        assert!(steps < 1_000_000);
    }
    assert!(steps > 8, "a budget of one finished in {steps} steps");
    let resumed = work.publish(board);
    for via in board.vias() {
        assert_eq!(resumed.via_layers(via, &order), synchronous.via_layers(via, &order));
    }
    for footprint in board.footprints() {
        for pad in &footprint.pads {
            assert_eq!(resumed.pad_layers(&footprint.id, &pad.number), synchronous.pad_layers(&footprint.id, &pad.number));
        }
    }
    let in1 = resumed.via_layers(&board.vias()[0], &order).into_iter().find(|layer| layer.layer == inner1).unwrap();
    assert!(in1.connected && in1.land_diameter_nm == Some(600_000));
    let in2 = resumed.via_layers(&board.vias()[0], &order).into_iter().find(|layer| layer.layer == inner2).unwrap();
    assert!(!in2.connected && in2.land_diameter_nm.is_none());
}
