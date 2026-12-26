//! Dynamic per-inner-layer land resolution for unconnected inner layers on vias and through-hole
//! pads: Done test, custom shapes, opposite-net clearance/DRC, arcs, filled zones, storage format
//! gating (board/102, clipboard/19, footprint/27), and command/validation boundaries.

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

const UNCONNECTED_INNER_BOARD_FORMAT: &str = "pcbcraft-board/102";
const VIA_PADSTACK_BOARD_FORMAT: &str = "pcbcraft-board/101";
const VIA_PROTECTION_BOARD_FORMAT: &str = "pcbcraft-board/68";

fn pt(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn four_layer_fixture() -> Session {
    multilayer_fixture(4)
}

fn multilayer_fixture(copper_layers: usize) -> Session {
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
        .apply(
            INITIALIZE_BOARD_SETUP,
            &json!({"copper_layers": copper_layers, "resolve_existing_footprints": true, "expected_revision": session.revision()}),
        )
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

#[test]
fn six_layer_via_restores_only_routed_inner_land_until_keep() {
    let mut session = multilayer_fixture(6);
    let order = view(&session).copper_order();
    assert_eq!(order.len(), 6);
    let at = pt(20_000_000, 20_000_000);
    add_via(&mut session, at, Some(json!({"unconnected_lands": "remove"})));
    let via = view(&session).vias()[0].id;
    for layer in [order[0], order[2]] {
        session
            .apply(
                ADD_TRACKS,
                &json!({
                    "layer": layer, "width_nm": 200_000, "points": [pt(16_000_000, 20_000_000), at],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
    }
    let check = |s: &Session, keep: bool| {
        let board = view(s);
        let files = board.fabrication_outputs().unwrap();
        for (index, &layer) in order.iter().enumerate() {
            let expected = keep || matches!(index, 0 | 2 | 5);
            let marker = format!("Copper,L{},", index + 1);
            let plot = files.iter().find(|file| file.contents.contains(&marker)).unwrap();
            assert_eq!(plot.contents.contains("ViaPad"), expected, "{marker}");
            assert_eq!(board.resolve_all_via_display_diameters(Some(layer))[&via], if expected { 600_000 } else { 300_000 });
        }
    };
    check(&session, false);
    session
        .apply(SET_VIA_PAD_STACK, &json!({"vias": [via], "pad_stack": {"unconnected_lands": "keep"}, "expected_revision": session.revision()}))
        .unwrap();
    check(&session, true);
}

#[test]
fn mixed_land_selection_preserves_overrides_and_undo_is_atomic() {
    let mut s = super::tests::route_edit_fixture();
    let fp = view(&s).footprints().next().unwrap().id;
    let layers = view(&s).copper_order();
    let stack = json!({"copper":[{"layer":{"side":"inner","index":1},"feature":{"kind":"circle","diameter_nm":740_000}}]});
    add_via(&mut s, pt(30_000_000, 30_000_000), Some(stack));
    let via = view(&s).vias()[0].id;
    let original = save_board(&s).0;
    let mut params =
        json!({"vias":[via],"pads":[{"footprint":fp,"pad":"1"}],"unconnected_lands":"remove","dry_run":true,"expected_revision":s.revision()});
    let preview = s.execute(SET_VIA_PAD_STACK, &params).unwrap();
    assert_eq!(preview["land_changes"], json!([{"layer":layers[1],"removed":2,"restored":0},{"layer":layers[2],"removed":2,"restored":0}]));
    assert_eq!(original, save_board(&s).0);
    params["dry_run"] = json!(false);
    s.execute(SET_VIA_PAD_STACK, &params).unwrap();
    let saved = save_board(&s).0;
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    assert!(s.execute(SET_VIA_PAD_STACK, &params).is_err());
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(original, save_board(&s).0);
    s.apply("edit.redo", &Value::Null).unwrap();
    params["unconnected_lands"] = json!("keep");
    params["expected_revision"] = json!(s.revision());
    let restored = s.execute(SET_VIA_PAD_STACK, &params).unwrap();
    assert_eq!(restored["land_changes"][0]["restored"], 2);
    assert_eq!(view(&s).resolve_all_via_copper_diameters_on(layers[1])[&via], Some(740_000));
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
/// plus footprint format 27 round-trip and strict gating.
#[test]
fn through_hole_pad_unconnected_inner_and_footprint_format_27() {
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

    // Footprint format 27 strict gating: format 27 accepts unconnected_inner, format 22 refuses it,
    // and format 27 without unconnected_inner is refused.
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
    assert!(def.validate().unwrap_err().contains("pcbcraft-footprint/27"));

    def.format = UNCONNECTED_INNER_FOOTPRINT_FORMAT.into();
    def.pads[0].pad_stack = None;
    assert!(def.validate().unwrap_err().contains("pcbcraft-footprint/27"));
}

/// Board format 102 and clipboard format 19 lazy activation, byte-for-byte round-trip, downgrade
/// refusal, empty-upgrade refusal, and format revert when cleared.
#[test]
fn board_format_102_and_clipboard_format_19_round_trip_and_strict_gating() {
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

    // Downgrading format 102 -> 101, 68 or current with unconnected_inner must be refused.
    let text = String::from_utf8(saved[&path].clone()).unwrap();
    for older in [VIA_PADSTACK_BOARD_FORMAT, VIA_PROTECTION_BOARD_FORMAT, CURRENT_BOARD_FORMAT] {
        let mut downgraded = saved.clone();
        downgraded.insert(path.clone(), text.replacen(UNCONNECTED_INNER_BOARD_FORMAT, older, 1).into_bytes());
        assert!(decode_documents(&downgraded).unwrap_err().contains("format 102"), "expected format 102 refusal for {older}");
    }

    // Clipboard format 19 round-trip and strict gating.
    let copied = session.execute(COPY, &json!({"items": {"vias": [via_id]}, "expected_revision": session.revision()})).unwrap();
    let clip_text = copied["clipboard"].as_str().unwrap().to_owned();
    assert!(clip_text.contains("\"pcbcraft-clipboard/19\""), "clipboard with unconnected_inner must use format 19: {clip_text}");
    let downgraded_clip = clip_text.replacen("pcbcraft-clipboard/19", "pcbcraft-clipboard/18", 1);
    assert!(
        session
            .apply(PASTE, &json!({"text": downgraded_clip, "x_nm": 24_000_000, "y_nm": 20_000_000, "expected_revision": session.revision()}))
            .is_err()
    );

    session.apply(PASTE, &json!({"text": clip_text, "x_nm": 24_000_000, "y_nm": 20_000_000, "expected_revision": session.revision()})).unwrap();
    assert_eq!(view(&session).vias().len(), 2);
    assert!(view(&session).vias().iter().all(crate::board::track::Via::has_unconnected_inner));

    // Clearing unconnected_inner reverts board format to CURRENT_BOARD_FORMAT; format 102 without
    // unconnected_inner is refused.
    let all_vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
    session.apply(SET_VIA_PAD_STACK, &json!({"vias": all_vias, "pad_stack": null, "expected_revision": session.revision()})).unwrap();
    let (plain, path, board) = save_board(&session);
    assert_eq!(board["format"], CURRENT_BOARD_FORMAT);
    let plain_text = String::from_utf8(plain[&path].clone()).unwrap();
    let mut raised = plain.clone();
    raised.insert(path, plain_text.replacen(CURRENT_BOARD_FORMAT, UNCONNECTED_INNER_BOARD_FORMAT, 1).into_bytes());
    assert!(decode_documents(&raised).unwrap_err().contains("format 102"));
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

/// F1 & F2 regression: routing a genuine opposite-net (Net B) track anchored to a Net B via
/// through the reclaimed In2 annulus of a Net A `remove` via succeeds through straight-track
/// `CopperEditJob` (ADD_TRACKS, ADD_VIA, SET_VIA_PAD_STACK), rejects restoring `"keep"` as a
/// real short, preserves distinct `%TO.N,...*%` Gerber net attributes for both nets, and does
/// not stamp Net A onto an unnamed track inside the reclaimed annulus.
#[test]
fn opposite_net_track_through_reclaimed_annulus_succeeds_and_preserves_gerber_nets() {
    let mut session = four_layer_fixture();
    let [front, inner1, inner2, _back] = four_copper(&session);

    let footprints: Vec<_> = view(&session).footprints().collect();
    let pad_a = footprints.iter().flat_map(|fp| &fp.pads).find(|p| p.net.is_some()).unwrap();
    let net_a = pad_a.net.clone().unwrap();
    let pad_a_center = pad_a.center;
    let pad_b = footprints.iter().flat_map(|fp| &fp.pads).find(|p| p.net.as_ref().is_some_and(|n| n != &net_a)).unwrap();
    let net_b = pad_b.net.clone().unwrap();
    let pad_b_center = pad_b.center;

    let via_a_at = pt(20_000_000, 20_000_000);
    // Net A via: 0.80 mm dia (r=0.40 mm), 0.30 mm drill (r=0.15 mm), remove unconnected inner lands.
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_a_at,
                "via_diameter_nm": 800_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_a_id = view(&session).vias()[0].id;
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_a_center, pt(pad_a_center.x_nm, via_a_at.y_nm), via_a_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // Connect Net A on In1 so In1 retains its 0.80 mm land.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": inner1,
                "width_nm": 200_000,
                "points": [pt(18_000_000, 20_000_000), via_a_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Anchor a real Net B via on Front so In2 routes from it carry Net B.
    let y_pass = via_a_at.y_nm + 420_000;
    let via_b_at = pt(15_000_000, y_pass);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_b_at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_b_center, pt(pad_b_center.x_nm, via_b_at.y_nm + 5_000_000), pt(via_b_at.x_nm, via_b_at.y_nm + 5_000_000), via_b_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // F1 (ADD_TRACKS): route a genuine Net B track on In2 through via_a's reclaimed annulus.
    // Distance to 0.15 mm barrel = 0.42 - 0.15 - 0.05 = 0.22 mm (clean), whereas a static 0.40 mm
    // land would overlap by 0.03 mm and falsely trigger a short.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": inner2,
                "width_nm": 100_000,
                "points": [via_b_at, pt(via_a_at.x_nm + 3_000_000, y_pass)],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // F1 (SET_VIA_PAD_STACK): restoring `"keep"` (0.80 mm land on In2) shorts Net A to Net B and
    // must be refused; a 0.50 mm custom circle (r=0.25 mm, gap 0.12 mm) succeeds, and switching
    // back to `"remove"` succeeds.
    assert!(
        session
            .apply(
                SET_VIA_PAD_STACK,
                &json!({"vias": [via_a_id], "pad_stack": {"unconnected_lands": "keep"}, "expected_revision": session.revision()}),
            )
            .is_err(),
        "restoring keep must be rejected as a real short against the Net B In2 track"
    );
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_a_id],
                "pad_stack": {"unconnected_lands": {"kind": "circle", "diameter_nm": 500_000}},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(SET_VIA_PAD_STACK, &json!({"vias": [via_a_id], "pad_stack": {"unconnected_lands": "remove"}, "expected_revision": session.revision()}))
        .unwrap();

    // F1 (ADD_VIA): placing another Net A via beside the existing Net B In2 track succeeds with
    // `"remove"` (bare barrel clears track) and fails without it (static 0.80 mm land shorts).
    let via_a2_at = pt(21_500_000, 20_000_000);
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [via_a_at, via_a2_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    assert!(
        session
            .apply(
                ADD_VIA,
                &json!({
                    "at": via_a2_at,
                    "via_diameter_nm": 800_000,
                    "via_drill_nm": 300_000,
                    "expected_revision": session.revision(),
                }),
            )
            .is_err(),
        "placing a keep via whose In2 land hits the Net B track must fail as a short"
    );
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_a2_at,
                "via_diameter_nm": 800_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Add an unnamed track segment inside via_a's reclaimed In2 annulus (dy = -0.35 mm: clears the
    // 0.15 mm barrel by 0.15 mm, inside the 0.40 mm static land radius).
    let y_floating = via_a_at.y_nm - 350_000;
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": inner2,
                "width_nm": 100_000,
                "points": [pt(via_a_at.x_nm - 1_000_000, y_floating), pt(via_a_at.x_nm + 1_000_000, y_floating)],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // F2 (Gerber .N attributes): Net A on In1 and Net B on In2 both retain their %TO.N,...*%
    // attributes (neither collapses to Intent::Unresolved), and the unnamed track on In2 does not
    // receive Net A's %TO.N attribute.
    let files = view(&session).fabrication_outputs().unwrap();
    let in1_gerber = &files.iter().find(|f| f.contents.contains("Copper,L2,Inr")).unwrap().contents;
    let in2_gerber = &files.iter().find(|f| f.contents.contains("Copper,L3,Inr")).unwrap().contents;
    let net_a_attr = format!("%TO.N,{net_a}*%");
    let net_b_attr = format!("%TO.N,{net_b}*%");
    assert!(in1_gerber.contains(&net_a_attr), "In1 Gerber must keep Net A attribute:\n{in1_gerber}");
    assert!(in2_gerber.contains(&net_b_attr), "In2 Gerber must keep Net B attribute on track in reclaimed annulus:\n{in2_gerber}");
    assert!(!in2_gerber.contains(&net_a_attr), "In2 Gerber must not stamp Net A onto unnamed track in reclaimed annulus:\n{in2_gerber}");
}

/// F3 regression: a `CapturedRun` taken while a filled inner zone restores a `remove` via's inner
/// land continues to emit BOTH the frozen pour and the restored `ViaPad` flash after `UNFILL_ZONES`
/// clears the live session's fill cache.
#[test]
fn captured_fabrication_run_keeps_restored_inner_via_land_after_unfill() {
    use crate::board::{output_recipe::SET_OUTPUT_RECIPE, zones::Connection};

    let mut session = four_layer_fixture();
    let [front, inner1, inner2, _back] = four_copper(&session);

    let (fp_id, pad_number, pad_center) = {
        let board = view(&session);
        let fp = board.footprints().next().unwrap();
        let pad = fp.pads.into_iter().find(|p| p.net.is_some()).unwrap();
        (fp.id, pad.number, pad.center)
    };
    let net_target = view(&session).net_class_target_for_copper(&format!("{fp_id}:{pad_number}")).unwrap().unwrap();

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
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_center, pt(pad_center.x_nm, via_at.y_nm), via_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Add a same-net solid zone on In1 covering the via; pouring restores the In1 via land.
    let zone_pts = [pt(16_000_000, 16_000_000), pt(24_000_000, 16_000_000), pt(24_000_000, 24_000_000), pt(16_000_000, 24_000_000)];
    let options = ZoneOptions { connection: Connection::Solid, ..ZoneOptions::default() };
    session
        .apply(
            ADD_ZONE,
            &json!({"target": net_target, "layer": inner1, "points": zone_pts, "options": options, "expected_revision": session.revision()}),
        )
        .unwrap();
    assert_eq!(session.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    assert_eq!(layer_entry(&view(&session).inspect_vias()[0], inner1)["land"], json!({"shape": "circle", "diameter_nm": 600_000}));

    let recipe_id = Uuid::from_u128(0xf3_0001);
    let board_id = view(&session).target.board;
    let recipe_content = json!({
        "board": board_id,
        "name": "Frozen inner lands",
        "units": "mm",
        "file_stem": "frozen",
        "gerber_layers": [inner1, inner2],
        "drill": false,
        "origin": {"kind": "board_zero"},
    });
    session.apply(SET_OUTPUT_RECIPE, &json!({"recipe": recipe_id, "expected_revision": session.revision(), "content": recipe_content})).unwrap();

    let captured = session.capture_fabrication_run(recipe_id, session.revision(), None).unwrap();
    let reference = captured.generate().unwrap();
    let in1_ref = &reference.files().iter().find(|f| f.contents.contains("Copper,L2,Inr")).unwrap().contents;
    assert!(in1_ref.contains("G36*"), "captured In1 Gerber must contain the frozen pour");
    assert!(in1_ref.contains("%TA.AperFunction,ViaPad*%"), "captured In1 Gerber must contain ViaPad aperture");
    assert!(in1_ref.contains("X20000000Y-20000000D03*"), "captured In1 Gerber must flash the restored via land");

    // Unfill the live session: live inspection now drops the In1 via land, yet the earlier
    // captured run must still emit both the frozen pour and the restored ViaPad flash.
    assert_eq!(session.execute(UNFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "unfilled");
    assert_eq!(layer_entry(&view(&session).inspect_vias()[0], inner1)["land"], json!("none"));

    let after_unfill = captured.generate().unwrap();
    let in1_after = &after_unfill.files().iter().find(|f| f.contents.contains("Copper,L2,Inr")).unwrap().contents;
    assert!(in1_after.contains("G36*"), "captured In1 Gerber after unfill must keep frozen pour");
    assert!(in1_after.contains("%TA.AperFunction,ViaPad*%"), "captured In1 Gerber after unfill must keep ViaPad aperture");
    assert!(in1_after.contains("X20000000Y-20000000D03*"), "captured In1 Gerber after unfill must keep restored via land flash");
    assert_eq!(after_unfill.files(), reference.files());
}

/// F4 regression (unroute & loses_contact): moving a track out of a `remove` via's suppressed In2
/// annulus with `preserve_contacts: true` succeeds (never falsely reporting detached copper), and
/// `UNROUTE_CONNECTION` between two Net B pads connected across that reclaimed annulus removes
/// only Net B's copper without touching Net A's via.
#[test]
fn unroute_and_move_preserve_contacts_beside_reclaimed_via_annulus() {
    use crate::board::{movement::MOVE_ITEMS, track::UNROUTE_CONNECTION};

    let mut session = four_layer_fixture();
    let [front, _inner1, inner2, _back] = four_copper(&session);

    let all_pads: Vec<(String, String, String, Point)> = view(&session)
        .footprints()
        .flat_map(|fp| {
            let id = fp.id;
            fp.pads.into_iter().filter_map(move |p| Some((id.clone(), p.number, p.net?, p.center)))
        })
        .collect();
    let net_a = all_pads[0].2.clone();
    let net_a_pad = all_pads.iter().filter(|p| p.2 == net_a).max_by_key(|p| p.3.x_nm).unwrap().clone();
    let net_b = all_pads
        .iter()
        .find(|p| p.2 != net_a && all_pads.iter().filter(|q| q.2 == p.2).count() >= 2)
        .expect("fixture must have a second multi-pad net")
        .2
        .clone();
    let mut net_b_pads: Vec<_> = all_pads.iter().filter(|p| p.2 == net_b).cloned().collect();
    net_b_pads.sort_by_key(|p| p.3.x_nm);
    let (pad_b1, pad_b2) = (&net_b_pads[0], &net_b_pads[1]);

    // Net A `remove` via at (20, 20) mm (0.80 mm dia / 0.30 mm drill).
    let via_a_at = pt(20_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_a_at,
                "via_diameter_nm": 800_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_a_id = view(&session).vias()[0].id;
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [net_a_pad.3, pt(net_a_pad.3.x_nm, 16_000_000), pt(via_a_at.x_nm, 16_000_000), via_a_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Place a standalone In2 segment inside via_a's suppressed annulus (dy = -0.35 mm) and move it
    // outward by dy = -0.50 mm with `preserve_contacts: true`. Static diameters would claim contact
    // with via_a before the move and refuse it as detached copper.
    let y_seg = via_a_at.y_nm - 350_000;
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": inner2,
                "width_nm": 100_000,
                "points": [pt(via_a_at.x_nm - 1_000_000, y_seg), pt(via_a_at.x_nm + 1_000_000, y_seg)],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let floating_track_id = view(&session).tracks().iter().find(|t| t.layer == inner2).unwrap().id;
    let board_id = view(&session).target.board;
    session
        .apply(
            MOVE_ITEMS,
            &json!({
                "board": board_id,
                "items": {"tracks": [floating_track_id]},
                "dx_nm": 0,
                "dy_nm": -500_000,
                "preserve_contacts": true,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Route Net B between pad_b1 and pad_b2 through via_a's reclaimed In2 annulus at y = 20.42 mm.
    let y_pass = via_a_at.y_nm + 420_000;
    let via_b1_at = pt(15_000_000, y_pass);
    let via_b2_at = pt(25_000_000, y_pass);
    for at in [via_b1_at, via_b2_at] {
        session
            .apply(ADD_VIA, &json!({"at": at, "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": session.revision()}))
            .unwrap();
    }
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_b2.3, pt(pad_b2.3.x_nm, y_pass), via_b1_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": inner2,
                "width_nm": 100_000,
                "points": [via_b1_at, via_b2_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [via_b2_at, pt(via_b2_at.x_nm, 26_000_000), pt(pad_b1.3.x_nm, 26_000_000), pad_b1.3],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Unroute Net B: must remove Net B's route cleanly without pulling in Net A's via_a.
    session
        .apply(
            UNROUTE_CONNECTION,
            &json!({
                "board": board_id,
                "from": {"footprint": pad_b1.0, "pad": pad_b1.1},
                "to": {"footprint": pad_b2.0, "pad": pad_b2.1},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    assert!(view(&session).vias().iter().any(|v| v.id == via_a_id), "unrouting Net B must not remove Net A's via");
    assert_eq!(view(&session).vias().len(), 1, "only Net A's via should remain after unrouting Net B");
}

/// F1 regression: restored copper on a `remove` via or plated through-hole pad propagates
/// layer-locally to touching same-net `remove` neighbors (and matches `Work::step(board, 1)`).
#[test]
fn restored_remove_via_and_pad_propagate_to_layer_local_neighbors() {
    // Part A: Two `remove` vias joined on Front to the same net, 0.70 mm apart (0.30 mm drills,
    // 0.60 mm nominal diameters; second via has 1.20 mm In1 land). A track entering the second
    // via from the far side on In1 restores the second via's 1.20 mm In1 land, which physically
    // reaches the first via's barrel (0.60 + 0.15 > 0.70) and must restore the first via on In1
    // while leaving In2 bare.
    let mut session = four_layer_fixture();
    let [front, in1, in2, _back] = four_copper(&session);
    let pad_a_center = view(&session).footprints().flat_map(|fp| fp.pads).find(|p| p.net.is_some()).unwrap().center;
    let v1_at = pt(20_000_000, 20_000_000);
    let v2_at = pt(20_700_000, 20_000_000);
    add_via(&mut session, v1_at, Some(json!({"unconnected_lands": "remove"})));
    let v1_id = view(&session).vias()[0].id;
    add_via(
        &mut session,
        v2_at,
        Some(json!({
            "unconnected_lands": "remove",
            "copper": [{"layer": {"side": "inner", "index": 1}, "feature": {"kind": "circle", "diameter_nm": 1_200_000}}]
        })),
    );
    let v2_id = view(&session).vias().iter().find(|v| v.id != v1_id).unwrap().id;
    // Join both vias on Front to the same net.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_a_center, pt(pad_a_center.x_nm, v1_at.y_nm), v1_at, v2_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // Enter v2 from the far side on In1 (does not reach v1).
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": in1,
                "width_nm": 200_000,
                "points": [pt(22_500_000, 20_000_000), v2_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    let board = view(&session);
    let inspected = board.inspect_vias();
    let find_via = |id: Uuid| inspected.iter().find(|v| v["id"] == id.to_string()).unwrap();
    let v1_in1 = layer_entry(find_via(v1_id), in1);
    let v2_in1 = layer_entry(find_via(v2_id), in1);
    let v1_in2 = layer_entry(find_via(v1_id), in2);
    let v2_in2 = layer_entry(find_via(v2_id), in2);
    assert_eq!(v1_in1["connected"], json!(true), "restored neighbor must propagate to v1 on In1: {v1_in1}");
    assert_eq!(v1_in1["reason"], "connected");
    assert_eq!(v1_in1["land"], json!({"shape": "circle", "diameter_nm": 600_000}));
    assert_eq!(v2_in1["connected"], json!(true));
    assert_eq!(v2_in1["reason"], "connected");
    assert_eq!(v2_in1["land"], json!({"shape": "circle", "diameter_nm": 1_200_000}));
    assert_eq!(v1_in2["connected"], json!(false));
    assert_eq!(v1_in2["reason"], "unconnected");
    assert_eq!(v1_in2["land"], json!("none"));
    assert_eq!(v2_in2["connected"], json!(false));
    assert_eq!(v2_in2["reason"], "unconnected");
    assert_eq!(v2_in2["land"], json!("none"));

    let files = board.fabrication_outputs().unwrap();
    let flashes = |layer: &str| files.iter().find(|f| f.contents.contains(layer)).unwrap().contents.matches("D03*").count();
    assert_eq!(flashes("Copper,L2,Inr"), 2, "both restored vias must flash on In1");
    assert_eq!(flashes("Copper,L3,Inr"), 0, "bare In2 must emit zero via flashes");

    let order = board.copper_order();
    let synchronous = super::inner_lands::InnerLandResolution::for_board(board);
    let mut work = super::inner_lands::Work::new(board, board.filled_zones().and_then(Result::ok));
    while !work.step(board, 1) {}
    let resumed = work.publish(board);
    for via in board.vias() {
        assert_eq!(resumed.via_layers(via, &order), synchronous.via_layers(via, &order));
    }

    // Part B: Restored dynamic plated through-hole pad (0.60 mm default, 1.20 mm In1 override,
    // 0.30 mm drill, `remove`) propagates on In1 to a neighboring `remove` via 0.70 mm away on
    // the same net, and symmetrically a restored 1.20 mm In1 `remove` via propagates to a
    // neighboring 0.60 mm `remove` pad 2, while In2 stays bare for all four.
    let mut pad_session = super::tests::route_edit_fixture();
    let [p_front, p_in1, p_in2, _p_back] = four_copper(&pad_session);
    let fp_id = view(&pad_session).footprints().next().unwrap().id;
    let pad1_center = view(&pad_session).footprints().next().unwrap().pads.iter().find(|p| p.number == "1").unwrap().center;
    let pad2_center = view(&pad_session).footprints().next().unwrap().pads.iter().find(|p| p.number == "2").unwrap().center;
    let mut th_pad1 = view(&pad_session).pad_properties(&fp_id, "1").unwrap().effective.clone();
    th_pad1.opposite_copper = None;
    th_pad1.process = None;
    th_pad1.rotation = 0;
    th_pad1.width_nm = 600_000;
    th_pad1.height_nm = 600_000;
    th_pad1.shape = PadShape::Circle;
    th_pad1.corner_radius_nm = 0;
    th_pad1.drill_nm = Some(300_000);
    th_pad1.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Inner { index: 1 },
            feature: LayerFeature::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 1_200_000, height_nm: 1_200_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                    offset: pt(0, 0),
                },
            },
        }],
        unconnected_inner: Some(UnconnectedInner::None),
        ..PadStack::default()
    }));
    pad_session
        .apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": "1", "properties": th_pad1, "expected_revision": pad_session.revision()}))
        .unwrap();
    let mut th_pad2 = view(&pad_session).pad_properties(&fp_id, "2").unwrap().effective.clone();
    th_pad2.opposite_copper = None;
    th_pad2.process = None;
    th_pad2.rotation = 0;
    th_pad2.width_nm = 600_000;
    th_pad2.height_nm = 600_000;
    th_pad2.shape = PadShape::Circle;
    th_pad2.corner_radius_nm = 0;
    th_pad2.drill_nm = Some(300_000);
    th_pad2.pad_stack = Some(Box::new(PadStack { unconnected_inner: Some(UnconnectedInner::None), ..PadStack::default() }));
    pad_session
        .apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": "2", "properties": th_pad2, "expected_revision": pad_session.revision()}))
        .unwrap();

    // Pad 1 -> Via 1 propagation (0.70 mm spacing, joined on Front, far-side In1 track into pad 1).
    let neighbor_at = pt(pad1_center.x_nm + 700_000, pad1_center.y_nm);
    add_via(&mut pad_session, neighbor_at, Some(json!({"unconnected_lands": "remove"})));
    let via1_id = view(&pad_session).vias()[0].id;
    pad_session
        .apply(
            ADD_TRACKS,
            &json!({"layer": p_front, "width_nm": 200_000, "points": [pad1_center, neighbor_at], "expected_revision": pad_session.revision()}),
        )
        .unwrap();
    pad_session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": p_in1,
                "width_nm": 200_000,
                "points": [pt(pad1_center.x_nm - 2_000_000, pad1_center.y_nm), pad1_center],
                "expected_revision": pad_session.revision(),
            }),
        )
        .unwrap();

    // Via 2 -> Pad 2 propagation (0.70 mm spacing, joined on Front, far-side In1 track into via 2).
    let via2_at = pt(pad2_center.x_nm + 700_000, pad2_center.y_nm);
    add_via(
        &mut pad_session,
        via2_at,
        Some(json!({
            "copper": [
                {"layer": {"side": "inner", "index": 1}, "feature": {"kind": "circle", "diameter_nm": 1_200_000}},
            ],
            "unconnected_lands": "remove",
        })),
    );
    let via2_id = view(&pad_session).vias().iter().find(|v| v.id != via1_id).unwrap().id;
    pad_session
        .apply(
            ADD_TRACKS,
            &json!({"layer": p_front, "width_nm": 200_000, "points": [pad2_center, via2_at], "expected_revision": pad_session.revision()}),
        )
        .unwrap();
    pad_session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": p_in1,
                "width_nm": 200_000,
                "points": [via2_at, pt(via2_at.x_nm + 2_000_000, via2_at.y_nm)],
                "expected_revision": pad_session.revision(),
            }),
        )
        .unwrap();

    let p_board = view(&pad_session);
    let p_vias = p_board.inspect_vias();
    let p_via1 = p_vias.iter().find(|v| v["id"] == json!(via1_id)).unwrap();
    let p_via2 = p_vias.iter().find(|v| v["id"] == json!(via2_id)).unwrap();
    let p_via1_in1 = layer_entry(p_via1, p_in1);
    let p_via1_in2 = layer_entry(p_via1, p_in2);
    let p_via2_in1 = layer_entry(p_via2, p_in1);
    let p_via2_in2 = layer_entry(p_via2, p_in2);
    assert_eq!(p_via1_in1["connected"], json!(true), "restored plated pad must propagate to neighboring via on In1: {p_via1_in1}");
    assert_eq!(p_via1_in1["reason"], "connected");
    assert_eq!(p_via1_in1["land"], json!({"shape": "circle", "diameter_nm": 600_000}));
    assert_eq!(p_via1_in2["connected"], json!(false));
    assert_eq!(p_via1_in2["land"], json!("none"));
    assert_eq!(p_via2_in1["connected"], json!(true));
    assert_eq!(p_via2_in1["land"], json!({"shape": "circle", "diameter_nm": 1_200_000}));
    assert_eq!(p_via2_in2["connected"], json!(false));
    assert_eq!(p_via2_in2["land"], json!("none"));
    let fp_view = p_board.footprints().find(|f| f.id == fp_id).unwrap();
    let pad1_v = fp_view.pads.iter().find(|p| p.number == "1").unwrap();
    let pad2_v = fp_view.pads.iter().find(|p| p.number == "2").unwrap();
    assert_eq!(pad1_v.copper_land_on(p_in1).map(|l| l.size_nm), Some((1_200_000, 1_200_000)));
    assert!(pad1_v.copper_land_on(p_in2).is_none());
    assert_eq!(pad2_v.copper_land_on(p_in1).map(|l| l.size_nm), Some((600_000, 600_000)));
    assert!(pad2_v.copper_land_on(p_in2).is_none());

    let p_order = p_board.copper_order();
    let p_sync = super::inner_lands::InnerLandResolution::for_board(p_board);
    let mut p_work = super::inner_lands::Work::new(p_board, p_board.filled_zones().and_then(Result::ok));
    while !p_work.step(p_board, 1) {}
    let p_resumed = p_work.publish(p_board);
    for via in p_board.vias() {
        assert_eq!(p_resumed.via_layers(via, &p_order), p_sync.via_layers(via, &p_order));
    }
    assert_eq!(p_resumed.pad_layers(&fp_id, "1"), p_sync.pad_layers(&fp_id, "1"));
    assert_eq!(p_resumed.pad_layers(&fp_id, "2"), p_sync.pad_layers(&fp_id, "2"));
}

/// F2 regression: `pcb.replace_track_path` derives old contacts from source-layer resolved
/// conductors and checks retention against candidate-layer resolved via and pad shapes for
/// same-layer detours, genuine lost-contact refusals, and layer changes.
#[test]
fn replace_track_path_uses_resolved_inner_via_and_pad_shapes() {
    use crate::REPLACE_TRACK_PATH;

    // Part A: 0.10 mm Net B track passing 0.42 mm from a `remove` Net A via (0.80 mm diam,
    // 0.30 mm drill) on In2. Rerouting its middle farther away with identical endpoints must
    // succeed because In2 has only the 0.30 mm barrel (0.15 + 0.05 < 0.42 < 0.40 + 0.05).
    let mut session = four_layer_fixture();
    let [front, in1, in2, _back] = four_copper(&session);
    let pads: Vec<(String, String, String, Point)> = view(&session)
        .footprints()
        .flat_map(|fp| {
            let fp_id = fp.id.clone();
            fp.pads.into_iter().filter_map(move |p| p.net.map(|net| (fp_id.clone(), p.number, net, p.center)))
        })
        .collect();
    let pad_a = pads[0].clone();
    let pad_b = pads.iter().find(|p| p.2 != pad_a.2).unwrap().clone();

    let via_a_at = pt(20_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_a_at,
                "via_diameter_nm": 800_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_a_id = view(&session).vias()[0].id;
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_a.3, pt(pad_a.3.x_nm, via_a_at.y_nm), via_a_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    let y_pass = via_a_at.y_nm + 420_000;
    let b_start = pt(17_000_000, y_pass);
    let b_end = pt(23_000_000, y_pass);
    session
        .apply(ADD_VIA, &json!({"at": b_start, "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": session.revision()}))
        .unwrap();
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_b.3, pt(pad_b.3.x_nm, y_pass), b_start],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": in2,
                "width_nm": 100_000,
                "points": [b_start, b_end],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let in2_track_id = view(&session).tracks().iter().find(|t| t.layer == in2).unwrap().id;

    let detour = [b_start, pt(b_start.x_nm, y_pass + 1_200_000), pt(b_end.x_nm, y_pass + 1_200_000), b_end];
    session
        .execute(REPLACE_TRACK_PATH, &json!({"tracks": [in2_track_id], "points": detour, "expected_revision": session.revision()}))
        .expect("detouring away from a removed opposite-net annulus must succeed");

    // Part B: Same-layer genuine lost contact on In1 (where via_a has a restored 0.80 mm land)
    // must be refused naming via_a.
    let a_start = pt(17_000_000, via_a_at.y_nm);
    let a_end = pt(23_000_000, via_a_at.y_nm);
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": in1,
                "width_nm": 100_000,
                "points": [a_start, a_end],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let in1_track_id = view(&session).tracks().iter().find(|t| t.layer == in1).unwrap().id;
    let lost_err = session
        .execute(
            REPLACE_TRACK_PATH,
            &json!({
                "tracks": [in1_track_id],
                "points": [a_start, pt(a_start.x_nm, via_a_at.y_nm - 1_500_000), pt(a_end.x_nm, via_a_at.y_nm - 1_500_000), a_end],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap_err()
        .to_string();
    assert!(lost_err.contains(&via_a_id.to_string()), "genuine lost via contact must be refused: {lost_err}");

    // Part C: Layer change onto a via whose In2 land is omitted (0.80 mm Front, 0.30 mm drill,
    // omitted In2). A Front track passing 0.25 mm from center touches Front (0.40 + 0.05 > 0.25)
    // but misses the In2 barrel (0.15 + 0.05 < 0.25), so changing layer to In2 must be refused.
    let via_omit_at = pt(30_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_omit_at,
                "via_diameter_nm": 800_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"copper": [{"layer": {"side": "inner", "index": 2}, "feature": {"kind": "omitted"}}]},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_omit_id = view(&session).vias().iter().find(|v| v.at == via_omit_at).unwrap().id;
    let o_start = pt(28_000_000, via_omit_at.y_nm + 250_000);
    let o_end = pt(32_000_000, via_omit_at.y_nm + 250_000);
    session
        .apply(ADD_TRACKS, &json!({"layer": front, "width_nm": 100_000, "points": [o_start, o_end], "expected_revision": session.revision()}))
        .unwrap();
    let omit_track_id = view(&session).tracks().iter().find(|t| t.start == o_start && t.end == o_end).unwrap().id;
    let omit_err = session
        .execute(
            REPLACE_TRACK_PATH,
            &json!({"tracks": [omit_track_id], "points": [o_start, o_end], "layer": in2, "expected_revision": session.revision()}),
        )
        .unwrap_err()
        .to_string();
    assert!(omit_err.contains(&via_omit_id.to_string()), "layer change onto omitted via land must be refused: {omit_err}");

    // Part D: Layer change onto a plated through-hole pad (1.20 mm land, 0.30 mm drill) passing
    // 0.40 mm from center (inside 0.60 mm land, outside 0.15 mm barrel). With `remove`, moving a
    // same-net track from Front to In2 restores the candidate In2 pad land and succeeds; with In2
    // statically omitted, the same layer change is refused naming the pad.
    let mut pad_session = super::tests::route_edit_fixture();
    let [p_front, _p_in1, p_in2, p_back] = four_copper(&pad_session);
    let fp_id = view(&pad_session).footprints().next().unwrap().id;
    let pad_center = view(&pad_session).footprints().next().unwrap().pads.iter().find(|p| p.number == "1").unwrap().center;
    let mut th_pad = view(&pad_session).pad_properties(&fp_id, "1").unwrap().effective.clone();
    th_pad.opposite_copper = None;
    th_pad.process = None;
    th_pad.rotation = 0;
    th_pad.width_nm = 1_200_000;
    th_pad.height_nm = 1_200_000;
    th_pad.shape = PadShape::Circle;
    th_pad.corner_radius_nm = 0;
    th_pad.drill_nm = Some(300_000);
    th_pad.pad_stack = Some(Box::new(PadStack { unconnected_inner: Some(UnconnectedInner::None), ..PadStack::default() }));
    pad_session
        .apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": "1", "properties": th_pad, "expected_revision": pad_session.revision()}))
        .unwrap();
    // Anchor the track's net to pad 1 via a same-net via connected to pad 1 on Back (so the anchor
    // track does not touch the Front run directly at p_start).
    let p_start = pt(pad_center.x_nm - 2_000_000, pad_center.y_nm + 400_000);
    let p_end = pt(pad_center.x_nm + 2_000_000, pad_center.y_nm + 400_000);
    add_via(&mut pad_session, p_start, None);
    pad_session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": p_back,
                "width_nm": 100_000,
                "points": [pad_center, pt(pad_center.x_nm - 2_000_000, pad_center.y_nm), p_start],
                "expected_revision": pad_session.revision(),
            }),
        )
        .unwrap();
    pad_session
        .apply(ADD_TRACKS, &json!({"layer": p_front, "width_nm": 100_000, "points": [p_start, p_end], "expected_revision": pad_session.revision()}))
        .unwrap();
    let pad_track_id = view(&pad_session).tracks().iter().find(|t| t.start == p_start && t.end == p_end).unwrap().id;
    pad_session
        .execute(
            REPLACE_TRACK_PATH,
            &json!({"tracks": [pad_track_id], "points": [p_start, p_end], "layer": p_in2, "expected_revision": pad_session.revision()}),
        )
        .expect("moving same-net track onto dynamic remove PTH pad must restore candidate In2 land and keep contact");
    let pad_after = view(&pad_session).footprints().find(|f| f.id == fp_id).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap();
    assert!(pad_after.copper_land_on(p_in2).is_some());

    // Undo layer change, statically omit In2 on the pad, and verify moving to In2 is now refused.
    pad_session.apply("edit.undo", &Value::Null).unwrap();
    let mut omitted_pad = th_pad.clone();
    omitted_pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Inner { index: 2 }, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    pad_session
        .apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": "1", "properties": omitted_pad, "expected_revision": pad_session.revision()}))
        .unwrap();
    let pad_err = pad_session
        .execute(
            REPLACE_TRACK_PATH,
            &json!({"tracks": [pad_track_id], "points": [p_start, p_end], "layer": p_in2, "expected_revision": pad_session.revision()}),
        )
        .unwrap_err()
        .to_string();
    assert!(pad_err.contains(&format!("pad 1 of {fp_id}")), "layer change onto omitted pad land must be refused: {pad_err}");
}

/// F3 regression: `remove_loops` dry-run and commit use resolved per-layer conductive via shapes
/// when building island contact graphs and checking external split tails.
#[test]
fn remove_loops_uses_resolved_inner_via_lands_and_external_tails() {
    // Part A: Via v1 (0.60 mm nominal, 0.30 mm drill, `remove`, 1.20 mm restored In1 land).
    // An old 0.10 mm In1 track passing 0.50 mm from v1's center touches the 1.20 mm restored land
    // (0.60 + 0.05 > 0.50) but not the 0.60 mm nominal disc (0.30 + 0.05 < 0.50). Routing a new
    // path from v1 to v2 with `remove_loops` must keep that contact edge and remove the old loop
    // in both dry-run and commit.
    let mut session = four_layer_fixture();
    let [front, in1, _in2, _back] = four_copper(&session);
    let board_id = view(&session).target.board;
    let pad_a_center = view(&session).footprints().flat_map(|fp| fp.pads).find(|p| p.net.is_some()).unwrap().center;
    let v1_at = pt(20_000_000, 20_000_000);
    let v2_at = pt(25_000_000, 20_500_000);
    add_via(
        &mut session,
        v1_at,
        Some(json!({
            "unconnected_lands": "remove",
            "copper": [{"layer": {"side": "inner", "index": 1}, "feature": {"kind": "circle", "diameter_nm": 1_200_000}}]
        })),
    );
    add_via(&mut session, v2_at, None);
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_a_center, pt(pad_a_center.x_nm, v1_at.y_nm), v1_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // Feed track on In1 ensures v1's 1.20 mm In1 land is restored.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": in1,
                "width_nm": 100_000,
                "points": [pt(18_000_000, v1_at.y_nm), v1_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // Old loop leg passing 0.50 mm from v1's center and ending at v2.
    let side_start = pt(v1_at.x_nm, v1_at.y_nm + 500_000);
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": in1,
                "width_nm": 100_000,
                "points": [side_start, v2_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let side_id = view(&session).tracks().iter().find(|t| t.start == side_start && t.end == v2_at).unwrap().id;
    let route_pts = [v1_at, pt(v1_at.x_nm, v1_at.y_nm - 1_500_000), pt(v2_at.x_nm, v1_at.y_nm - 1_500_000), v2_at];

    let rev_before = session.revision();
    let dry = session
        .execute(
            ADD_TRACKS,
            &json!({
                "board": board_id,
                "layer": in1,
                "width_nm": 100_000,
                "points": route_pts,
                "remove_loops": true,
                "dry_run": true,
                "expected_revision": rev_before,
            }),
        )
        .unwrap();
    assert_eq!(session.revision(), rev_before, "dry-run must not advance revision");
    assert_eq!(dry["loop_removal"]["changed"], json!(true), "dry-run must detect loop through restored 1.20 mm In1 land: {dry}");
    assert!(
        dry["loop_removal"]["removed_tracks"].as_array().unwrap().iter().any(|v| v == &side_id.to_string()),
        "dry-run must plan removal of side track {side_id}: {dry}"
    );

    let committed = session
        .execute(
            ADD_TRACKS,
            &json!({
                "board": board_id,
                "layer": in1,
                "width_nm": 100_000,
                "points": route_pts,
                "remove_loops": true,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    assert_eq!(committed["loop_removal"]["changed"], json!(true), "commit must remove loop through restored 1.20 mm In1 land: {committed}");
    assert!(
        committed["loop_removal"]["removed_tracks"].as_array().unwrap().iter().any(|v| v == &side_id.to_string()),
        "commit must remove side track {side_id}: {committed}"
    );
    assert!(!view(&session).tracks().iter().any(|t| t.id == side_id), "side track must be removed after commit");

    // Part B: External `remove` Net A via (0.80 mm nominal, 0.30 mm drill, bare on In2) sitting
    // 0.42 mm from a Net B split tail on In2. Its removed nominal annulus (0.40 + 0.05 > 0.42)
    // must not falsely block the split tail (bare barrel 0.15 + 0.05 < 0.42) in dry-run or commit.
    let mut split_session = four_layer_fixture();
    let [s_front, _s_in1, s_in2, _s_back] = four_copper(&split_session);
    let s_board = view(&split_session).target.board;
    let pads: Vec<(String, String, String, Point)> = view(&split_session)
        .footprints()
        .flat_map(|fp| {
            let fp_id = fp.id.clone();
            fp.pads.into_iter().filter_map(move |p| p.net.map(|net| (fp_id.clone(), p.number, net, p.center)))
        })
        .collect();
    let pad_a = pads[0].clone();
    let pad_b = pads.iter().find(|p| p.2 != pad_a.2).unwrap().clone();

    let v_ext_at = pt(22_000_000, 20_000_000);
    split_session
        .apply(
            ADD_VIA,
            &json!({
                "at": v_ext_at,
                "via_diameter_nm": 800_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"},
                "expected_revision": split_session.revision(),
            }),
        )
        .unwrap();
    split_session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": s_front,
                "width_nm": 200_000,
                "points": [pad_a.3, pt(pad_a.3.x_nm, v_ext_at.y_nm), v_ext_at],
                "expected_revision": split_session.revision(),
            }),
        )
        .unwrap();

    let y_tail = v_ext_at.y_nm + 420_000;
    let b1 = pt(18_000_000, y_tail);
    let b2 = pt(23_500_000, y_tail);
    let b3 = pt(26_500_000, y_tail);
    for at in [b1, b2, b3] {
        add_via(&mut split_session, at, None);
    }
    split_session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": s_front,
                "width_nm": 200_000,
                "points": [pad_b.3, pt(pad_b.3.x_nm, y_tail), b1],
                "expected_revision": split_session.revision(),
            }),
        )
        .unwrap();
    // Single straight Net B track on In2 crossing b2 and passing 0.42 mm from v_ext.
    split_session
        .apply(ADD_TRACKS, &json!({"layer": s_in2, "width_nm": 100_000, "points": [b1, b3], "expected_revision": split_session.revision()}))
        .unwrap();
    let long_id = view(&split_session).tracks().iter().find(|t| t.layer == s_in2).unwrap().id;
    let bypass = [b2, pt(b2.x_nm, y_tail + 1_600_000), pt(b3.x_nm, y_tail + 1_600_000), b3];

    let s_rev = split_session.revision();
    let split_dry = split_session
        .execute(
            ADD_TRACKS,
            &json!({
                "board": s_board,
                "layer": s_in2,
                "width_nm": 100_000,
                "points": bypass,
                "remove_loops": true,
                "dry_run": true,
                "expected_revision": s_rev,
            }),
        )
        .unwrap();
    assert_eq!(split_session.revision(), s_rev);
    assert_eq!(split_dry["loop_removal"]["changed"], json!(true), "removed annulus must not block split tail in dry-run: {split_dry}");
    assert!(
        split_dry["loop_removal"]["removed_tracks"].as_array().unwrap().iter().any(|v| v == &long_id.to_string()),
        "dry-run must plan splitting long track {long_id}: {split_dry}"
    );

    let split_commit = split_session
        .execute(
            ADD_TRACKS,
            &json!({
                "board": s_board,
                "layer": s_in2,
                "width_nm": 100_000,
                "points": bypass,
                "remove_loops": true,
                "expected_revision": split_session.revision(),
            }),
        )
        .unwrap();
    assert_eq!(split_commit["loop_removal"]["changed"], json!(true), "removed annulus must not block split tail on commit: {split_commit}");
    assert!(
        split_commit["loop_removal"]["removed_tracks"].as_array().unwrap().iter().any(|v| v == &long_id.to_string()),
        "commit must split long track {long_id}: {split_commit}"
    );
    assert!(!view(&split_session).tracks().iter().any(|t| t.id == long_id), "original long track must be replaced by its split tail");
    let tail_tracks: Vec<_> =
        view(&split_session).tracks().iter().filter(|t| t.layer == s_in2 && t.start.y_nm == y_tail && t.end.y_nm == y_tail).collect();
    assert_eq!(tail_tracks.len(), 1, "expected one surviving split tail on y_tail: {tail_tracks:?}");
    assert!(tail_tracks[0].start.x_nm.max(tail_tracks[0].end.x_nm) <= b2.x_nm, "redundant b2..b3 span must be trimmed: {:?}", tail_tracks[0]);
}

/// F1: Silkscreen clearance DRC uses resolved `via_solder_mask_diameter_nm` so pad_stack mask
/// openings without `via_protection` are flagged, `via_protection: "open"` with omitted mask or
/// omitted outer copper triggers no false violation, and custom outer copper diameters are measured.
#[test]
fn silkscreen_drc_uses_resolved_via_solder_mask() {
    let mut session = four_layer_fixture();
    let silk_front = view(&session)
        .layers()
        .into_iter()
        .find(|l| l.purpose == crate::board::setup::LayerPurpose::Silkscreen && l.side == Some(crate::board::setup::Side::Front))
        .unwrap()
        .id;
    let via_at = pt(20_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_id = view(&session).vias()[0].id;
    // Place silkscreen stroke 0.35 mm from via center (inside 0.30 mm radius + 0.15 mm clearance = 0.45 mm).
    session
        .apply(
            crate::ADD_DRAWING,
            &json!({
                "layer": silk_front,
                "points": [pt(via_at.x_nm + 350_000, via_at.y_nm - 500_000), pt(via_at.x_nm + 350_000, via_at.y_nm + 500_000)],
                "closed": false,
                "stroke_nm": 100_000,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let has_silk_finding = |s: &Session| {
        view(s).check_design(Rules::default()).violations.iter().any(|v| v.kind == Kind::SilkscreenClearance && v.items.contains(&via_id.to_string()))
    };
    // Unspecified via_protection + no pad_stack mask -> tented -> no finding.
    assert!(!has_silk_finding(&session));

    // pad_stack front_mask open without via_protection -> flagged.
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_id],
                "pad_stack": {"front_mask": {"kind": "circle", "diameter_nm": 600_000}},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    assert!(has_silk_finding(&session), "pad_stack front_mask open must trigger silkscreen DRC");

    // via_protection open + pad_stack front_mask omitted -> no false finding.
    let board_id = session.project().unwrap().board_target().unwrap().board;
    session
        .apply(
            crate::board::via_protection::SET_VIA_PROTECTION,
            &json!({"board": board_id, "vias": [via_id], "protection": "open", "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_id],
                "pad_stack": {"front_mask": {"kind": "omitted"}},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    assert!(!has_silk_finding(&session), "pad_stack omitted front_mask must suppress false silkscreen DRC");

    // via_protection open + pad_stack omitted front copper -> no false finding.
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_id],
                "pad_stack": {"copper": [{"layer": {"side": "front"}, "feature": {"kind": "omitted"}}]},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    assert!(!has_silk_finding(&session), "omitted front copper must suppress false silkscreen DRC");

    // Custom enlarged front copper diameter (1.00 mm, r=0.50 mm) with via_protection open flags
    // a silkscreen stroke at +0.70 mm (gap 0.15 mm < default 0.25 mm clearance), while nominal
    // 0.60 mm (r=0.30 mm, gap 0.35 mm) clears it.
    let via2_at = pt(10_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via2_at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via2_id = view(&session).vias().iter().find(|v| v.at == via2_at).unwrap().id;
    session
        .apply(
            crate::board::via_protection::SET_VIA_PROTECTION,
            &json!({"board": board_id, "vias": [via2_id], "protection": "open", "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            crate::ADD_DRAWING,
            &json!({
                "layer": silk_front,
                "points": [pt(via2_at.x_nm + 700_000, via2_at.y_nm - 500_000), pt(via2_at.x_nm + 700_000, via2_at.y_nm + 500_000)],
                "closed": false,
                "stroke_nm": 100_000,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via2_name = via2_id.to_string();
    let has_via2_silk = |s: &Session| {
        view(s).check_design(Rules::default()).violations.iter().any(|v| v.kind == Kind::SilkscreenClearance && v.items.contains(&via2_name))
    };
    assert!(!has_via2_silk(&session), "nominal 0.60 mm open via clears stroke at +0.70 mm");
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via2_id],
                "pad_stack": {"copper": [{"layer": {"side": "front"}, "feature": {"kind": "circle", "diameter_nm": 1_000_000}}]},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    assert!(has_via2_silk(&session), "custom 1.00 mm front copper must trigger silkscreen DRC at +0.70 mm");
}

/// F2: IPC-D-356A via records respect `pad_stack` mask overrides and outer copper land overrides.
#[test]
fn test_netlist_via_records_use_resolved_pad_stack_mask_and_outer_copper() {
    let mut session = four_layer_fixture();
    let via_at = pt(20_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "pad_stack": {
                    "copper": [
                        {"layer": {"side": "front"}, "feature": {"kind": "omitted"}},
                        {"layer": {"side": "back"}, "feature": {"kind": "circle", "diameter_nm": 1_000_000}}
                    ],
                    "front_mask": {"kind": "omitted"},
                    "back_mask": {"kind": "circle", "diameter_nm": 1_000_000}
                },
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let board_id = session.project().unwrap().board_target().unwrap().board;
    let config = json!({
        "board": board_id,
        "name": "Kit",
        "file_stem": "kit",
        "units": "mm",
        "gerber_layers": [],
        "drill": true,
        "test_netlist": true,
    });
    let outputs = session.export_fabrication(&json!({"configuration": config})).unwrap();
    let netlist = outputs.iter().find(|o| o.name.ends_with("-Netlist.d356")).expect("test netlist present");
    let via_line = netlist.contents.lines().find(|line| line.starts_with("317") && line.contains("VIA")).expect("via record");
    // Front omitted, back present on 4-layer board -> Access::Back -> A04.
    assert!(via_line.contains("A04"), "expected back-only access A04 in {via_line}");
    // Front covered (1), back open (0) -> S1.
    assert!(via_line.contains(" S1"), "expected front-covered mask S1 in {via_line}");
    // Back land 1.00 mm = 394 units (0.0001 in) -> X0394Y0000.
    assert!(via_line.contains("X0394Y0000"), "expected 1.00 mm back land size X0394Y0000 in {via_line}");
}

/// F3: Capability DRC (`pcb.check_capability`) checks resolved per-layer via copper lands,
/// flagging sub-limit custom inner/unconnected_lands circles and ignoring removed inner layers.
#[test]
fn capability_drc_checks_resolved_via_copper_lands() {
    use crate::board::drc::capability::{Limit, Verdict};
    use crate::board::fabrication_profile::FabricationProfile;

    let mut session = four_layer_fixture();
    let via_at = pt(20_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_at,
                "via_diameter_nm": 800_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": {"kind": "circle", "diameter_nm": 450_000}},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_id = view(&session).vias()[0].id;
    let profile_doc = json!({
        "format": crate::board::fabrication_profile::CURRENT_FORMAT,
        "id": Uuid::from_u128(0x4f3),
        "revision": 1,
        "name": "Test Fab",
        "version_date": "2026-12-19",
        "provenance": {"document": "Synthetic capability table"},
        "units": {"length": "nm", "ratio": "1"},
        "constraints": {
            "holes": {"min_via_land_diameter_nm": 500_000},
            "via_capabilities": {
                "through": {
                    "supported": true,
                    "min_land_diameter_nm": 500_000,
                    "min_annular_ring_nm": 100_000
                }
            }
        }
    });
    let profile = FabricationProfile::decode(&serde_json::to_vec(&profile_doc).unwrap()).unwrap();
    let ring = |s: &Session| s.board_statistics(view(s).target).unwrap().smallest.annular_ring.value.unwrap().value_nm;
    assert_eq!(ring(&session), 75_000.);
    let report = view(&session).check_capability(&profile);
    let verdict = |limit: Limit| report.rows.iter().find(|r| r.limit == limit).unwrap().verdict.clone();
    assert!(matches!(verdict(Limit::ViaLand), Verdict::Failed { .. }), "sub-limit unconnected circle must fail ViaLand: {report:?}");
    assert!(matches!(verdict(Limit::ThroughLand), Verdict::Failed { .. }), "sub-limit unconnected circle must fail ThroughLand: {report:?}");
    assert!(
        matches!(verdict(Limit::ThroughRing), Verdict::Failed { .. }),
        "sub-limit unconnected circle ring (75um) must fail ThroughRing: {report:?}"
    );

    // Switching to remove drops the inner lands completely -> only 0.80 mm outer lands remain -> passes.
    session
        .apply(SET_VIA_PAD_STACK, &json!({"vias": [via_id], "pad_stack": {"unconnected_lands": "remove"}, "expected_revision": session.revision()}))
        .unwrap();
    assert_eq!(ring(&session), 250_000.);
    let report_remove = view(&session).check_capability(&profile);
    for limit in [Limit::ViaLand, Limit::ThroughLand, Limit::ThroughRing] {
        assert_eq!(
            report_remove.rows.iter().find(|r| r.limit == limit).unwrap().verdict,
            Verdict::Passed,
            "{limit:?} must pass with removed inner lands"
        );
    }
}

/// F4: `summarize_fill` counts stitching vias using the resolved per-layer copper diameter on
/// `zone.layer`, so an unassigned opposite-net `remove` via inside a foreign pour's reclaimed
/// annulus is not falsely counted as a stitching via.
#[test]
fn fill_inspect_stitching_vias_use_resolved_via_land_on_zone_layer() {
    let mut session = four_layer_fixture();
    let [front, _in1, in2, _back] = four_copper(&session);
    let pads: Vec<(String, String, usize, Point)> = view(&session)
        .footprints()
        .flat_map(|fp| {
            let id = fp.id.clone();
            fp.pads.into_iter().filter_map(move |p| p.net_membership.map(|m| (id.clone(), p.number.clone(), m, p.center)))
        })
        .collect();
    let pad_a = pads[0].clone();
    let pad_b = pads.iter().find(|p| p.2 != pad_a.2).unwrap().clone();
    let net_b_target = view(&session).net_class_target_for_copper(&format!("{}:{}", pad_b.0, pad_b.1)).unwrap().unwrap();

    // Place an unassigned via (no net_assignment) on Net A via a Front track, with `remove` on inner layers.
    let via_at = pt(20_000_000, 20_000_000);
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
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_a.3, pt(pad_a.3.x_nm, via_at.y_nm), via_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Add a Net B zone on In2 covering the via's location. With `remove`, the pour clears the
    // 0.15 mm barrel by 0.20 mm (to 0.35 mm radius), which is inside the nonexistent 0.40 mm nominal land.
    let zone_options =
        ZoneOptions { clearance_nm: Some(200_000), remove_unconnected_islands: false, min_island_area_nm2: 0, ..ZoneOptions::default() };
    session
        .apply(
            ADD_ZONE,
            &json!({
                "layers": [in2],
                "target": net_b_target,
                "points": [pt(15_000_000, 15_000_000), pt(24_000_000, 15_000_000), pt(24_000_000, 24_000_000), pt(15_000_000, 24_000_000)],
                "options": zone_options,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session.execute(REFILL_ZONES, &json!({})).unwrap();
    let fill = view(&session).fill_for_check().unwrap();
    let metrics = crate::board::fill::summarize_fill(view(&session), &fill).unwrap();
    assert_eq!(metrics.len(), 1);
    assert_eq!(metrics[0].stitching_vias, 0, "unassigned opposite-net remove via must not be counted as stitching");

    // Adding a Net B via inside the zone with a custom In2 land is counted accurately as 1 stitching via.
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": pt(18_000_000, 18_000_000),
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "target": net_b_target,
                "pad_stack": {"copper": [{"layer": {"side": "inner", "index": 2}, "feature": {"kind": "circle", "diameter_nm": 900_000}}]},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session.execute(REFILL_ZONES, &json!({})).unwrap();
    let fill2 = view(&session).fill_for_check().unwrap();
    let metrics2 = crate::board::fill::summarize_fill(view(&session), &fill2).unwrap();
    assert_eq!(metrics2[0].stitching_vias, 1, "same-net via with custom In2 land must be counted as stitching");
}

/// F5: `ratsnest_live_for_net` uses resolved per-layer via conductive groups so a live route
/// preview on a layer with an omitted via land does not falsely merge the airwire before commit,
/// while an enlarged per-layer via land does merge the airwire.
#[test]
fn ratsnest_live_uses_resolved_per_layer_via_lands() {
    let mut session = four_layer_fixture();
    let [front, _in1, in2, _back] = four_copper(&session);
    let net_line = view(&session).ratsnest().unwrap().lines[0].clone();
    let net = net_line.net;
    let initial_count = view(&session).ratsnest().unwrap().lines.iter().filter(|l| l.net == net).count();
    let via_from_at = pt(net_line.from.position.x_nm, 18_000_000);
    let via_to_at = pt(net_line.to.position.x_nm, 18_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_from_at,
                "via_diameter_nm": 800_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"unconnected_lands": "remove"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_from_id = view(&session).vias()[0].id;
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_to_at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // Connect via_from straight down from net_line.from and via_to straight down from net_line.to.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [net_line.from.position, via_from_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [net_line.to.position, via_to_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let board = view(&session);
    let copper = board.copper().unwrap();
    let before_count = board.ratsnest().unwrap().lines.iter().filter(|l| l.net == net).count();
    assert_eq!(before_count, initial_count, "vertical Front stubs must not connect the two endpoints");
    // Preview a track on In2 from via_to stopping 0.35 mm from via_from center (inside 0.40 mm
    // nominal radius, outside 0.15 mm barrel + 0.05 mm track half-width = 0.20 mm).
    let dir = (via_to_at.x_nm - via_from_at.x_nm).signum();
    let stop = pt(via_from_at.x_nm + dir * 350_000, via_from_at.y_nm);
    let preview = crate::board::ratsnest::RoutePreview {
        segments: vec![(in2, via_to_at, stop, 100_000)],
        arcs: Vec::new(),
        vias: Vec::new(),
        tip: stop,
        tip_layer: Some(in2),
    };
    let live_removed = board.ratsnest_live_for_net(&copper, net, &preview).unwrap();
    assert_eq!(live_removed.len(), before_count, "live preview on removed In2 annulus must not falsely merge airwire");

    // Enlarge via_from's In2 land to 1.20 mm (r=0.60 mm > 0.35 mm): the same preview now merges it.
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_from_id],
                "pad_stack": {"copper": [{"layer": {"side": "inner", "index": 2}, "feature": {"kind": "circle", "diameter_nm": 1_200_000}}]},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let board2 = view(&session);
    let copper2 = board2.copper().unwrap();
    let live_enlarged = board2.ratsnest_live_for_net(&copper2, net, &preview).unwrap();
    assert_eq!(live_enlarged.len(), before_count - 1, "live preview hitting enlarged In2 land must merge airwire");
}

/// F6: `pcb.inspect_via_contacts` explicitly refuses vias with layer-specific pad stacks rather
/// than silently returning a wrong contact result using nominal `via.diameter_nm`.
#[test]
fn profile_via_contacts_refuses_layer_specific_via_pad_stack() {
    let mut session = four_layer_fixture();
    let target = session.project().unwrap().board_target().unwrap();
    let via_at = pt(20_000_000, 20_000_000);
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
    let via_id = view(&session).vias()[0].id;
    let reply = session.inspect_via_contacts(&json!({"board": target.board, "vias": [via_id]})).unwrap();
    let row = &reply["vias"][0];
    assert_eq!(row["connected_to_pad"], Value::Null);
    assert!(
        row["geometry_error"].as_str().unwrap_or("").contains("layer-specific plated lands"),
        "expected explicit refusal for layer-specific via pad stack: {row}"
    );
}

/// F7: `pcb.census` includes `via.pad_stack` in `digests.vias` so `pcb.set_via_pad_stack`
/// changes the digest while keeping counts unchanged.
#[test]
fn census_via_digest_changes_on_set_via_pad_stack() {
    let mut session = four_layer_fixture();
    let target = session.project().unwrap().board_target().unwrap();
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": pt(20_000_000, 20_000_000),
                "via_diameter_nm": 800_000,
                "via_drill_nm": 300_000,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_id = view(&session).vias()[0].id;
    let before = session.snapshot_census(target).unwrap();
    session
        .apply(SET_VIA_PAD_STACK, &json!({"vias": [via_id], "pad_stack": {"unconnected_lands": "remove"}, "expected_revision": session.revision()}))
        .unwrap();
    let after = session.snapshot_census(target).unwrap();
    assert_eq!(after.census.by_kind, before.census.by_kind);
    assert_ne!(after.census.digests.vias, before.census.digests.vias, "set_via_pad_stack must alter digests.vias");
}

/// F8: `pcb.choose_test_points` uses resolved `via_solder_mask_diameter_nm` and outer copper land
/// diameter for via candidates.
#[test]
fn choose_test_points_uses_resolved_via_mask_and_outer_copper() {
    let mut session = four_layer_fixture();
    let [front, ..] = four_copper(&session);
    let target = session.project().unwrap().board_target().unwrap();
    let net_line = view(&session).ratsnest().unwrap().lines[0].clone();
    let via_at = pt(20_000_000, 20_000_000);
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_at,
                "via_diameter_nm": 1_000_000,
                "via_drill_nm": 300_000,
                "pad_stack": {"back_mask": {"kind": "circle", "diameter_nm": 1_000_000}},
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
                "points": [net_line.from.position, pt(net_line.from.position.x_nm, via_at.y_nm), via_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let query = |s: &mut Session| {
        s.execute(
            crate::board::test_points::choose::CHOOSE_TEST_POINTS,
            &json!({
                "board": target.board,
                "side": "bottom",
                "purpose": "fabrication",
                "spacing_nm": 100_000,
                "land_nm": 100_000,
                "dry_run": true,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap()
    };
    let has_via = |reply: &Value| {
        reply["test_points"]["added"].as_array().is_some_and(|arr| arr.iter().any(|c| c["target"] == json!({"kind": "via", "via": via_id})))
    };

    // Opened via pad_stack.back_mask without via_protection -> chosen as bottom test point.
    let chosen = query(&mut session);
    assert!(has_via(&chosen), "via opened by pad_stack.back_mask must be selectable: {chosen}");

    let set_opening = |s: &mut Session, diameter_nm: i64| {
        s.apply(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_id], "pad_stack": {"back_mask": {"kind": "circle", "diameter_nm": diameter_nm}},
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    };
    for diameter in [200_000, 300_000, 400_000] {
        set_opening(&mut session, diameter);
        assert_eq!(has_via(&query(&mut session)), diameter > 300_000, "aperture {diameter}");
    }

    // via_protection open + pad_stack.back_mask omitted -> covered -> not chosen.
    session
        .apply(
            crate::board::via_protection::SET_VIA_PROTECTION,
            &json!({"board": target.board, "vias": [via_id], "protection": "open", "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({"vias": [via_id], "pad_stack": {"back_mask": {"kind": "omitted"}}, "expected_revision": session.revision()}),
        )
        .unwrap();
    let covered = query(&mut session);
    assert!(!has_via(&covered), "via with omitted back_mask must not be chosen: {covered}");

    // via_protection open + pad_stack omitted back copper -> no outer copper to probe -> not chosen.
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_id],
                "pad_stack": {"copper": [{"layer": {"side": "back"}, "feature": {"kind": "omitted"}}]},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let no_copper = query(&mut session);
    assert!(!has_via(&no_copper), "via with omitted back copper must not be chosen: {no_copper}");

    set_opening(&mut session, 400_000);
    session
        .apply(
            crate::SET_TEST_POINT,
            &json!({
                "board": target.board, "target": {"kind": "via", "via": via_id}, "purpose": "fabrication",
                "sides": "bottom", "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    assert_eq!(query(&mut session)["test_points"]["kept"], 1);
    for diameter in [300_000, 200_000] {
        set_opening(&mut session, diameter);
        assert_eq!(query(&mut session)["test_points"]["kept"], 0, "aperture {diameter}");
    }
}

/// F1 regression: custom `unconnected_lands` fallbacks must fit within the normal copper land on
/// every applicable inner layer (both default land and inner overrides) for vias and plated pads,
/// so connecting copper can never shrink a land and leave a `remove` neighbor falsely retained.
#[test]
fn custom_unconnected_lands_must_fit_within_normal_inner_lands() {
    let mut session = four_layer_fixture();
    let [front, in1, in2, _back] = four_copper(&session);
    let pad_a_center = view(&session).footprints().flat_map(|fp| fp.pads).find(|p| p.net.is_some()).unwrap().center;
    let v1_at = pt(20_000_000, 20_000_000);
    let v2_at = pt(20_700_000, 20_000_000);
    add_via(&mut session, v1_at, Some(json!({"unconnected_lands": "remove"})));
    let v1_id = view(&session).vias()[0].id;

    // Adding v2 (0.60 mm nominal) with a 1.00 mm unconnected fallback is refused atomically.
    let rev_before = session.revision();
    assert!(
        session
            .apply(
                ADD_VIA,
                &json!({
                    "at": v2_at,
                    "via_diameter_nm": 600_000,
                    "via_drill_nm": 300_000,
                    "pad_stack": {"unconnected_lands": {"kind": "circle", "diameter_nm": 1_000_000}},
                    "expected_revision": rev_before,
                }),
            )
            .is_err()
    );
    assert_eq!(session.revision(), rev_before);
    assert_eq!(view(&session).vias().len(), 1);

    // Add v2 as a normal 0.60 mm via, then verify SET_VIA_PAD_STACK refuses both a fallback larger
    // than nominal (1.00 mm > 0.60 mm) and one larger than an inner override (0.55 mm > 0.50 mm).
    add_via(&mut session, v2_at, None);
    let v2_id = view(&session).vias().iter().find(|v| v.id != v1_id).unwrap().id;
    let rev_v2 = session.revision();
    for bad_stack in [
        json!({"unconnected_lands": {"kind": "circle", "diameter_nm": 1_000_000}}),
        json!({
            "copper": [{"layer": {"side": "inner", "index": 1}, "feature": {"kind": "circle", "diameter_nm": 500_000}}],
            "unconnected_lands": {"kind": "circle", "diameter_nm": 550_000},
        }),
    ] {
        assert!(
            session.apply(SET_VIA_PAD_STACK, &json!({"vias": [v2_id], "pad_stack": bad_stack, "expected_revision": rev_v2})).is_err(),
            "expected refusal for {bad_stack}"
        );
        assert_eq!(session.revision(), rev_v2);
    }

    // Valid contained fallback (0.45 mm <= 0.60 mm) succeeds; shrinking nominal diameter below it
    // via SET_VIA_SIZE is refused atomically.
    session
        .apply(
            SET_VIA_PAD_STACK,
            &json!({"vias": [v2_id], "pad_stack": {"unconnected_lands": {"kind": "circle", "diameter_nm": 450_000}}, "expected_revision": rev_v2}),
        )
        .unwrap();
    let rev_valid = session.revision();
    assert!(
        session
            .apply(SET_VIA_SIZE, &json!({"vias": [v2_id], "via_diameter_nm": 400_000, "via_drill_nm": 300_000, "expected_revision": rev_valid}),)
            .is_err()
    );
    assert_eq!(session.revision(), rev_valid);

    // With the valid contained fallback and a far-side In1 track into v2 (0.70 mm spacing, 0.30 mm
    // radii -> 0.10 mm gap), v1 stays unconnected/none on In1 and only v2 flashes on In1, matching
    // resumable resolution step-for-step.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front,
                "width_nm": 200_000,
                "points": [pad_a_center, pt(pad_a_center.x_nm, v1_at.y_nm), v1_at, v2_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": in1,
                "width_nm": 200_000,
                "points": [pt(22_500_000, 20_000_000), v2_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let board = view(&session);
    let inspected = board.inspect_vias();
    let find_via = |id: Uuid| inspected.iter().find(|v| v["id"] == id.to_string()).unwrap();
    assert_eq!(layer_entry(find_via(v1_id), in1)["connected"], json!(false));
    assert_eq!(layer_entry(find_via(v1_id), in1)["state"], "none");
    assert_eq!(layer_entry(find_via(v2_id), in1)["connected"], json!(true));
    assert_eq!(layer_entry(find_via(v2_id), in1)["land"], json!({"shape": "circle", "diameter_nm": 600_000}));
    assert_eq!(layer_entry(find_via(v1_id), in2)["state"], "none");
    assert_eq!(layer_entry(find_via(v2_id), in2)["land"], json!({"shape": "circle", "diameter_nm": 450_000}));
    let files = board.fabrication_outputs().unwrap();
    let flashes = |layer: &str| files.iter().find(|f| f.contents.contains(layer)).unwrap().contents.matches("D03*").count();
    assert_eq!(flashes("Copper,L2,Inr"), 1, "only v2 must flash on In1");
    let order = board.copper_order();
    let synchronous = super::inner_lands::InnerLandResolution::for_board(board);
    let mut work = super::inner_lands::Work::new(board, board.filled_zones().and_then(Result::ok));
    while !work.step(board, 1) {}
    let resumed = work.publish(board);
    for via in board.vias() {
        assert_eq!(resumed.via_layers(via, &order), synchronous.via_layers(via, &order));
    }

    // Plated through-hole pad: custom unconnected_lands shape extending outside default land or an
    // inner copper override is refused by RectPad::valid and SET_PAD_PROPERTIES.
    let mut pad_session = super::tests::route_edit_fixture();
    let fp_id = view(&pad_session).footprints().next().unwrap().id;
    let mut base_pad = view(&pad_session).pad_properties(&fp_id, "1").unwrap().effective.clone();
    base_pad.opposite_copper = None;
    base_pad.process = None;
    base_pad.rotation = 0;
    base_pad.width_nm = 1_200_000;
    base_pad.height_nm = 1_200_000;
    base_pad.shape = PadShape::Circle;
    base_pad.corner_radius_nm = 0;
    base_pad.drill_nm = Some(600_000);

    let oversize_default = RectPad {
        pad_stack: Some(Box::new(PadStack {
            unconnected_inner: Some(UnconnectedInner::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 1_400_000, height_nm: 1_400_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                    offset: pt(0, 0),
                },
            }),
            ..PadStack::default()
        })),
        ..base_pad.clone()
    };
    assert!(!oversize_default.valid(), "unconnected pad shape larger than default land must be rejected");
    assert!(
        pad_session
            .apply(
                SET_PAD_PROPERTIES,
                &json!({"footprint": fp_id, "pad": "1", "properties": oversize_default, "expected_revision": pad_session.revision()})
            )
            .is_err()
    );

    // Width alone is insufficient. A 1 mm square's corners extend beyond a 1.2 mm circle,
    // as does a 1 mm circle offset 0.15 mm, despite both enclosing the 0.6 mm drill.
    for (shape, offset, valid) in
        [(PadShape::Rectangle, pt(0, 0), false), (PadShape::Circle, pt(150_000, 0), false), (PadShape::Circle, pt(50_000, 0), true)]
    {
        let geometry = LandGeometry { width_nm: 1_000_000, height_nm: 1_000_000, rotation: 0, shape, corner_radius_nm: 0 };
        let land = OffsetLand { geometry, offset };
        let stack = PadStack { unconnected_inner: Some(UnconnectedInner::Shape { land }), ..PadStack::default() };
        let candidate = RectPad { pad_stack: Some(Box::new(stack)), ..base_pad.clone() };
        assert_eq!(candidate.valid(), valid, "{candidate:?}");
    }

    let oversize_inner = RectPad {
        pad_stack: Some(Box::new(PadStack {
            copper: vec![CopperOverride {
                layer: CopperSelector::Inner { index: 1 },
                feature: LayerFeature::Shape {
                    land: OffsetLand {
                        geometry: LandGeometry { width_nm: 900_000, height_nm: 900_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                        offset: pt(0, 0),
                    },
                },
            }],
            unconnected_inner: Some(UnconnectedInner::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 1_000_000, height_nm: 1_000_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                    offset: pt(0, 0),
                },
            }),
            ..PadStack::default()
        })),
        ..base_pad
    };
    assert!(!oversize_inner.valid(), "unconnected pad shape larger than inner override must be rejected");
    assert!(
        pad_session
            .apply(
                SET_PAD_PROPERTIES,
                &json!({"footprint": fp_id, "pad": "1", "properties": oversize_inner, "expected_revision": pad_session.revision()})
            )
            .is_err()
    );
}

/// F1 regression: an unassigned 1.60 mm via (0.30 mm drill) and an unassigned 0.20 mm In1 track
/// ending 0.65 mm radially from its center (overlapping the 0.80 mm land radius while staying
/// 0.40 mm clear of the 0.15 mm barrel) preserve and restore the In1 land in both edit orders,
/// keeping actual connectivity, DRC and Gerber in agreement.
#[test]
fn netless_annulus_only_endpoint_preserves_and_restores_land_for_both_edit_orders() {
    use crate::board::track::{CopperItems, islands_with_arcs, lands};

    let via_at = pt(20_000_000, 20_000_000);
    let stub_start = pt(via_at.x_nm + 3_000_000, via_at.y_nm);
    let stub_end = pt(via_at.x_nm + 650_000, via_at.y_nm);

    let assert_connected_in1 = |session: &Session, via_uuid: Uuid, in1: Uuid, in2: Uuid, label: &str| {
        let board = view(session);
        let inspected = board.inspect_vias();
        let entry = inspected.iter().find(|v| v["id"] == via_uuid.to_string()).unwrap();
        assert_eq!(layer_entry(entry, in1)["connected"], json!(true), "{label}: In1 must be connected");
        assert_eq!(layer_entry(entry, in1)["state"], "land", "{label}: In1 must keep/restore land");
        assert_eq!(
            layer_entry(entry, in1)["land"],
            json!({"shape": "circle", "diameter_nm": 1_600_000}),
            "{label}: In1 land diameter must be 1.60 mm"
        );
        assert_eq!(layer_entry(entry, in2)["connected"], json!(false), "{label}: In2 must stay unconnected");
        assert_eq!(layer_entry(entry, in2)["state"], "none", "{label}: In2 must drop land");

        let order = board.copper_order();
        let pad_lands = lands(board);
        let via_groups = board.resolve_via_conductive_groups_if_dynamic();
        let items = CopperItems {
            lands: &pad_lands,
            tracks: board.tracks(),
            vias: board.vias(),
            arcs: board.arc_tracks(),
            copper_order: &order,
            via_groups: via_groups.as_deref(),
        };
        let (_copper, members) = islands_with_arcs(items).unwrap();
        let track_node = pad_lands.len();
        let via_node = pad_lands.len() + board.tracks().len();
        assert!(
            members.iter().any(|island| island.contains(&track_node) && island.contains(&via_node)),
            "{label}: In1 track and via must belong to the same electrical island"
        );

        let drc = board.check_design(Rules::default());
        let via_str = via_uuid.to_string();
        assert!(
            !drc.violations.iter().any(|v| v.items.iter().any(|item| item == &via_str)),
            "{label}: DRC must not flag the connected netless via: {:?}",
            drc.violations
        );

        let files = board.fabrication_outputs().unwrap();
        let in1_gerber = &files.iter().find(|f| f.contents.contains("Copper,L2,Inr")).unwrap().contents;
        let in2_gerber = &files.iter().find(|f| f.contents.contains("Copper,L3,Inr")).unwrap().contents;
        assert!(in1_gerber.contains("ViaPad"), "{label}: In1 Gerber must flash the 1.60 mm land");
        assert!(!in2_gerber.contains("ViaPad"), "{label}: In2 Gerber must not flash a removed via land");
    };

    // Order 1: track routed BEFORE setting unconnected_lands = "remove".
    {
        let mut session = four_layer_fixture();
        let [_front, in1, in2, _back] = four_copper(&session);
        session
            .apply(
                ADD_VIA,
                &json!({
                    "at": via_at,
                    "via_diameter_nm": 1_600_000,
                    "via_drill_nm": 300_000,
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        let via_uuid = view(&session).vias()[0].id;
        session
            .apply(
                ADD_TRACKS,
                &json!({
                    "layer": in1,
                    "width_nm": 200_000,
                    "points": [stub_start, stub_end],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        session
            .apply(
                SET_VIA_PAD_STACK,
                &json!({
                    "vias": [via_uuid],
                    "unconnected_lands": "remove",
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        assert_connected_in1(&session, via_uuid, in1, in2, "order 1 (track before remove)");
    }

    // Order 2: track routed AFTER setting unconnected_lands = "remove".
    {
        let mut session = four_layer_fixture();
        let [_front, in1, in2, _back] = four_copper(&session);
        session
            .apply(
                ADD_VIA,
                &json!({
                    "at": via_at,
                    "via_diameter_nm": 1_600_000,
                    "via_drill_nm": 300_000,
                    "pad_stack": {"unconnected_lands": "remove"},
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        let via_uuid = view(&session).vias()[0].id;
        let before = view(&session);
        let inspected = before.inspect_vias();
        let entry = inspected.iter().find(|v| v["id"] == via_uuid.to_string()).unwrap();
        assert_eq!(layer_entry(entry, in1)["state"], "none");
        assert_eq!(layer_entry(entry, in2)["state"], "none");

        session
            .apply(
                ADD_TRACKS,
                &json!({
                    "layer": in1,
                    "width_nm": 200_000,
                    "points": [stub_start, stub_end],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        assert_connected_in1(&session, via_uuid, in1, in2, "order 2 (track after remove)");
    }

    // Existing mid-segment netless pass-through contact on In2 before switching to "remove" must be
    // refused by the via lost-contact guard rather than silently disconnecting existing copper.
    {
        let mut session = four_layer_fixture();
        let [_front, _in1, in2, _back] = four_copper(&session);
        session
            .apply(
                ADD_VIA,
                &json!({
                    "at": via_at,
                    "via_diameter_nm": 1_600_000,
                    "via_drill_nm": 300_000,
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        let via_uuid = view(&session).vias()[0].id;
        let y_mid = via_at.y_nm + 650_000;
        session
            .apply(
                ADD_TRACKS,
                &json!({
                    "layer": in2,
                    "width_nm": 200_000,
                    "points": [pt(via_at.x_nm - 3_000_000, y_mid), pt(via_at.x_nm + 3_000_000, y_mid)],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        let rev = session.revision();
        let bytes = save_board(&session).0;
        let omitted = json!({"layer": {"side": "inner", "index": 2}, "feature": {"kind": "omitted"}});
        for mut params in [
            json!({"unconnected_lands": "remove"}),
            json!({"pad_stack": {"unconnected_lands": "remove"}}),
            json!({"pad_stack": {"copper": [omitted]}}),
        ] {
            params["vias"] = json!([via_uuid]);
            params["expected_revision"] = json!(rev);
            let err = session.apply(SET_VIA_PAD_STACK, &params).unwrap_err();
            assert!(err.to_string().contains("disconnect existing copper"), "{params}: {err}");
            assert_eq!(session.revision(), rev);
            assert_eq!(save_board(&session).0, bytes);
        }
        session.apply("edit.undo", &Value::Null).unwrap();
        assert!(view(&session).tracks().is_empty());
        session.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(save_board(&session).0, bytes);
    }
}

/// F2 regression: `pcb.set_via_pad_stack` with valid vias and `expected_revision` but neither
/// `pad_stack` nor `unconnected_lands` must fail without altering saved bytes, revision, authored
/// pad stack or Undo history; explicit `pad_stack: null` still clears the stack as documented.
#[test]
fn set_via_pad_stack_rejects_missing_operation_without_clearing_custom_via() {
    let mut session = four_layer_fixture();
    let via_at = pt(20_000_000, 20_000_000);
    let custom_stack = json!({
        "copper": [
            {"layer": {"side": "inner", "index": 1}, "feature": {"kind": "circle", "diameter_nm": 900_000}}
        ],
        "front_mask": {"kind": "circle", "diameter_nm": 1_100_000},
        "unconnected_lands": "remove",
    });
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_at,
                "via_diameter_nm": 1_000_000,
                "via_drill_nm": 300_000,
                "pad_stack": custom_stack,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_uuid = view(&session).vias()[0].id;
    let before_rev = session.revision();
    let before_bytes = save_board(&session).0;
    let before_stack = view(&session).vias()[0].pad_stack.clone();
    assert!(before_stack.is_some());

    // Missing both operation keys must fail with zero mutation.
    for bad in [
        json!({"vias": [via_uuid], "expected_revision": before_rev}),
        json!({"vias": [via_uuid], "unconnected_lands": "keep", "pad_stack": null, "expected_revision": before_rev}),
        json!({"vias": [via_uuid], "unconnected_lands": null, "expected_revision": before_rev}),
    ] {
        assert!(session.apply(SET_VIA_PAD_STACK, &bad).is_err(), "expected refusal for {bad}");
        assert_eq!(session.revision(), before_rev);
        assert_eq!(save_board(&session).0, before_bytes);
        assert_eq!(view(&session).vias()[0].pad_stack, before_stack);
    }

    // Undo history must remain untouched: one Undo reverses the ADD_VIA, one Redo restores it.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(view(&session).vias().is_empty());
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(view(&session).vias()[0].pad_stack, before_stack);
    assert_eq!(save_board(&session).0, before_bytes);

    // Explicit `pad_stack: null` clears the custom stack as documented.
    session.apply(SET_VIA_PAD_STACK, &json!({"vias": [via_uuid], "pad_stack": null, "expected_revision": session.revision()})).unwrap();
    assert!(view(&session).vias()[0].pad_stack.is_none());
}

/// F1 regression: returning a pinned format-27 plated pad (with inherited process/finished_hole
/// and authored inner-layer geometry) through keep -> remove -> keep and remove -> keep -> remove
/// (alone and mixed with vias) normalizes inherited fields, removes redundant overrides, preserves
/// real layer geometry, survives save/reopen, and undoes atomically in one Undo step.
#[test]
fn pinned_format_27_pad_round_trip_keep_remove_and_mixed_selection() {
    use crate::board::{
        definition::{basic_components, read_saved, write_saved},
        finished_hole::{FinishedHole, Tolerance},
        pad_process::Process,
    };
    use crate::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR};

    let mut definition = basic_components("header-1x02-254").unwrap().as_ref().clone();
    definition.library = "original-padstack".into();
    definition.id = "pinned-unconn-27".into();
    definition.revision = 1;
    definition.format = UNCONNECTED_INNER_FOOTPRINT_FORMAT.into();

    let inherited_process = Process { clearance_nm: Some(250_000), ..Process::default() };
    let inherited_hole = FinishedHole { tolerance: Some(Tolerance { plus_nm: 50_000, minus_nm: 50_000 }), press_fit: false };
    let in1_pad1 = LandGeometry { width_nm: 1_400_000, height_nm: 1_400_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };
    let in1_pad2 = LandGeometry { width_nm: 1_300_000, height_nm: 1_300_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };

    for (idx, (policy, in1_geom)) in [(UnconnectedInner::Same, in1_pad1), (UnconnectedInner::None, in1_pad2)].into_iter().enumerate() {
        let pad = &mut definition.pads[idx];
        pad.shape = PadShape::Circle;
        pad.width_nm = 1_600_000;
        pad.height_nm = 1_600_000;
        pad.rotation = 0;
        pad.corner_radius_nm = 0;
        pad.drill_nm = Some(800_000);
        pad.opposite_copper = None;
        pad.process = Some(inherited_process);
        pad.finished_hole = Some(inherited_hole);
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride {
                layer: CopperSelector::Inner { index: 1 },
                feature: LayerFeature::Shape { land: OffsetLand { geometry: in1_geom, offset: pt(0, 0) } },
            }],
            unconnected_inner: Some(policy),
            ..PadStack::default()
        }));
    }
    definition.validate().unwrap();
    let file = write_saved(&definition).unwrap();
    assert_eq!(read_saved(&file).unwrap().as_ref(), &definition);

    let manifest = json!({
        "format": crate::library::LIBRARY_FORMAT,
        "id": definition.library,
        "name": "Original pinned format-27",
        "license": definition.license,
    });
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.execute(
        "library.load_source",
        &json!({
            "source": "pinned-f27-fixture",
            "documents": {
                "library.json": manifest.to_string(),
                "footprints/pinned-unconn-27.json": String::from_utf8(file).unwrap(),
            }
        }),
    )
    .unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": s.revision()})).unwrap();
    s.apply(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let component = s.project().unwrap().components().next().unwrap().id();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": definition.library,
            "definition": definition.id,
            "definition_revision": 1,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component": component, "x_nm": 10_000_000, "y_nm": 10_000_000, "expected_revision": s.revision()}))
        .unwrap();
    outline(&mut s);

    let [_, in1, in2, _] = four_copper(&s);
    let fp = view(&s).footprints().next().unwrap().id;
    let via_stack = json!({"copper": [{"layer": {"side": "inner", "index": 1}, "feature": {"kind": "circle", "diameter_nm": 740_000}}]});
    add_via(&mut s, pt(30_000_000, 30_000_000), Some(via_stack));
    let via = view(&s).vias()[0].id;

    let pad_in1_diam = |sess: &Session, pad_num: &str| {
        view(sess)
            .footprints()
            .find(|f| f.id == fp)
            .unwrap()
            .pads
            .into_iter()
            .find(|p| p.number == pad_num)
            .unwrap()
            .copper_land_on(in1)
            .map(|land| land.size_nm.0)
    };
    let assert_reopen_matches = |sess: &Session| {
        let saved = save_board(sess).0;
        let reopened = decode_documents(&saved).unwrap();
        assert_eq!(encode_documents(reopened).unwrap(), saved);
    };

    // Sequence A: pinned keep (pad 1) -> remove -> keep, alone.
    assert_eq!(pad_in1_diam(&s, "1"), Some(1_400_000));
    assert!(!view(&s).pad_properties(&fp, "1").unwrap().overridden);
    let before_a = save_board(&s).0;
    let preview_a_rm = s
        .execute(
            SET_VIA_PAD_STACK,
            &json!({"pads": [{"footprint": fp, "pad": "1"}], "unconnected_lands": "remove", "dry_run": true, "expected_revision": s.revision()}),
        )
        .unwrap();
    assert_eq!(preview_a_rm["land_changes"], json!([{"layer": in1, "removed": 1, "restored": 0}, {"layer": in2, "removed": 1, "restored": 0}]));
    assert_eq!(save_board(&s).0, before_a, "dry_run must not mutate saved bytes");

    let apply_a_rm = s
        .execute(
            SET_VIA_PAD_STACK,
            &json!({"pads": [{"footprint": fp, "pad": "1"}], "unconnected_lands": "remove", "expected_revision": s.revision()}),
        )
        .unwrap();
    assert_eq!(apply_a_rm["land_changes"], preview_a_rm["land_changes"]);
    assert_eq!(pad_in1_diam(&s, "1"), None);
    assert!(view(&s).pad_properties(&fp, "1").unwrap().overridden);
    assert_reopen_matches(&s);

    let preview_a_keep = s
        .execute(
            SET_VIA_PAD_STACK,
            &json!({"pads": [{"footprint": fp, "pad": "1"}], "unconnected_lands": "keep", "dry_run": true, "expected_revision": s.revision()}),
        )
        .unwrap();
    assert_eq!(preview_a_keep["land_changes"], json!([{"layer": in1, "removed": 0, "restored": 1}, {"layer": in2, "removed": 0, "restored": 1}]));

    let apply_a_keep = s
        .execute(SET_VIA_PAD_STACK, &json!({"pads": [{"footprint": fp, "pad": "1"}], "unconnected_lands": "keep", "expected_revision": s.revision()}))
        .unwrap();
    assert_eq!(apply_a_keep["land_changes"], preview_a_keep["land_changes"]);
    assert!(!view(&s).pad_properties(&fp, "1").unwrap().overridden, "returning to normalized pinned default must drop redundant override");
    assert_eq!(pad_in1_diam(&s, "1"), Some(1_400_000), "pinned In1 layer geometry must be preserved");
    assert_reopen_matches(&s);

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(pad_in1_diam(&s, "1"), None, "one Undo must return pad 1 to remove");
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(pad_in1_diam(&s, "1"), Some(1_400_000));
    assert!(!view(&s).pad_properties(&fp, "1").unwrap().overridden);

    // Sequence B: pinned remove (pad 2) -> keep -> remove, alone.
    assert_eq!(pad_in1_diam(&s, "2"), None);
    assert!(!view(&s).pad_properties(&fp, "2").unwrap().overridden);
    let preview_b_keep = s
        .execute(
            SET_VIA_PAD_STACK,
            &json!({"pads": [{"footprint": fp, "pad": "2"}], "unconnected_lands": "keep", "dry_run": true, "expected_revision": s.revision()}),
        )
        .unwrap();
    assert_eq!(preview_b_keep["land_changes"], json!([{"layer": in1, "removed": 0, "restored": 1}, {"layer": in2, "removed": 0, "restored": 1}]));

    s.execute(SET_VIA_PAD_STACK, &json!({"pads": [{"footprint": fp, "pad": "2"}], "unconnected_lands": "keep", "expected_revision": s.revision()}))
        .unwrap();
    assert_eq!(pad_in1_diam(&s, "2"), Some(1_300_000), "restoring pinned-remove pad to keep must preserve authored In1 geometry");
    assert!(view(&s).pad_properties(&fp, "2").unwrap().overridden);
    assert_reopen_matches(&s);

    let preview_b_rm = s
        .execute(
            SET_VIA_PAD_STACK,
            &json!({"pads": [{"footprint": fp, "pad": "2"}], "unconnected_lands": "remove", "dry_run": true, "expected_revision": s.revision()}),
        )
        .unwrap();
    assert_eq!(preview_b_rm["land_changes"], json!([{"layer": in1, "removed": 1, "restored": 0}, {"layer": in2, "removed": 1, "restored": 0}]));

    s.execute(SET_VIA_PAD_STACK, &json!({"pads": [{"footprint": fp, "pad": "2"}], "unconnected_lands": "remove", "expected_revision": s.revision()}))
        .unwrap();
    assert!(!view(&s).pad_properties(&fp, "2").unwrap().overridden, "returning pinned-remove pad to remove must drop redundant override");
    assert_eq!(pad_in1_diam(&s, "2"), None);
    assert_reopen_matches(&s);

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(pad_in1_diam(&s, "2"), Some(1_300_000));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(pad_in1_diam(&s, "2"), None);

    // Sequence C: mixed selection (via + pinned keep pad 1) through remove -> keep, save/reopen and one Undo.
    let mixed_rm_preview = s
        .execute(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via],
                "pads": [{"footprint": fp, "pad": "1"}],
                "unconnected_lands": "remove",
                "dry_run": true,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    assert_eq!(mixed_rm_preview["land_changes"], json!([{"layer": in1, "removed": 2, "restored": 0}, {"layer": in2, "removed": 2, "restored": 0}]));

    s.execute(
        SET_VIA_PAD_STACK,
        &json!({"vias": [via], "pads": [{"footprint": fp, "pad": "1"}], "unconnected_lands": "remove", "expected_revision": s.revision()}),
    )
    .unwrap();
    assert_eq!(pad_in1_diam(&s, "1"), None);
    assert_eq!(view(&s).resolve_all_via_copper_diameters_on(in1)[&via], None);
    assert_reopen_matches(&s);

    let mixed_keep_preview = s
        .execute(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via],
                "pads": [{"footprint": fp, "pad": "1"}],
                "unconnected_lands": "keep",
                "dry_run": true,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    assert_eq!(mixed_keep_preview["land_changes"], json!([{"layer": in1, "removed": 0, "restored": 2}, {"layer": in2, "removed": 0, "restored": 2}]));

    s.execute(
        SET_VIA_PAD_STACK,
        &json!({"vias": [via], "pads": [{"footprint": fp, "pad": "1"}], "unconnected_lands": "keep", "expected_revision": s.revision()}),
    )
    .unwrap();
    assert!(!view(&s).pad_properties(&fp, "1").unwrap().overridden);
    assert_eq!(pad_in1_diam(&s, "1"), Some(1_400_000));
    assert_eq!(view(&s).resolve_all_via_copper_diameters_on(in1)[&via], Some(740_000));
    assert_reopen_matches(&s);

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(pad_in1_diam(&s, "1"), None);
    assert_eq!(view(&s).resolve_all_via_copper_diameters_on(in1)[&via], None);

    // Sequence D: real board-local layer override is retained when switching remove -> keep.
    s.apply("edit.undo", &Value::Null).unwrap();
    let mut custom_pad = view(&s).pad_properties(&fp, "1").unwrap().effective.clone();
    custom_pad.process = None;
    custom_pad.finished_hole = None;
    custom_pad.pad_stack.as_mut().unwrap().copper.push(CopperOverride {
        layer: CopperSelector::Inner { index: 2 },
        feature: LayerFeature::Shape {
            land: OffsetLand {
                geometry: LandGeometry { width_nm: 1_200_000, height_nm: 1_200_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                offset: pt(0, 0),
            },
        },
    });
    s.apply(SET_PAD_PROPERTIES, &json!({"footprint": fp, "pad": "1", "properties": custom_pad, "expected_revision": s.revision()})).unwrap();
    s.execute(SET_VIA_PAD_STACK, &json!({"pads": [{"footprint": fp, "pad": "1"}], "unconnected_lands": "remove", "expected_revision": s.revision()}))
        .unwrap();
    s.execute(SET_VIA_PAD_STACK, &json!({"pads": [{"footprint": fp, "pad": "1"}], "unconnected_lands": "keep", "expected_revision": s.revision()}))
        .unwrap();
    assert!(view(&s).pad_properties(&fp, "1").unwrap().overridden, "real board-local layer override must not be dropped");
    let pad1_after = view(&s).footprints().find(|f| f.id == fp).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap();
    assert_eq!(pad1_after.copper_land_on(in1).unwrap().size_nm.0, 1_400_000);
    assert_eq!(pad1_after.copper_land_on(in2).unwrap().size_nm.0, 1_200_000);
}

fn netted_plated_pad_fixture() -> (Session, String, Point, Value) {
    use crate::{ASSIGN_FOOTPRINT, CONNECT_PINS, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR};

    let mut s = super::tests::route_edit_fixture();
    outline(&mut s);

    // Connect pad 1 of the placed through-hole footprint to a second resistor so pad 1 has a net.
    s.apply(PLACE_RESISTOR, &json!({"x_nm": 20_000_000, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| sym.id()).collect();
    s.apply(
        CONNECT_PINS,
        &json!({
            "from": {"symbol": symbols[0], "terminal": "1"},
            "to": {"symbol": symbols[1], "terminal": "1"},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let components: Vec<_> = s.project().unwrap().components().map(|c| c.id()).collect();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({
            "component": components[1],
            "library": "original-padstack",
            "definition": "dual-face",
            "definition_revision": 1,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    s.apply(
        PLACE_ASSIGNED_FOOTPRINT,
        &json!({"component": components[1], "x_nm": 30_000_000, "y_nm": 10_000_000, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();

    let placed = view(&s).footprints().min_by_key(|fp| fp.pads[0].center.x_nm).unwrap();
    let pad_center = placed.pads.into_iter().find(|p| p.number == "1").unwrap().center;
    let fp_id = placed.id;
    let net_target = view(&s).net_class_target_for_copper(&format!("{fp_id}:1")).unwrap().unwrap();
    (s, fp_id, pad_center, json!(net_target))
}

#[test]
fn automatic_via_inherits_zone_net_through_restored_endpoint() {
    let (mut s, _, pad, target) = netted_plated_pad_fixture();
    let [_, in1, in2, _] = four_copper(&s);
    let at = pt(pad.x_nm, 20_000_000);
    s.apply(ADD_VIA, &json!({"at": at, "via_diameter_nm": 1_600_000, "via_drill_nm": 300_000, "expected_revision": s.revision()})).unwrap();
    let via = view(&s).vias()[0].id;
    let endpoint = pt(at.x_nm, at.y_nm - 650_000);
    s.apply(ADD_TRACKS, &json!({"layer": in1, "points": [pad, endpoint], "width_nm": 200_000, "expected_revision": s.revision()})).unwrap();
    let options = ZoneOptions { connection: crate::board::zones::Connection::Solid, ..Default::default() };
    s.apply(
        ADD_ZONE,
        &json!({
            "layer": in2, "target": target, "options": options,
            "points": [pt(5_000_000, 17_000_000), pt(15_000_000, 17_000_000), pt(15_000_000, 23_000_000), pt(5_000_000, 23_000_000)],
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let mut params = json!({"vias": [via], "unconnected_lands": "remove", "dry_run": true, "expected_revision": s.revision()});
    let preview = s.execute(SET_VIA_PAD_STACK, &params).unwrap();
    assert_eq!(preview["land_changes"], json!([{"layer": in1, "removed": 0, "restored": 0}, {"layer": in2, "removed": 0, "restored": 0}]));
    params["dry_run"] = json!(false);
    assert_eq!(s.execute(SET_VIA_PAD_STACK, &params).unwrap()["land_changes"], preview["land_changes"]);
    let check = |session: &Session| {
        let board = view(session);
        assert!(board.vias()[0].net_assignment.is_none());
        let files = board.fabrication_outputs().unwrap();
        let inspected = board.inspect_vias();
        for (layer, marker) in [(in1, "Copper,L2,Inr"), (in2, "Copper,L3,Inr")] {
            let entry = layer_entry(&inspected[0], layer);
            assert_eq!(entry["state"], "land");
            assert_eq!(entry["reason"], "connected");
            assert!(files.iter().any(|file| file.contents.contains(marker) && file.contents.contains("ViaPad")));
        }
    };
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    check(&s);
    let saved = save_board(&s).0;
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    let inspected = view(&s).inspect_vias();
    assert_eq!(layer_entry(&inspected[0], in1)["state"], "land");
    assert_eq!(layer_entry(&inspected[0], in2)["state"], "none");
    s.open_snapshot(decode_documents(&saved).unwrap());
    // Reopening restores authored intent, not the derived pour required for Gerber export.
    assert!(view(&s).completed_zone_fill().is_none());
    view(&s).fill_for_check().unwrap();
    check(&s);
    let mut job = s.prepare_zone_fill(view(&s).target, true).unwrap();
    let request = job.worker_request().unwrap();
    let fill = job.accept_worker_response(&crate::board::fill::worker::execute(&request)).unwrap().unwrap();
    assert_eq!(fill.via_nets[&via], fill.zones[0].net);
    check(&s);
}

/// Zone-only via and plated pad preview/apply resolve before and candidate counts under one
/// captured pour authority, respect explicit unfill and refuse stale or failed fills.
#[test]
fn zone_only_via_and_pad_preview_apply_unfill_and_stale_or_failed_fill() {
    let (mut s, fp_id, pad_center, net_target) = netted_plated_pad_fixture();
    let [_, in1, in2, _] = four_copper(&s);

    // Place a same-net through via (explicit net assignment, no track on any layer) near pad 1.
    let via_at = pt(pad_center.x_nm + 4_000_000, pad_center.y_nm);
    s.apply(
        ADD_VIA,
        &json!({
            "at": via_at,
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "target": net_target,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let via_id = view(&s).vias()[0].id;

    // Add a same-net zone on In1 covering both pad 1 and the via; leave In2 empty.
    s.apply(
        ADD_ZONE,
        &json!({
            "layer": in1,
            "target": net_target,
            "options": ZoneOptions::default(),
            "points": [
                pt(pad_center.x_nm - 3_000_000, pad_center.y_nm - 3_000_000),
                pt(via_at.x_nm + 3_000_000, pad_center.y_nm - 3_000_000),
                pt(via_at.x_nm + 3_000_000, pad_center.y_nm + 3_000_000),
                pt(pad_center.x_nm - 3_000_000, pad_center.y_nm + 3_000_000),
            ],
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let (live_gen_before, live_fill_before) = view(&s).completed_zone_fill().unwrap();
    let rev_before = s.revision();
    let bytes_before = save_board(&s).0;

    // 1. Dry-run preview with filled zone: zero removals on zone-connected In1, two removals on unused In2.
    let preview = s
        .execute(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_id],
                "pads": [{"footprint": fp_id, "pad": "1"}],
                "unconnected_lands": "remove",
                "dry_run": true,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    assert_eq!(
        preview["land_changes"],
        json!([
            {"layer": in1, "removed": 0, "restored": 0},
            {"layer": in2, "removed": 2, "restored": 0},
        ]),
        "zone-connected In1 must report 0 removals and unused In2 must report 2"
    );
    let (live_gen_after_dry, live_fill_after_dry) = view(&s).completed_zone_fill().unwrap();
    assert_eq!(live_gen_after_dry, live_gen_before, "dry_run must not alter live fill generation");
    assert!(std::sync::Arc::ptr_eq(&live_fill_after_dry, &live_fill_before), "dry_run must not replace live fill");
    assert_eq!(s.revision(), rev_before, "dry_run must not advance revision");
    assert_eq!(save_board(&s).0, bytes_before, "dry_run must not alter saved bytes");

    // 2. Apply and refill: apply counts match preview, refilled inspection and Gerbers agree.
    let applied = s
        .execute(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_id],
                "pads": [{"footprint": fp_id, "pad": "1"}],
                "unconnected_lands": "remove",
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    assert_eq!(applied["land_changes"], preview["land_changes"]);
    s.execute(REFILL_ZONES, &json!({})).unwrap();

    let via_inspected = &view(&s).inspect_vias()[0];
    assert_eq!(layer_entry(via_inspected, in1)["state"], "land");
    assert_eq!(layer_entry(via_inspected, in1)["connected"], json!(true));
    assert_eq!(layer_entry(via_inspected, in2)["state"], "none");
    assert_eq!(layer_entry(via_inspected, in2)["connected"], json!(false));

    let inspected = s.inspect();
    let fp_json = inspected["project"]["board"]["footprints"].as_array().unwrap().iter().find(|f| f["id"] == fp_id).unwrap();
    let pin1 = fp_json["pins"].as_array().unwrap().iter().find(|p| p["pad"]["pad"] == "1").unwrap();
    assert_eq!(layer_entry(pin1, in1)["state"], "land");
    assert_eq!(layer_entry(pin1, in1)["connected"], json!(true));
    assert_eq!(layer_entry(pin1, in2)["state"], "none");
    assert_eq!(layer_entry(pin1, in2)["connected"], json!(false));

    let files = view(&s).fabrication_outputs().unwrap();
    let in1_gbr = files.iter().find(|f| f.contents.contains("Copper,L2,Inr")).unwrap();
    let in2_gbr = files.iter().find(|f| f.contents.contains("Copper,L3,Inr")).unwrap();
    assert!(in1_gbr.contents.contains("ViaPad"), "zone-connected In1 Gerber must emit ViaPad");
    assert!(!in2_gbr.contents.contains("ViaPad"), "unused In2 Gerber must omit ViaPad");
    let in1_flashes = in1_gbr.contents.matches("D03*").count();
    let in2_flashes = in2_gbr.contents.matches("D03*").count();
    assert_eq!(in1_flashes, in2_flashes + 2, "In1 Gerber must keep both zone-connected via and plated pad flashes while In2 omits both");

    // 3. Undo restores keep in one step; verify explicit UNFILL_ZONES is respected.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save_board(&s).0, bytes_before, "one Undo must restore original board bytes");
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    assert!(!view(&s).zone_fill_enabled());
    let unfill_preview = s
        .execute(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_id],
                "pads": [{"footprint": fp_id, "pad": "1"}],
                "unconnected_lands": "remove",
                "dry_run": true,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    assert_eq!(
        unfill_preview["land_changes"],
        json!([
            {"layer": in1, "removed": 2, "restored": 0},
            {"layer": in2, "removed": 2, "restored": 0},
        ]),
        "explicit unfill must suppress pour connections on In1"
    );
    assert!(!view(&s).zone_fill_enabled(), "dry_run must preserve explicit unfill");

    // 4. Stale fill authority must fail.
    let target = view(&s).target;
    let params = json!({
        "vias": [via_id],
        "pads": [{"footprint": fp_id, "pad": "1"}],
        "unconnected_lands": "remove",
        "dry_run": true,
        "expected_revision": s.revision(),
    });
    let mut stale_job = s.prepare_copper_edit(SET_VIA_PAD_STACK, &params).unwrap();
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    while !stale_job.step(32) {}
    assert!(stale_job.take_result().is_err(), "stale fill authority must fail the edit");

    // 5. Failed fill must fail.
    let fill_job = s.prepare_zone_fill(target, true).unwrap();
    assert!(s.fail_zone_fill(fill_job.source(), "injected pour failure".into()));
    let failed = s.execute(SET_VIA_PAD_STACK, &params);
    assert!(failed.is_err(), "failed zone fill must refuse land-selection preview/apply");
}

/// Explicit-fill `copper_presentation_with_fill` must pin dynamic inner lands against the supplied
/// fill even when the live `board_fill` slot is empty, preventing node-index shifts when a plated
/// pad has a distinct inner-layer override connected only by that fill.
#[test]
fn copper_presentation_with_fill_pins_explicit_fill_for_dynamic_pad_override() {
    use crate::board::definition::PadShape;
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, UnconnectedInner};
    use crate::{ASSIGN_FOOTPRINT, CONNECT_PINS, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR};

    let mut s = super::tests::route_edit_fixture();
    outline(&mut s);
    let [front, in1, _in2, _back] = four_copper(&s);

    // Connect a second resistor so pad 1 and pad 2 both have nets.
    s.apply(PLACE_RESISTOR, &json!({"x_nm": 20_000_000, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| sym.id()).collect();
    for term in ["1", "2"] {
        s.apply(
            CONNECT_PINS,
            &json!({
                "from": {"symbol": symbols[0], "terminal": term},
                "to": {"symbol": symbols[1], "terminal": term},
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    }
    let components: Vec<_> = s.project().unwrap().components().map(|c| c.id()).collect();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({
            "component": components[1],
            "library": "original-padstack",
            "definition": "dual-face",
            "definition_revision": 1,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    s.apply(
        PLACE_ASSIGNED_FOOTPRINT,
        &json!({"component": components[1], "x_nm": 30_000_000, "y_nm": 10_000_000, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();

    let fp_id = view(&s).footprints().next().unwrap().id;
    let pad1_center = view(&s).footprints().find(|f| f.id == fp_id).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
    let pad2_center = view(&s).footprints().find(|f| f.id == fp_id).unwrap().pads.into_iter().find(|p| p.number == "2").unwrap().center;
    let pad1_net = view(&s).net_class_target_for_copper(&format!("{fp_id}:1")).unwrap().unwrap();

    // Give pad 1 of footprint-1 a distinct inner-layer copper override AND unconnected_inner = none,
    // so the pad projects 1 land when In1 is unconnected and 2 lands when In1 is zone-connected.
    let mut th_pad = view(&s).pad_properties(&fp_id, "1").unwrap().effective.clone();
    th_pad.opposite_copper = None;
    th_pad.process = None;
    th_pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Inner { index: 1 },
            feature: LayerFeature::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 2_200_000, height_nm: 2_200_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                    offset: pt(0, 0),
                },
            },
        }],
        unconnected_inner: Some(UnconnectedInner::None),
        ..PadStack::default()
    }));
    s.apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": "1", "properties": th_pad, "expected_revision": s.revision()})).unwrap();

    // Add a track and via on pad 2's net (nodes AFTER pad 1 in the node index table).
    let track_end = pt(pad2_center.x_nm + 4_000_000, pad2_center.y_nm);
    s.apply(ADD_TRACKS, &json!({"layer": front, "width_nm": 250_000, "points": [pad2_center, track_end], "expected_revision": s.revision()}))
        .unwrap();
    s.apply(ADD_VIA, &json!({"at": track_end, "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": s.revision()})).unwrap();

    // Add a same-net zone on In1 covering pad 1, but do NOT refill the live board_fill slot yet.
    s.apply(
        ADD_ZONE,
        &json!({
            "layer": in1,
            "target": pad1_net,
            "options": ZoneOptions::default(),
            "points": [
                pt(pad1_center.x_nm - 3_000_000, pad1_center.y_nm - 3_000_000),
                pt(pad1_center.x_nm + 3_000_000, pad1_center.y_nm - 3_000_000),
                pt(pad1_center.x_nm + 3_000_000, pad1_center.y_nm + 3_000_000),
                pt(pad1_center.x_nm - 3_000_000, pad1_center.y_nm + 3_000_000),
            ],
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    assert!(view(&s).completed_zone_fill().is_none(), "live board_fill slot must be empty before explicit-fill call");

    let computed_fill = crate::board::fill::compute(view(&s)).unwrap();
    let explicit = view(&s).copper_presentation_with_fill(true, Some(&computed_fill)).unwrap();

    // Compare against the refilled board where board_fill matches computed_fill.
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let refilled = view(&s).copper_presentation(true).unwrap();

    assert!(!explicit.names.is_empty(), "track and via must have resolved net names");
    assert_eq!(explicit.names, refilled.names);
    assert_eq!(explicit.net_memberships, refilled.net_memberships);
    assert_eq!(explicit.net_ids, refilled.net_ids);
    assert_eq!(explicit.pad_nets, refilled.pad_nets);
}

#[test]
fn via_span_requires_an_authored_land_inside_its_ends() {
    for blind in [true, false] {
        let mut s = four_layer_fixture();
        let [front, in1, in2, _] = four_copper(&s);
        let span = if blind { json!({"start": front, "end": in1}) } else { json!({"start": in1, "end": in2}) };
        let omit = |layer: Value| json!({"layer": layer, "feature": {"kind": "omitted"}});
        let first = if blind { omit(json!({"side": "front"})) } else { omit(json!({"side": "inner", "index": 2})) };
        let second = omit(json!({"side": "inner", "index": 1}));
        let invalid = json!({"copper": [first, second], "unconnected_lands": "remove"});
        let valid = json!({"copper": [first], "unconnected_lands": "remove"});
        let mut add = json!({
            "at": pt(20_000_000, 20_000_000), "via_diameter_nm": 600_000, "via_drill_nm": 300_000,
            "span": span, "pad_stack": invalid, "expected_revision": s.revision(),
        });
        assert!(s.apply(ADD_VIA, &add).is_err());
        add["pad_stack"] = valid;
        s.apply(ADD_VIA, &add).unwrap();
        let id = view(&s).vias()[0].id;
        // The last authored land is on In1, but dynamic removal may leave just the barrel.
        assert_eq!(layer_entry(&view(&s).inspect_vias()[0], in1)["state"], "none");
        let (mut saved, path, mut board) = save_board(&s);
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
        board["vias"][0]["pad_stack"] = invalid.clone();
        saved.insert(path, serde_json::to_vec(&board).unwrap());
        assert!(decode_documents(&saved).is_err());
        let mut replacement = json!({"vias": [id], "pad_stack": invalid, "expected_revision": s.revision()});
        assert!(s.apply(SET_VIA_PAD_STACK, &replacement).is_err());
        s.apply(crate::SET_VIA_SPAN, &json!({"vias": [id], "span": null, "expected_revision": s.revision()})).unwrap();
        replacement["expected_revision"] = json!(s.revision());
        s.apply(SET_VIA_PAD_STACK, &replacement).unwrap();
        let before = save_board(&s).0;
        assert!(s.apply(crate::SET_VIA_SPAN, &json!({"vias": [id], "span": span, "expected_revision": s.revision()})).is_err());
        assert_eq!(save_board(&s).0, before);
    }
}

/// `inspect_vias` must report `hole.span` as `"through"`, `"blind"`, or `"buried"` matching `via.span`.
#[test]
fn inspect_vias_reports_through_blind_and_buried_hole_span() {
    let mut s = four_layer_fixture();
    let [front, in1, in2, _back] = four_copper(&s);

    s.apply(
        ADD_VIA,
        &json!({
            "at": pt(5_000_000, 10_000_000),
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    s.apply(
        ADD_VIA,
        &json!({
            "at": pt(10_000_000, 10_000_000),
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "span": {"start": front, "end": in1},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    s.apply(
        ADD_VIA,
        &json!({
            "at": pt(15_000_000, 10_000_000),
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "span": {"start": in1, "end": in2},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();

    let inspected = view(&s).inspect_vias();
    assert_eq!(inspected.len(), 3);
    let span_at = |x_nm: i64| inspected.iter().find(|v| v["at"]["x_nm"] == json!(x_nm)).unwrap()["hole"]["span"].clone();
    assert_eq!(span_at(5_000_000), "through");
    assert_eq!(span_at(10_000_000), "blind");
    assert_eq!(span_at(15_000_000), "buried");
}

/// F1: A plated pad with `unconnected_lands: remove` inside a same-net inner-layer zone whose
/// effective connection is `none` (set on the zone, the net class, or the pad) must settle
/// cleanly with no inner land even when the pad's annular width exceeds the isolation gap.
#[test]
fn isolated_same_net_zone_connection_none_stabilizes_for_zone_net_class_and_pad() {
    use crate::board::definition::PadShape;
    use crate::board::pad_process::{Connection as PadConnection, Process};
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, UnconnectedInner};
    use crate::board::zones::Connection as ZoneConnection;
    use crate::{ASSIGN_FOOTPRINT, CONNECT_PINS, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR};
    use std::sync::Arc;

    let build_base = || {
        let mut s = super::tests::route_edit_fixture();
        outline(&mut s);
        let [_front, in1, _in2, _back] = four_copper(&s);
        s.apply(PLACE_RESISTOR, &json!({"x_nm": 20_000_000, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
        let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| sym.id()).collect();
        for term in ["1", "2"] {
            s.apply(
                CONNECT_PINS,
                &json!({
                    "from": {"symbol": symbols[0], "terminal": term},
                    "to": {"symbol": symbols[1], "terminal": term},
                    "expected_revision": s.revision(),
                }),
            )
            .unwrap();
        }
        let components: Vec<_> = s.project().unwrap().components().map(|c| c.id()).collect();
        s.apply(
            ASSIGN_FOOTPRINT,
            &json!({
                "component": components[1],
                "library": "original-padstack",
                "definition": "dual-face",
                "definition_revision": 1,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        s.apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component": components[1], "x_nm": 30_000_000, "y_nm": 10_000_000, "expected_revision": s.revision()}),
        )
        .unwrap();
        s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();

        let fp_id = view(&s).footprints().next().unwrap().id;
        let pad1_center = view(&s).footprints().find(|f| f.id == fp_id).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
        let pad1_net = view(&s).net_class_target_for_copper(&format!("{fp_id}:1")).unwrap().unwrap();

        // Give pad 1 a large 2.4 mm inner land (annular width > 0.30 mm default isolation gap)
        // with `unconnected_inner: None` so an unguarded zone contact check would oscillate.
        let mut th_pad = view(&s).pad_properties(&fp_id, "1").unwrap().effective.clone();
        th_pad.opposite_copper = None;
        th_pad.process = None;
        th_pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride {
                layer: CopperSelector::Inner { index: 1 },
                feature: LayerFeature::Shape {
                    land: OffsetLand {
                        geometry: LandGeometry {
                            width_nm: 2_400_000,
                            height_nm: 2_400_000,
                            rotation: 0,
                            shape: PadShape::Circle,
                            corner_radius_nm: 0,
                        },
                        offset: pt(0, 0),
                    },
                },
            }],
            unconnected_inner: Some(UnconnectedInner::None),
            ..PadStack::default()
        }));
        s.apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": "1", "properties": th_pad, "expected_revision": s.revision()})).unwrap();
        (s, in1, fp_id, pad1_center, pad1_net)
    };

    let zone_points = |c: Point| {
        vec![
            pt(c.x_nm - 4_000_000, c.y_nm - 4_000_000),
            pt(c.x_nm + 4_000_000, c.y_nm - 4_000_000),
            pt(c.x_nm + 4_000_000, c.y_nm + 4_000_000),
            pt(c.x_nm - 4_000_000, c.y_nm + 4_000_000),
        ]
    };

    // Case 1: `connection: none` set on the zone itself.
    {
        let (mut s, in1, fp_id, pad1_center, pad1_net) = build_base();
        let opts = ZoneOptions { connection: ZoneConnection::None, ..ZoneOptions::default() };
        s.apply(
            ADD_ZONE,
            &json!({"layer": in1, "target": pad1_net, "options": opts, "points": zone_points(pad1_center), "expected_revision": s.revision()}),
        )
        .unwrap();
        let fill = crate::board::fill::compute(view(&s)).expect("zone connection=none must stabilize");
        assert!(!fill.zones[0].islands.is_empty());
        s.execute(REFILL_ZONES, &json!({})).unwrap();
        let pad_view = view(&s).footprints().find(|f| f.id == fp_id).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap();
        assert!(pad_view.copper_land_on(in1).is_none(), "zone connection=none must leave In1 land removed");
        // Bulk preview/apply must also succeed cleanly.
        s.execute(
            SET_VIA_PAD_STACK,
            &json!({"pads": [{"footprint": fp_id, "pad": "1"}], "unconnected_lands": "remove", "dry_run": true, "expected_revision": s.revision()}),
        )
        .unwrap();
    }

    // Case 2: `connection: none` set on the pad's net class.
    {
        let (mut s, in1, fp_id, pad1_center, pad1_net) = build_base();
        s.apply(
            ADD_ZONE,
            &json!({
                "layer": in1,
                "target": pad1_net,
                "options": ZoneOptions::default(),
                "points": zone_points(pad1_center),
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        s.apply(
            "net_classes.create",
            &json!({"name": "IsolatedInner", "rules": {}, "thermal": {"connection": "none"}, "expected_revision": s.revision()}),
        )
        .unwrap();
        let class_id = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "IsolatedInner").unwrap().id;
        s.apply("nets.set_classes", &json!({"target": pad1_net, "classes": [class_id], "expected_revision": s.revision()})).unwrap();
        let fill = crate::board::fill::compute(view(&s)).expect("net class connection=none must stabilize");
        assert!(!fill.zones[0].islands.is_empty());
        s.execute(REFILL_ZONES, &json!({})).unwrap();
        let pad_view = view(&s).footprints().find(|f| f.id == fp_id).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap();
        assert!(pad_view.copper_land_on(in1).is_none(), "net class connection=none must leave In1 land removed");
    }

    // Case 3: `connection: none` set on the pad's own process definition.
    {
        let (mut s, in1, fp_id, pad1_center, pad1_net) = build_base();
        s.apply(
            ADD_ZONE,
            &json!({
                "layer": in1,
                "target": pad1_net,
                "options": ZoneOptions::default(),
                "points": zone_points(pad1_center),
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        let mut snapshot = s.snapshot().unwrap().as_ref().clone();
        let board = Arc::make_mut(&mut snapshot.board);
        for definition in board.definitions.values_mut() {
            let definition = Arc::make_mut(definition);
            if let Some(pad) = definition.pads.iter_mut().find(|p| p.number == "1") {
                pad.process = Some(Process { zone_connection: Some(PadConnection::None), ..Process::default() });
            }
        }
        let board_view = snapshot.boards().next().unwrap();
        let fill = crate::board::fill::compute(board_view).expect("pad process connection=none must stabilize");
        assert!(!fill.zones[0].islands.is_empty());
        let resolved = super::inner_lands::InnerLandResolution::for_fill(board_view, Some(&fill));
        assert!(
            resolved.pad_layers(&fp_id, "1").unwrap().iter().find(|entry| entry.layer == in1).unwrap().land.is_none(),
            "pad process connection=none must leave In1 land removed"
        );
    }
}

/// F1 (thermal variant): A plated pad with `unconnected_lands: remove` inside a same-net thermal
/// zone where foreign keepouts block all four spokes from reaching the restored land must settle
/// cleanly instead of oscillating until the 8-pass limit returns an error.
#[test]
fn thermal_pad_with_no_spokes_stabilizes_in_land_fill_loop() {
    use crate::board::definition::PadShape;
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, UnconnectedInner};
    use crate::board::zones::Connection as ZoneConnection;
    use crate::{ASSIGN_FOOTPRINT, CONNECT_PINS, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR};

    let mut s = super::tests::route_edit_fixture();
    outline(&mut s);
    let [_front, in1, _in2, _back] = four_copper(&s);
    s.apply(PLACE_RESISTOR, &json!({"x_nm": 20_000_000, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| sym.id()).collect();
    for term in ["1", "2"] {
        s.apply(
            CONNECT_PINS,
            &json!({
                "from": {"symbol": symbols[0], "terminal": term},
                "to": {"symbol": symbols[1], "terminal": term},
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    }
    let components: Vec<_> = s.project().unwrap().components().map(|c| c.id()).collect();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({
            "component": components[1],
            "library": "original-padstack",
            "definition": "dual-face",
            "definition_revision": 1,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    s.apply(
        PLACE_ASSIGNED_FOOTPRINT,
        &json!({"component": components[1], "x_nm": 30_000_000, "y_nm": 10_000_000, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();

    let fp_id = view(&s).footprints().next().unwrap().id;
    let pad1_center = view(&s).footprints().find(|f| f.id == fp_id).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
    let pad1_net = view(&s).net_class_target_for_copper(&format!("{fp_id}:1")).unwrap().unwrap();

    let mut th_pad = view(&s).pad_properties(&fp_id, "1").unwrap().effective.clone();
    th_pad.opposite_copper = None;
    th_pad.process = None;
    th_pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Inner { index: 1 },
            feature: LayerFeature::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 2_400_000, height_nm: 2_400_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                    offset: pt(0, 0),
                },
            },
        }],
        unconnected_inner: Some(UnconnectedInner::None),
        ..PadStack::default()
    }));
    s.apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": "1", "properties": th_pad, "expected_revision": s.revision()})).unwrap();

    // Place four pour keepouts along the cardinal spoke axes (+X, -X, +Y, -Y) just outside the
    // barrel clearance so spokes to the restored 2.4 mm land are completely blocked while the
    // surrounding pour still fills on the diagonals.
    let opts = ZoneOptions { connection: ZoneConnection::Thermal, ..ZoneOptions::default() };
    s.apply(
        ADD_ZONE,
        &json!({
            "layer": in1,
            "target": pad1_net,
            "options": opts,
            "points": [
                pt(pad1_center.x_nm - 5_000_000, pad1_center.y_nm - 5_000_000),
                pt(pad1_center.x_nm + 5_000_000, pad1_center.y_nm - 5_000_000),
                pt(pad1_center.x_nm + 5_000_000, pad1_center.y_nm + 5_000_000),
                pt(pad1_center.x_nm - 5_000_000, pad1_center.y_nm + 5_000_000),
            ],
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let mut project = s.snapshot().unwrap();
    {
        let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut project).board);
        for (idx, (dx0, dy0, dx1, dy1)) in [
            (750_000, -400_000, 2_200_000, 400_000),
            (-2_200_000, -400_000, -750_000, 400_000),
            (-400_000, 750_000, 400_000, 2_200_000),
            (-400_000, -2_200_000, 400_000, -750_000),
        ]
        .into_iter()
        .enumerate()
        {
            board.pour_keepouts.push(crate::board::zones::PourKeepout {
                name: format!("block-spoke-{idx}"),
                layers: vec![in1],
                points: vec![
                    pt(pad1_center.x_nm + dx0, pad1_center.y_nm + dy0),
                    pt(pad1_center.x_nm + dx1, pad1_center.y_nm + dy0),
                    pt(pad1_center.x_nm + dx1, pad1_center.y_nm + dy1),
                    pt(pad1_center.x_nm + dx0, pad1_center.y_nm + dy1),
                ],
                holes: Vec::new(),
            });
        }
    }
    s.open_snapshot(project);

    let fill = crate::board::fill::compute(view(&s)).expect("thermal pad with zero spokes must stabilize");
    assert!(!fill.zones[0].islands.is_empty());
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let pad_view = view(&s).footprints().find(|f| f.id == fp_id).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap();
    assert!(pad_view.copper_land_on(in1).is_none(), "thermal pad with zero spokes must settle with In1 land removed");
}
