use super::*;
use crate::{
    BIND_CASTELLATIONS,
    board::{
        definition::tests::{castellated_module_item, module_with_pads, place_castellated_board, split_castellation},
        drc::{Kind, Rules},
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack},
        track,
    },
    persistence::{decode_documents, encode_documents},
};

fn bound() -> Session {
    let mut s = place_castellated_board(&castellated_module_item(true), 0);
    let params = json!({"board":view(&s).target.board,"expected_revision":s.revision()});
    s.apply(BIND_CASTELLATIONS, &params).unwrap();
    assert!(matches!(s.apply(BIND_CASTELLATIONS, &params), Err(CommandError::StaleRevision { .. })));
    s
}

fn move_edge(s: &mut Session, x: i64, top: i64) {
    let drawing = view(s).authored_outline().remove(0);
    let points = [(x, top), (20_000_000, top), (20_000_000, 20_000_000), (x, 20_000_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    s.apply(crate::SET_DRAWING, &json!({"drawing":drawing.id,"closed":true,"points":points,"expected_revision":s.revision()})).unwrap();
}

#[test]
fn castellated_package_reads_back_in_one_frame_and_refuses_a_lost_edge() {
    let mut s = bound();
    let export = |s: &Session| view(s).fabrication_with_options(FabricationOptions { drill_maps: true, ..Default::default() });
    let output = export(&s).unwrap();
    let files = &output.files;
    let profile = read_gerber(files, ("-Outline.gbr", "Profile,NP", "Positive"));
    assert!(profile.strokes.iter().any(|(a, b, _)| a.x_nm == 0 && b.x_nm == 0 && a.y_nm.abs_diff(b.y_nm) == 20_000_000));
    let expected: Vec<_> = (1..=10).map(|i| Point { x_nm: 0, y_nm: -i * 1_270_000 }).collect();
    for (layer, function) in [
        (TOP[0], "CastellatedPad"),
        (BOTTOM[0], "CastellatedPad"),
        (TOP[1], "Material"),
        (BOTTOM[1], "Material"),
        (("-PTH.gbr", "Plated,1,2,PTH", "Positive"), "CastellatedDrill"),
    ] {
        let read = read_gerber(files, layer);
        assert_eq!(read.flashes.len(), expected.len(), "{}", layer.0);
        for center in &expected {
            assert!(read.flashes.iter().any(|(point, ap)| point == center && ap.function == Some(function)), "{} {center:?}", layer.0);
        }
    }
    let plated = file(files, "-PTH.drl");
    assert!(plated.contains("TA.AperFunction,CastellatedDrill\nT1C0.800\n; #@! TD"));
    assert!(plated.contains("Plate before profiling"));
    let hits = read_xnc(plated).unwrap().hit_records;
    assert_eq!(hits.len(), expected.len());
    for (i, (_, x, y)) in hits.iter().enumerate() {
        assert_eq!(x, "0.000000");
        assert_eq!(y, &format!("-{:.6}", (i + 1) as f64 * 1.27));
    }
    assert!(output.drill_chart.rows[0].castellated);
    assert_eq!(output.drill_map_chart.unwrap().rows[0].method.as_deref(), Some("castellated"));
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    s.apply("edit.undo", &json!({})).unwrap();
    assert!(export(&s).is_err());
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(export(&s).unwrap().files, *files);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(export(&reopened).unwrap().files, *files);
    for x in [-200_000, 200_000] {
        move_edge(&mut reopened, x, 0);
        assert!(export(&reopened).is_ok());
    }
    for x in [400_000, -400_000, -2_000_000] {
        move_edge(&mut reopened, x, 0);
        let err = reopened.export_fabrication_archive(&json!({})).unwrap_err().to_string();
        assert!(err.contains("Unresolved castellated pad footprint-") && err.contains(":1"), "{err}");
    }
}

#[test]
fn castellated_binding_does_not_waive_track_clearance_or_allow_partial_output() {
    let mut s = bound();
    let board = view(&s).target.board;
    let front = copper_layers(&s)[0];
    let configuration = json!({
        "board":board, "name":"Copper only", "file_stem":"top", "units":"mm",
        "gerber_layers":[front], "drill":false, "origin":{"kind":"point","x_nm":0,"y_nm":0}
    });
    let error = s.export_fabrication_archive(&json!({"board":board,"configuration":configuration})).unwrap_err();
    assert!(error.to_string().contains("require copper, mask, plated drill and profile together"), "{error}");
    let points = [Point { x_nm: 0, y_nm: 16_000_000 }, Point { x_nm: 0, y_nm: 17_000_000 }];
    s.apply(crate::ADD_TRACKS, &json!({"layer":front,"width_nm":150_000,"points":points,"expected_revision":s.revision()})).unwrap();
    let report = view(&s).check_design(Default::default());
    assert_eq!(report.counts.get(&Kind::EdgeClearance), Some(&1), "{report:?}");
}

#[test]
fn castellated_configured_packages_require_both_actual_mask_faces() {
    use crate::board::output_recipe::SET_OUTPUT_RECIPE;
    use std::sync::Arc;
    for omitted in [&[][..], &["front"], &["back"], &["front", "back"]] {
        let mut s = bound();
        // A persisted stack may omit mask layers, even if every available ID is selected.
        let mut setup = json!(view(&s).setup().unwrap());
        setup["layers"].as_array_mut().unwrap().retain(|layer| layer["purpose"] != "mask" || !omitted.iter().any(|side| layer["side"] == *side));
        let mut project = s.snapshot().unwrap();
        Arc::make_mut(&mut Arc::make_mut(&mut project).board).setup = Some(serde_json::from_value(setup).unwrap());
        s.open_snapshot(project);
        let default = view(&s).fabrication_outputs().unwrap();
        for face in [TOP[1], BOTTOM[1]] {
            assert_eq!(read_gerber(&default, face).flashes.len(), 10);
        }
        let content = full_recipe(&s, "kit");
        let recipe = Uuid::from_u128(0xca57);
        s.apply(SET_OUTPUT_RECIPE, &json!({"recipe":recipe,"content":content,"expected_revision":s.revision()})).unwrap();
        for params in [json!({"configuration":content}), json!({"recipe":recipe})] {
            let result = s.export_fabrication_archive(&params);
            if omitted.is_empty() {
                result.unwrap();
            } else {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("require copper, mask, plated drill and profile together"), "{omitted:?}: {error}");
            }
        }
    }
}

/// Step one item at a time so separate layer groups straddle the job boundary.
fn check_in_steps(s: &Session) {
    let mut job = s.design_check_job(&json!({})).unwrap();
    assert!((0..10_000).any(|_| job.step(1)));
    assert_eq!(json!(job.take_report().unwrap()), s.check_design(&json!({})).unwrap());
}

#[test]
fn castellated_layer_groups_report_once_and_keep_distinct_drill_symbols() {
    let item = module_with_pads(true, |pad| match pad.number.as_str() {
        "1" => {
            let geometry = LandGeometry { width_nm: 1_400_000, height_nm: 1_400_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };
            let land = OffsetLand { geometry, offset: Point { x_nm: 0, y_nm: 0 } };
            let copper = vec![CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Shape { land } }];
            pad.pad_stack = Some(Box::new(PadStack { copper, ..Default::default() }));
        }
        "10" => {
            pad.castellated = false;
            pad.center.x_nm = 5_000_000;
        }
        _ => {}
    });
    let mut s = place_castellated_board(&item, 0);
    assert_eq!(track::lands(view(&s)).len(), 11);
    let report = view(&s).check_design(Default::default());
    assert_eq!(report.violations.iter().filter(|v| v.message.contains("Unresolved castellated pad")).count(), 9);
    check_in_steps(&s);
    let board = view(&s).target.board;
    s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::SET_DRILL_MAP_SYMBOLS, &json!({"board":board,"symbols":{"pth:800000":"Z"},"expected_revision":s.revision()})).unwrap();
    let output = view(&s).fabrication_with_options(FabricationOptions { drill_maps: true, ..Default::default() }).unwrap();
    let rows = output.drill_map_chart.unwrap().rows;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.tool_key == "pth:800000"));
    assert_eq!((rows[0].symbol.as_str(), rows[1].symbol.as_str()), ("Z", "A"));
    assert_eq!(rows[0].method, None);
    assert_eq!(rows[1].method.as_deref(), Some("castellated"));
    move_edge(&mut s, 0, 700_000);
    let report = view(&s).check_design(Rules { edge_clearance_nm: 0, ..Default::default() });
    assert_eq!(report.violations.iter().filter(|v| v.message.contains("another board edge")).count(), 1);
    check_in_steps(&s);
}

#[test]
fn castellated_clearance_is_local_and_electrical_contact_ends_at_the_profile() {
    let mut s = bound();
    let report = |s: &Session| view(s).check_design(Default::default());
    let initial = report(&s);
    assert!(!initial.counts.contains_key(&Kind::EdgeClearance), "{initial:?}");
    assert!(!initial.counts.contains_key(&Kind::AnnularRing), "{initial:?}");
    check_in_steps(&s);
    let strict = view(&s).check_design(Rules { min_annular_ring_nm: 350_001, ..Default::default() });
    assert_eq!(strict.counts.get(&Kind::AnnularRing), Some(&10));
    let lands = track::lands(view(&s));
    let land = &lands[0];
    let probe = |x_nm| track::Track {
        id: Uuid::from_u128(1),
        locked: false,
        layer: land.layers[0],
        width_nm: 150_000,
        start: Point { x_nm, y_nm: land.center.y_nm },
        end: Point { x_nm, y_nm: land.center.y_nm + 100_000 },
    };
    for (x, connected) in [(-500_000, false), (500_000, true)] {
        let trace = probe(x);
        let (islands, _) = track::islands(&lands, std::slice::from_ref(&trace), &[]);
        assert_eq!(islands.pads[&land.key] == islands.tracks[&trace.id], connected);
    }
    let id = view(&s).footprints().next().unwrap().id;
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":id,"x_nm":0,"y_nm":15_000_000,"rotation":180,"side":"back","expected_revision":s.revision()}),
    )
    .unwrap();
    assert!(view(&s).fabrication_outputs().is_ok());
    s.apply("edit.undo", &json!({})).unwrap();
    move_edge(&mut s, 0, 400_000);
    assert!(report(&s).violations.iter().any(|v| v.kind == Kind::EdgeClearance && v.message.contains("another board edge")));
    move_edge(&mut s, 0, 1_270_000);
    assert!(view(&s).fabrication_outputs().is_err());
    let params = json!({"board":view(&s).target.board,"expected_revision":s.revision()});
    assert!(s.apply(BIND_CASTELLATIONS, &params).is_err());
}

#[test]
fn castellated_compound_split_keeps_detached_arm_disconnected() {
    use crate::board::compound_pad::{Anchor, CompoundPad, Primitive};
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let u_shape = CompoundPad {
        anchor: Anchor::Circle,
        primitives: vec![
            Primitive::Line { start: p(0, 0), end: p(-1_500_000, 0), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 0), end: p(-1_500_000, 3_000_000), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 3_000_000), end: p(1_500_000, 3_000_000), stroke_nm: 300_000 },
        ],
    };
    let item = module_with_pads(true, |pad| {
        if pad.number == "10" {
            pad.shape = PadShape::Compound { geometry: std::sync::Arc::new(u_shape.clone()), offset_nm: 0, paste_anchor_height_nm: None };
        }
    });
    let mut s = place_castellated_board(&item, 0);
    let board = view(&s).target.board;
    s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let layers = copper_layers(&s);
    assert_eq!(layers.len(), 2);
    let (front, back) = (layers[0], layers[1]);
    let lands = track::lands(view(&s));
    let fp_id = view(&s).footprints().next().unwrap().id;
    let pad10_key = (fp_id, "10".to_owned());
    let pad10_lands: Vec<_> = lands.iter().filter(|land| land.key == pad10_key).collect();
    assert_eq!(pad10_lands.len(), 1 + layers.len(), "drilled arm shares barrel; detached arm splits per copper layer");
    assert_eq!(pad10_lands.iter().filter(|land| land.barrel_connected).count(), 1);
    let detached_lands: Vec<_> = pad10_lands.iter().filter(|land| !land.barrel_connected).collect();
    assert_eq!(detached_lands.len(), layers.len());
    for detached in &detached_lands {
        assert_eq!(detached.layers.len(), 1);
        assert!(detached.net.is_none());
        assert!(detached.role_membership.is_none());
        assert!(detached.round_drill.is_none());
    }
    assert_eq!(detached_lands.iter().map(|land| land.layers[0]).collect::<Vec<_>>(), layers);
    let probe_on = |id: u128, layer: Uuid, x_nm: i64, y_nm: i64| track::Track {
        id: Uuid::from_u128(id),
        locked: false,
        layer,
        width_nm: 150_000,
        start: Point { x_nm, y_nm },
        end: Point { x_nm, y_nm: y_nm + 100_000 },
    };
    let drilled_arm = probe_on(1, front, 500_000, 12_700_000);
    let detached_arm_a = probe_on(2, front, 500_000, 15_700_000);
    let detached_arm_b = probe_on(3, front, 1_200_000, 15_700_000);
    let discarded_bridge = probe_on(4, front, -1_500_000, 14_200_000);
    let bottom_detached_a = probe_on(5, back, 500_000, 15_700_000);
    let bottom_detached_b = probe_on(6, back, 1_200_000, 15_700_000);
    let tracks = [
        drilled_arm.clone(),
        detached_arm_a.clone(),
        detached_arm_b.clone(),
        discarded_bridge.clone(),
        bottom_detached_a.clone(),
        bottom_detached_b.clone(),
    ];
    let (islands, _) = track::islands(&lands, &tracks, &[]);
    let pad_island = islands.pads[&pad10_key];
    assert_eq!(islands.tracks[&drilled_arm.id], pad_island);
    assert_ne!(islands.tracks[&detached_arm_a.id], pad_island);
    assert_ne!(islands.tracks[&detached_arm_a.id], islands.tracks[&drilled_arm.id]);
    assert_eq!(islands.tracks[&detached_arm_a.id], islands.tracks[&detached_arm_b.id]);
    assert_ne!(islands.tracks[&bottom_detached_a.id], pad_island);
    assert_ne!(islands.tracks[&bottom_detached_a.id], islands.tracks[&detached_arm_a.id]);
    assert_eq!(islands.tracks[&bottom_detached_a.id], islands.tracks[&bottom_detached_b.id]);
    assert_ne!(islands.tracks[&discarded_bridge.id], pad_island);
    assert_ne!(islands.tracks[&discarded_bridge.id], islands.tracks[&detached_arm_a.id]);
    check_in_steps(&s);
    assert!(view(&s).fabrication_outputs().is_ok());

    // Moving the board edge outside the U-bridge leaves the pad unclipped (single continuous land)
    // and breaks the castellation binding, confirming profiling alone severed the two arms.
    move_edge(&mut s, -2_000_000, 0);
    let unclipped_lands = track::lands(view(&s));
    let unclipped_pad10: Vec<_> = unclipped_lands.iter().filter(|land| land.key == pad10_key).collect();
    assert_eq!(unclipped_pad10.len(), 1);
    let (unclipped_islands, _) = track::islands(&unclipped_lands, &tracks, &[]);
    assert_eq!(unclipped_islands.tracks[&drilled_arm.id], unclipped_islands.pads[&pad10_key]);
    assert_eq!(unclipped_islands.tracks[&detached_arm_a.id], unclipped_islands.pads[&pad10_key]);
    assert_eq!(unclipped_islands.tracks[&bottom_detached_a.id], unclipped_islands.pads[&pad10_key]);
    assert!(s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).is_err());
    assert!(view(&s).fabrication_outputs().is_err());
}

#[test]
fn castellated_detached_arm_pad_overlap_and_unroute_stay_isolated() {
    use crate::UNROUTE_CONNECTION;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, module) = split_castellation(true);
    let board = view(&s).target.board;
    // Move R2 so that its pad 1 overlaps only the detached top arm.
    let r2 = view(&s).footprints().find(|f| f.position == p(10_000_000, 5_000_000)).unwrap().id;
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":r2,"x_nm":2_000_000,"y_nm":22_000_000,"rotation":0,"side":"front","expected_revision":s.revision()}),
    )
    .unwrap();

    let layers = copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let module_fp = view(&s).footprints().find(|f| f.id == module).unwrap();
    let r1_fp = view(&s).footprints().find(|f| f.position == p(5_000_000, 22_000_000)).unwrap();
    let r2_fp = view(&s).footprints().find(|f| f.position == p(2_000_000, 22_000_000)).unwrap();
    let (module_id, r1_id, r2_id) = (module_fp.id.clone(), r1_fp.id.clone(), r2_fp.id.clone());
    let pad10_net = module_fp.pads.iter().find(|pad| pad.number == "10").unwrap().net_membership.unwrap();
    let r2_pad1_net = r2_fp.pads.iter().find(|pad| pad.number == "1").unwrap().net_membership.unwrap();
    assert_ne!(pad10_net, r2_pad1_net);

    // F1: A track elsewhere on the detached top arm must inherit R2 pad 1's net via the detached
    // island rather than joining to the drilled arm's island, with sync and stepped DRC in agreement.
    let arm_points = [p(500_000, 22_000_000), p(500_000, 23_500_000)];
    s.apply(crate::ADD_TRACKS, &json!({"layer":front,"width_nm":150_000,"points":arm_points,"expected_revision":s.revision()})).unwrap();
    let arm_track_id = view(&s).tracks()[0].id;
    let intent = s.project().unwrap().board_intent_memberships();
    let memberships = view(&s).copper_query_memberships(&intent).unwrap();
    assert_eq!(memberships.get(&arm_track_id), Some(&r2_pad1_net), "detached arm track must get overlapping ordinary pad's net");
    assert_ne!(memberships.get(&arm_track_id), Some(&pad10_net), "detached arm track must not inherit drilled pad's net");
    let report = view(&s).check_design(Default::default());
    assert!(!report.counts.contains_key(&Kind::Short), "overlap on detached arm must not create a false short: {report:?}");
    check_in_steps(&s);

    // F2: Remove the probe track and move R2 away, then route from same-net R1 pad 1 onto the
    // front detached arm while a back track joins the back detached arm to the drilled arm.
    // Unroute must reject the pads as disconnected without deleting tracks, keeping opposite faces separate.
    s.apply("edit.undo", &json!({})).unwrap();
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":r2_id,"x_nm":15_000_000,"y_nm":5_000_000,"rotation":0,"side":"front","expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::ADD_TRACKS,
        &json!({"layer":front,"width_nm":150_000,"points":[p(4_475_000, 22_000_000), p(1_200_000, 22_000_000)],"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::ADD_TRACKS,
        &json!({"layer":back,"width_nm":150_000,"points":[p(500_000, 22_000_000), p(500_000, 19_000_000)],"expected_revision":s.revision()}),
    )
    .unwrap();
    assert_eq!(view(&s).tracks().len(), 2);
    let front_track = view(&s).tracks().iter().find(|track| track.layer == front).unwrap().id;
    let back_track = view(&s).tracks().iter().find(|track| track.layer == back).unwrap().id;
    let lands = track::lands(view(&s));
    let (islands, _) = track::islands(&lands, view(&s).tracks(), view(&s).vias());
    assert_ne!(islands.tracks[&front_track], islands.pads[&(module_id.clone(), "10".to_owned())]);
    assert_ne!(islands.tracks[&front_track], islands.tracks[&back_track], "opposite-face detached arms must stay separate");

    for (from, to) in [
        (json!({"footprint":module_id,"pad":"10"}), json!({"footprint":r1_id,"pad":"1"})),
        (json!({"footprint":r1_id,"pad":"1"}), json!({"footprint":module_id,"pad":"10"})),
    ] {
        let err =
            s.execute(UNROUTE_CONNECTION, &json!({"board":board,"from":from,"to":to,"expected_revision":s.revision()})).unwrap_err().to_string();
        assert!(err.contains("not joined by routed copper"), "expected disconnected refusal, got: {err}");
        assert_eq!(view(&s).tracks().len(), 2, "failed unroute must not delete tracks");
    }
}

#[test]
fn castellated_rotated_oval_land_keeps_copper_pad_function() {
    let item = module_with_pads(true, |pad| {
        if pad.number == "10" {
            pad.center.y_nm = 15_000_000;
            pad.shape = PadShape::Oval;
            pad.width_nm = 1_800_000;
            pad.height_nm = 1_200_000;
            pad.rotation = 45;
        }
    });
    let mut s = place_castellated_board(&item, 0);
    let board = view(&s).target.board;
    s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let report = view(&s).check_design(Default::default());
    assert!(!report.counts.contains_key(&Kind::EdgeClearance), "{report:?}");
    let output = view(&s).fabrication_with_options(FabricationOptions { drill_maps: true, ..Default::default() }).unwrap();
    let files = &output.files;
    let oval_center = Point { x_nm: 0, y_nm: -15_000_000 };
    for copper_layer in [TOP[0], BOTTOM[0]] {
        let read = read_gerber(files, copper_layer);
        assert!(read.strokes.is_empty(), "{} must not fall back to untagged strokes", copper_layer.0);
        let &(_, code) = read
            .rounded_flashes
            .iter()
            .find(|(point, _)| *point == oval_center)
            .expect("rotated oval castellated pad must flash as a function-bearing macro");
        let macro_ap = &read.rounded[&code];
        assert_eq!(macro_ap.function, Some("CastellatedPad"), "{}", copper_layer.0);
        assert_eq!(macro_ap.strips.len(), 1);
        assert_eq!(macro_ap.circles.len(), 2);
        assert!(read.flashes.iter().all(|(_, ap)| ap.function == Some("CastellatedPad")));
    }
    let drills = read_gerber(files, ("-PTH.gbr", "Plated,1,2,PTH", "Positive"));
    assert!(drills.flashes.iter().any(|(point, ap)| *point == oval_center && ap.function == Some("CastellatedDrill")));
    let top_mask = read_gerber(files, TOP[1]);
    let bot_mask = read_gerber(files, BOTTOM[1]);
    assert_eq!(top_mask.strokes.len(), 1);
    assert_eq!(top_mask.strokes[0].2.function, Some("Material"));
    assert_eq!(bot_mask.strokes.len(), 1);
    assert_eq!(bot_mask.strokes[0].2.function, Some("Material"));
}

#[test]
fn castellated_clipboard_copy_remaps_paired_outline_and_leaves_unmatched_unresolved() {
    use crate::board::clipboard::{BoardFragment, COPY, CUT, PASTE};

    let mut s = bound();
    let sheet_id = s.project().unwrap().sheet_target().id();
    let fp_id = view(&s).footprints().next().unwrap().id;
    let outline_id = view(&s).authored_outline()[0].id;
    let targets = |source: Uuid, dest: Uuid, x_nm: i64| json!({ source.to_string(): { "sheet": dest, "at": { "x_nm": x_nm, "y_nm": 0 } } });

    // Copying both placement and outline carries format /18 with explicit bindings.
    let copied = s.execute(COPY, &json!({"items":{"footprints":[fp_id],"drawings":[outline_id]},"expected_revision":s.revision()})).unwrap();
    let text = copied["clipboard"].as_str().unwrap();
    let mut env: Value = serde_json::from_str(text).unwrap();
    assert_eq!(env["format"], "pcbcraft-clipboard/18");
    assert_eq!(env["castellations"].as_object().unwrap().len(), 10);
    for bad_format in ["pcbcraft-clipboard/1", "pcbcraft-clipboard/17"] {
        let mut disguised = env.clone();
        disguised["format"] = json!(bad_format);
        assert!(BoardFragment::from_text(&disguised.to_string()).is_err(), "{bad_format}");
    }
    env.as_object_mut().unwrap().remove("castellations");
    assert!(BoardFragment::from_text(&env.to_string()).is_err());

    // Pasting the pair to a disjoint location (rotated 90°) remaps both IDs and passes export.
    s.apply(
        PASTE,
        &json!({
            "text": text,
            "x_nm": 60_000_000,
            "y_nm": 0,
            "rotation": 90,
            "schematic_targets": targets(sheet_id, sheet_id, 60_000_000),
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    assert_eq!(s.project().unwrap().board.castellations.len(), 20);
    let report = view(&s).check_design(Default::default());
    assert!(!report.counts.contains_key(&Kind::EdgeClearance), "{report:?}");
    assert!(!report.counts.contains_key(&Kind::OutsideBoard), "{report:?}");
    let after_paste = view(&s).fabrication_outputs().unwrap();
    assert_eq!(read_gerber(&after_paste, TOP[0]).flashes.len(), 20);
    assert_eq!(read_xnc(file(&after_paste, "-PTH.drl")).unwrap().hit_records.len(), 20);
    let with_maps = view(&s).fabrication_with_options(FabricationOptions { drill_maps: true, ..Default::default() }).unwrap();
    let drill_map = read_gerber(&with_maps.files, ("-PTH.gbr", "Plated,1,2,PTH", "Positive"));
    assert_eq!(drill_map.flashes.len(), 20);
    assert!(drill_map.flashes.iter().all(|(_, ap)| ap.function == Some("CastellatedDrill")));

    // Undo, redo, and save/reopen preserve deterministic bytes and export parity.
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.castellations.len(), 10);
    assert_eq!(view(&s).footprints().count(), 1);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.castellations.len(), 20);
    assert_eq!(view(&s).fabrication_outputs().unwrap(), after_paste);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(view(&reopened).fabrication_outputs().unwrap(), after_paste);

    // Copying placement alone omits bindings so the pasted copy stays unresolved and blocks export.
    let mut solo = bound();
    let solo_sheet = solo.project().unwrap().sheet_target().id();
    let solo_fp = view(&solo).footprints().next().unwrap().id;
    let solo_copy = solo.execute(COPY, &json!({"items":{"footprints":[solo_fp]},"expected_revision":solo.revision()})).unwrap();
    let solo_text = solo_copy["clipboard"].as_str().unwrap();
    let solo_env: Value = serde_json::from_str(solo_text).unwrap();
    assert_ne!(solo_env["format"], "pcbcraft-clipboard/18");
    assert!(solo_env.get("castellations").is_none());
    solo.apply(
        PASTE,
        &json!({
            "text": solo_text,
            "x_nm": 40_000_000,
            "y_nm": 0,
            "schematic_targets": targets(solo_sheet, solo_sheet, 40_000_000),
            "expected_revision": solo.revision()
        }),
    )
    .unwrap();
    assert_eq!(solo.project().unwrap().board.castellations.len(), 10);
    let solo_report = view(&solo).check_design(Default::default());
    assert_eq!(solo_report.violations.iter().filter(|v| v.message.contains("Unresolved castellated pad")).count(), 10);
    assert!(view(&solo).fabrication_outputs().is_err());

    // Pasting a paired copy onto an overlapping outline leaves unmatched edges unresolved.
    let mut overlap = bound();
    let overlap_sheet = overlap.project().unwrap().sheet_target().id();
    overlap
        .apply(
            PASTE,
            &json!({
                "text": text,
                "x_nm": 5_000_000,
                "y_nm": 0,
                "schematic_targets": targets(sheet_id, overlap_sheet, 5_000_000),
                "expected_revision": overlap.revision()
            }),
        )
        .unwrap();
    assert_eq!(overlap.project().unwrap().board.castellations.len(), 10);
    assert!(view(&overlap).fabrication_outputs().is_err());

    // Cutting both objects prunes stale bindings and reusing them on paste restores valid bindings.
    let mut moved = bound();
    let moved_fp = view(&moved).footprints().next().unwrap().id;
    let moved_outline = view(&moved).authored_outline()[0].id;
    let cut =
        moved.execute(CUT, &json!({"items":{"footprints":[moved_fp],"drawings":[moved_outline]},"expected_revision":moved.revision()})).unwrap();
    assert!(moved.project().unwrap().board.castellations.is_empty());
    moved
        .apply(
            PASTE,
            &json!({
                "text": cut["clipboard"],
                "reuse_components": true,
                "x_nm": 30_000_000,
                "y_nm": 5_000_000,
                "rotation": 180,
                "expected_revision": moved.revision()
            }),
        )
        .unwrap();
    assert_eq!(moved.project().unwrap().board.castellations.len(), 10);
    assert!(view(&moved).fabrication_outputs().is_ok());
}

/// A bound module at the origin whose pads 1 and 2, at y = 1.9 and 3.8 mm, are the start of a saved
/// differential pair, with the left board edge at `edge_x`. Returns the module's ID and the pair.
fn pair_module(edge_x: i64) -> (Session, String, Uuid) {
    pair_with_bore(edge_x, false)
}

fn pair_with_bore(edge_x: i64, large: bool) -> (Session, String, Uuid) {
    use crate::{
        ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR,
        board::{definition::basic_components, power::resolve_net_membership, setup::LayerPurpose},
        nets::{CREATE_PAIR, ClassTarget, PROMOTE, State, new_pair_id},
    };
    let item = module_with_pads(true, |pad| {
        pad.center.y_nm = (pad.center.y_nm / 1_270_000) * 1_900_000;
        if large && matches!(pad.number.as_str(), "1" | "2") {
            pad.width_nm = 2_400_000;
            pad.height_nm = 2_400_000;
            pad.drill_nm = Some(2_000_000);
            pad.center.y_nm = if pad.number == "1" { 1_500_000 } else { 4_200_000 };
        } else if large {
            pad.center.y_nm += 1_000_000;
        }
    });
    let definition = item.footprint().unwrap();
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let manifest =
        json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Castellated module fixture","license":definition.license})
            .to_string();
    let native = item.export_native().unwrap().to_string();
    s.execute("library.load_source", &json!({"source":"castellated-fixture","documents":{"library.json":manifest,"footprints/module.json":native}}))
        .unwrap();
    for x in [0_i64, 10_000_000] {
        s.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), format!("component-{}", symbol.component))).collect();
    let unused: Vec<_> = definition.pads.iter().skip(2).map(|pad| &pad.number).collect();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({
            "component":symbols[0].1,"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"unconnected_pads":unused,"expected_revision":s.revision()
        }),
    )
    .unwrap();
    let peer_def = basic_components("resistor-0402").unwrap();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({
            "component":symbols[1].1,"library":peer_def.library,"definition":peer_def.id,
            "definition_revision":peer_def.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()
        }),
    )
    .unwrap();
    for terminal in ["1", "2"] {
        s.apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0].0,"terminal":terminal},"to":{"symbol":symbols[1].0,"terminal":terminal},"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":symbols[0].1,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":symbols[1].1,"x_nm":15_000_000,"y_nm":10_000_000,"expected_revision":s.revision()}))
        .unwrap();
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "layer":outline_layer,"closed":true,
            "points":[{"x_nm":edge_x,"y_nm":0},{"x_nm":20_000_000,"y_nm":0},{"x_nm":20_000_000,"y_nm":22_000_000},{"x_nm":edge_x,"y_nm":22_000_000}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let board = view(&s).target.board;
    s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let fp_id = view(&s).footprints().find(|f| f.position == Point { x_nm: 0, y_nm: 0 }).unwrap().id;

    for terminal in ["1", "2"] {
        let rev = s.revision();
        s.apply(PROMOTE, &json!({"anchor":{"symbol":symbols[0].0,"terminal":terminal},"expected_revision":rev})).unwrap();
    }
    let net_of = |s: &Session, number: &str| {
        let board_view = view(s);
        let membership = board_view
            .footprints()
            .find(|f| f.id == fp_id)
            .and_then(|f| f.pads.into_iter().find(|p| p.number == number))
            .and_then(|p| p.net_membership)
            .unwrap();
        let project = s.project().unwrap();
        project
            .net_registry
            .records
            .iter()
            .filter(|record| matches!(record.state, State::Active {}))
            .find(|record| {
                let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: record.id };
                matches!(resolve_net_membership(project, board_view, &target), Ok((resolved, _)) if resolved == membership)
            })
            .unwrap()
            .id
    };
    let (pos_net, neg_net) = (net_of(&s, "1"), net_of(&s, "2"));
    let pair = new_pair_id().unwrap();
    s.apply(CREATE_PAIR, &json!({"pair":pair,"name":"CAST_D","positive":pos_net,"negative":neg_net,"expected_revision":s.revision()})).unwrap();
    (s, fp_id, pair)
}

/// Route pads 1 and 2 of [`pair_module`] as a bundle and then as a pair under the default rules,
/// each time without an edge finding. Every end keeps `width_nm / 2` and 0.3 mm from the edge.
fn route_both_ways(edge_x: i64, width_nm: i64, large: bool) {
    use crate::{ROUTE_PAIR, board::track::bundle_route::ROUTE_BUNDLE};
    let (mut s, module, pair) = pair_with_bore(edge_x, large);
    if large {
        let dsn = view(&s).specctra_dsn().unwrap();
        let pins: Vec<_> = dsn.file.contents.lines().filter(|line| line.trim_start().starts_with("(pin Round_2400 ")).collect();
        assert_eq!(pins.len(), 2, "{}", dsn.file.contents);
        assert!(pins.iter().all(|pin| pin.split_whitespace().nth(3) == Some("1100")), "{pins:?}");
    }
    let front = copper_layers(&s)[0];
    let [first, second] = ["1", "2"].map(|pad| json!({"footprint":module,"pad":pad}));
    let centerline = [Point { x_nm: 4_000_000, y_nm: 2_850_000 }, Point { x_nm: 10_000_000, y_nm: 2_850_000 }];
    let bundle = json!({"layer":front,"starts":[first,second],"centerline":centerline,"width_nm":width_nm,"gap_nm":200_000});
    let coupled = json!({
        "pair":pair,"layer":front,"centerline":centerline,"width_nm":width_nm,"gap_nm":200_000,"start_positive":first,"start_negative":second
    });
    for (command, mut params) in [(ROUTE_BUNDLE, bundle), (ROUTE_PAIR, coupled)] {
        params["expected_revision"] = json!(s.revision());
        s.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
        let board = view(&s);
        let inside = edge_x + 300_000 + width_nm / 2;
        assert!(!board.tracks().is_empty());
        assert!(board.tracks().iter().all(|track| track.start.x_nm.min(track.end.x_nm) >= inside), "{command}: {:?}", board.tracks());
        for pad in board.footprints().find(|f| f.id == module).unwrap().pads.iter().take(2) {
            let joined = board.tracks().iter().any(|track| {
                [track.start, track.end].into_iter().any(|end| {
                    let radius = ((end.x_nm - pad.center.x_nm) as f64).hypot((end.y_nm - pad.center.y_nm) as f64);
                    pad.contact_covers(front, end) && radius >= pad.drill_nm.unwrap() as f64 / 2.
                })
            });
            assert!(joined, "{command}: a track ends on the copper left of pad {}", pad.number);
        }
        let report = board.check_design(Rules::default());
        assert!(!report.counts.contains_key(&Kind::EdgeClearance), "{command}: {report:?}");
        s.apply("edit.undo", &json!({})).unwrap();
    }
}

#[test]
fn castellated_pads_cut_through_the_hole_centre_route_at_the_default_edge_clearance() {
    route_both_ways(0, 150_000, false);
    // Three quarters of the 1.2 mm radius is in the 1 mm bore, not on its ring.
    route_both_ways(0, 150_000, true);
    // The usual contact is too near the edge for this width, but the copper reaches far enough.
    route_both_ways(0, 600_000, false);
    // The last nanometre of legal depth, then only the point of tangency.
    route_both_ways(0, 899_998, false);
    route_both_ways(0, 900_000, false);
}

#[test]
fn castellated_offset_crossing_routes_on_retained_piece_with_edge_clearance() {
    use crate::{ROUTE_PAIR, board::geometry::Contour};
    let (mut s, fp_id, pair) = pair_module(200_000);
    let front = copper_layers(&s)[0];
    let fp = view(&s).footprints().find(|f| f.position == Point { x_nm: 0, y_nm: 0 }).unwrap();
    let pad1 = fp.pads.iter().find(|pad| pad.number == "1").unwrap();
    let pad2 = fp.pads.iter().find(|pad| pad.number == "2").unwrap();
    let c1 = pad1.contact_on(front).expect("offset castellation pad 1 has an on-board contact");
    let c2 = pad2.contact_on(front).expect("offset castellation pad 2 has an on-board contact");
    assert!(c1.x_nm > 200_000 && c2.x_nm > 200_000, "contacts must lie on retained material: {c1:?} {c2:?}");
    assert!(pad1.contact_contour_on(front, Some(c1)).unwrap().touches(&Contour::capsule(c1, c1, 0.)));
    assert!(!pad1.contact_covers(front, pad1.center), "discarded drill center is excluded from route land coverage");
    let centerline = [Point { x_nm: 3_000_000, y_nm: 2_850_000 }, Point { x_nm: 10_000_000, y_nm: 2_850_000 }];

    // An explicit "at" point in the discarded material is rejected by route land resolution.
    let discarded_err = s
        .execute(
            ROUTE_PAIR,
            &json!({
                "pair":pair,"layer":front,"centerline":centerline,"width_nm":150_000,"gap_nm":200_000,
                "start_positive":{"footprint":fp_id,"pad":"1","at":{"x_nm":0,"y_nm":1_900_000}},
                "start_negative":{"footprint":fp_id,"pad":"2"},"expected_revision":s.revision()
            }),
        )
        .unwrap_err()
        .to_string();
    assert!(discarded_err.contains("has no copper on this layer"), "{discarded_err}");
    route_both_ways(200_000, 150_000, false);
}

/// A pad without room is named with the clearance, and nothing is routed.
#[test]
fn castellated_pad_without_room_for_the_track_is_refused_by_name() {
    use crate::{ROUTE_PAIR, board::track::bundle_route::ROUTE_BUNDLE};
    let (mut s, module, pair) = pair_module(0);
    let front = copper_layers(&s)[0];
    let [first, second] = ["1", "2"].map(|pad| json!({"footprint":module,"pad":pad}));
    let centerline = [Point { x_nm: 4_000_000, y_nm: 2_850_000 }, Point { x_nm: 10_000_000, y_nm: 2_850_000 }];
    // The required setback exceeds the 0.75 mm copper radius by just one nanometre.
    let bundle = json!({"layer":front,"starts":[first,second],"centerline":centerline,"width_nm":900_002,"gap_nm":200_000});
    let coupled = json!({
        "pair":pair,"layer":front,"centerline":centerline,"width_nm":900_002,"gap_nm":200_000,"start_positive":first,"start_negative":second
    });
    for (command, mut params) in [(ROUTE_BUNDLE, bundle), (ROUTE_PAIR, coupled)] {
        params["expected_revision"] = json!(s.revision());
        let error = s.execute(command, &params).unwrap_err().to_string();
        assert!(error.contains(&format!("castellated pad {module}:1 ")) && error.contains("300000 nm edge clearance"), "{command}: {error}");
        assert!(view(&s).tracks().is_empty());
    }
}

/// Pre-route, Specctra, test points and the drawn finished land read the copper the board edge
/// leaves, not the whole land. The ring stays the one that was plated.
#[test]
fn castellated_readers_use_only_the_copper_left_on_the_board() {
    let (mut s, module, _) = pair_module(0);
    let front = copper_layers(&s)[0];
    let board = view(&s);
    let placed = board.footprints().find(|f| f.id == module).unwrap();
    for pad in &placed.pads {
        let copper = pad.finished_copper_on(front);
        assert_eq!(copper.len(), 1);
        assert!(copper[0].bounds()[0] >= -1., "{:?}", copper[0].bounds());
        assert!(copper[0].boundary_margin_nm(pad.center) <= 1., "no probe fits at a centre on the edge");
        let contact = pad.contact_on(front).unwrap();
        assert!(copper[0].boundary_margin_nm(contact) > 0.);
        for land in [pad.board_land_on(front), pad.joined_land_on(front)] {
            assert_eq!(land.unwrap().contour().bounds().map(|value| value.round()), copper[0].bounds().map(|value| value.round()));
        }
        assert_eq!(pad.finished_copper().len(), 1, "both layers share one land");
        let mut moved = pad.clone();
        moved.transform_default_land(|at| Point { x_nm: at.x_nm + 5_000_000, ..at }, 0, false);
        assert!(!moved.is_cut(), "a preview away from its place is not cut by the old edge");
        assert_eq!(moved.board_land_on(front), moved.copper_land_on(front));
    }
    let statistics = s.statistics_query(&json!({})).unwrap();
    assert_eq!(statistics["statistics"]["smallest"]["annular_ring"]["value"]["value_nm"], json!(350_000.));
    let report = crate::board::preroute::evaluate_preroute(board, s.revision(), None).unwrap();
    assert!(!report.findings.iter().any(|finding| finding.object_ids.iter().any(|id| id.starts_with(&module))), "{:?}", report.findings);

    // Every module pin is a point where a default track can end, with its copper relative to it.
    let export = board.specctra_dsn().unwrap();
    assert!(!export.findings.iter().any(|finding| finding["kind"] == "unsupported_pad_shape"), "{:?}", export.findings);
    let text = &export.file.contents;
    let pins: Vec<f64> = text
        .lines()
        .filter(|line| line.trim_start().starts_with("(pin Round_1500 "))
        .map(|line| line.trim().trim_end_matches(')').split(' ').nth(3).unwrap().parse().unwrap())
        .collect();
    assert_eq!(pins, vec![562.5; 10], "{text}");
    let shape = text.lines().find(|line| line.contains("(shape (polygon ")).unwrap();
    let numbers: Vec<f64> = shape.split([' ', ')']).filter_map(|word| word.parse().ok()).skip(1).collect();
    let (left, right) = numbers.as_chunks::<2>().0.iter().fold((f64::MAX, f64::MIN), |(left, right), at| (left.min(at[0]), right.max(at[0])));
    assert!(left == -562.5 && (187.3..=187.5).contains(&right), "the polygon runs from the board edge to the end of the pad: {shape}");

    let params = json!({"purpose":"fabrication","side":"top","spacing_nm":100_000,"land_nm":100_000,"expected_revision":s.revision()});
    s.execute(crate::CHOOSE_TEST_POINTS, &params).unwrap();
    assert!(view(&s).placement(&module).unwrap().test_points.is_empty(), "a probe at the hole centre has no copper round it");
}

#[test]
fn castellated_pad_copper_artwork_clips_to_board_outline() {
    use crate::{
        board::{
            definition::USER_ARTWORK_FORMAT,
            user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    let mut s = bound();
    let mut next = s.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut next).board);
    let key = board.footprints()[0].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: "1".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: -2_000_000, y_nm: 1_000_000 }, max: Point { x_nm: 500_000, y_nm: 1_540_000 } },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    s.open_snapshot(next);
    let fp = view(&s).footprints().next().unwrap();
    assert!(fp.pad_copper_error.is_none(), "{:?}", fp.pad_copper_error);
    let front = copper_layers(&s)[0];
    let lands = track::lands(view(&s));
    let pad1_key = (fp.id, "1".to_owned());
    let probe = |id: u128, x_nm: i64| track::Track {
        id: Uuid::from_u128(id),
        locked: false,
        layer: front,
        width_nm: 150_000,
        start: Point { x_nm, y_nm: 1_270_000 },
        end: Point { x_nm, y_nm: 1_370_000 },
    };
    let outside = probe(1, -1_500_000);
    let inside = probe(2, 400_000);
    let (islands, _) = track::islands(&lands, &[outside.clone(), inside.clone()], &[]);
    let pad_island = islands.pads[&pad1_key];
    assert_ne!(islands.tracks[&outside.id], pad_island, "pad-owned copper outside profile must stay disconnected");
    assert_eq!(islands.tracks[&inside.id], pad_island, "pad-owned copper inside profile stays connected");
    let report = view(&s).check_design(Default::default());
    assert!(!report.counts.contains_key(&Kind::OutsideBoard), "{report:?}");
    assert!(!report.counts.contains_key(&Kind::EdgeClearance), "{report:?}");
}

#[test]
fn castellated_comparison_islands_does_not_exempt_detached_lobe_tie() {
    use crate::board::{
        compound_pad::{Anchor, CompoundPad, Primitive},
        pad_groups::{DirectPadTies, Group},
    };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let u_shape = CompoundPad {
        anchor: Anchor::Circle,
        primitives: vec![
            Primitive::Line { start: p(0, 0), end: p(-1_500_000, 0), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 0), end: p(-1_500_000, 3_000_000), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 3_000_000), end: p(1_500_000, 3_000_000), stroke_nm: 300_000 },
        ],
    };
    let item = module_with_pads(true, |pad| match pad.number.as_str() {
        "9" => {
            pad.castellated = false;
            pad.center = p(1_000_000, 15_700_000);
        }
        "10" => {
            pad.shape = PadShape::Compound { geometry: std::sync::Arc::new(u_shape.clone()), offset_nm: 0, paste_anchor_height_nm: None };
        }
        _ => {}
    });
    let mut s = place_castellated_board(&item, 0);
    let mut next = s.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut next).board);
    let key = board.footprints()[0].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.net_ties.push(Group { id: "tie-1".into(), pads: vec!["9".into(), "10".into()] });
    s.open_snapshot(next);
    let board_id = view(&s).target.board;
    s.apply(BIND_CASTELLATIONS, &json!({"board":board_id,"expected_revision":s.revision()})).unwrap();
    let front = copper_layers(&s)[0];
    let lands = track::lands(view(&s));
    let fp_id = view(&s).footprints().next().unwrap().id;
    let pad9 = lands.iter().position(|land| land.key == (fp_id.clone(), "9".into())).unwrap();
    let pad10_barrel = lands.iter().position(|land| land.key == (fp_id.clone(), "10".into()) && land.barrel_connected).unwrap();
    let pad10_detached =
        lands.iter().position(|land| land.key == (fp_id.clone(), "10".into()) && !land.barrel_connected && land.layers == vec![front]).unwrap();
    let ties = DirectPadTies::capture(view(&s));
    let (groups, _) = track::comparison_islands(&lands, &[], &[], &ties);
    assert!(
        groups.iter().any(|group| group.contains(&pad9) && group.contains(&pad10_detached)),
        "detached castellation lobe touching paired net-tie pad must not be exempted: {groups:?}"
    );
    assert!(
        !groups.iter().any(|group| group.contains(&pad9) && group.contains(&pad10_barrel)),
        "barrel-connected land stays separate from detached lobe: {groups:?}"
    );
}

#[test]
fn castellated_pad_edit_rejects_moving_contact_onto_detached_lobe() {
    use crate::board::compound_pad::{Anchor, CompoundPad, Primitive};
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let u_shape = CompoundPad {
        anchor: Anchor::Circle,
        primitives: vec![
            Primitive::Line { start: p(0, 0), end: p(-1_500_000, 0), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 0), end: p(-1_500_000, 3_000_000), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 3_000_000), end: p(1_500_000, 3_000_000), stroke_nm: 300_000 },
        ],
    };
    let item = module_with_pads(true, |pad| {
        if pad.number == "10" {
            let tall = LandGeometry { width_nm: 3_000_000, height_nm: 7_000_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 };
            let land = OffsetLand { geometry: tall, offset: p(0, 0) };
            let copper = vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }];
            pad.pad_stack = Some(Box::new(PadStack { copper, ..Default::default() }));
        }
    });
    let mut s = place_castellated_board(&item, 0);
    let board = view(&s).target.board;
    s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let front = copper_layers(&s)[0];
    let fp_id = view(&s).footprints().next().unwrap().id;
    s.apply(
        crate::ADD_TRACKS,
        &json!({
            "layer":front,"width_nm":150_000,
            "points":[{"x_nm":1_000_000,"y_nm":15_700_000},{"x_nm":2_000_000,"y_nm":15_700_000}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let detached_override = LandGeometry {
        width_nm: 1_500_000,
        height_nm: 1_500_000,
        rotation: 0,
        shape: PadShape::Compound { geometry: std::sync::Arc::new(u_shape), offset_nm: 0, paste_anchor_height_nm: None },
        corner_radius_nm: 0,
    };
    let before = s.snapshot().unwrap();
    let mut after = before.clone();
    let board_after = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut after).board);
    let key = board_after.footprints()[0].key().unwrap();
    let definition = std::sync::Arc::make_mut(board_after.definitions.get_mut(&key).unwrap());
    let pad10 = definition.pads.iter_mut().find(|pad| pad.number == "10").unwrap();
    pad10.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Mounting,
            feature: LayerFeature::Shape { land: OffsetLand { geometry: detached_override, offset: p(0, 0) } },
        }],
        ..Default::default()
    }));
    let target = before.board_target().unwrap();
    assert!(
        track::pad_edit_loses_contact(before.board_view(target).unwrap(), after.board_view(target).unwrap(), &fp_id, "10"),
        "moving contact from barrel-connected copper onto a detached castellation lobe must report lost contact"
    );
}

#[test]
fn castellated_net_join_joins_non_adjacent_barrel_lands_across_detached_lobe() {
    use crate::{
        ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR,
        board::{
            compound_pad::{Anchor, CompoundPad, Primitive},
            definition::basic_components,
            setup::LayerPurpose,
        },
    };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let u_shape = CompoundPad {
        anchor: Anchor::Circle,
        primitives: vec![
            Primitive::Line { start: p(0, 0), end: p(-1_500_000, 0), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 0), end: p(-1_500_000, 3_000_000), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 3_000_000), end: p(1_500_000, 3_000_000), stroke_nm: 300_000 },
        ],
    };
    let item = module_with_pads(true, |pad| {
        pad.center.y_nm = (pad.center.y_nm / 1_270_000) * 1_900_000;
        if pad.number == "10" {
            let front_u = LandGeometry {
                width_nm: 1_500_000,
                height_nm: 1_500_000,
                rotation: 0,
                shape: PadShape::Compound { geometry: std::sync::Arc::new(u_shape.clone()), offset_nm: 0, paste_anchor_height_nm: None },
                corner_radius_nm: 0,
            };
            let copper = vec![CopperOverride {
                layer: CopperSelector::Mounting,
                feature: LayerFeature::Shape { land: OffsetLand { geometry: front_u, offset: p(0, 0) } },
            }];
            pad.pad_stack = Some(Box::new(PadStack { copper, ..Default::default() }));
        }
    });
    let definition = item.footprint().unwrap();
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let manifest =
        json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Castellated barrel join fixture","license":definition.license})
            .to_string();
    let native = item.export_native().unwrap().to_string();
    s.execute(
        "library.load_source",
        &json!({"source":"castellated-join-fixture","documents":{"library.json":manifest,"footprints/module.json":native}}),
    )
    .unwrap();
    for x in [0_i64, 10_000_000, 20_000_000] {
        s.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), format!("component-{}", symbol.component))).collect();
    let unused: Vec<_> = definition.pads.iter().filter(|pad| pad.number != "1" && pad.number != "2").map(|pad| &pad.number).collect();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({
            "component":symbols[0].1,"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"unconnected_pads":unused,"expected_revision":s.revision()
        }),
    )
    .unwrap();
    let peer_def = basic_components("resistor-0402").unwrap();
    for (_, component) in &symbols[1..] {
        s.apply(
            ASSIGN_FOOTPRINT,
            &json!({
                "component":component,"library":peer_def.library,"definition":peer_def.id,
                "definition_revision":peer_def.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()
            }),
        )
        .unwrap();
    }
    s.apply(
        CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0].0,"terminal":"1"},"to":{"symbol":symbols[1].0,"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0].0,"terminal":"2"},"to":{"symbol":symbols[2].0,"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":symbols[0].1,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":symbols[1].1,"x_nm":5_000_000,"y_nm":19_000_000,"expected_revision":s.revision()}))
        .unwrap();
    s.apply(
        PLACE_ASSIGNED_FOOTPRINT,
        &json!({"component":symbols[2].1,"x_nm":5_000_000,"y_nm":23_000_000,"side":"back","expected_revision":s.revision()}),
    )
    .unwrap();
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "layer":outline_layer,"closed":true,
            "points":[{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0},{"x_nm":20_000_000,"y_nm":26_000_000},{"x_nm":0,"y_nm":26_000_000}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let board = view(&s).target.board;
    s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let layers = copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let fp_id = view(&s).footprints().find(|f| f.position == p(0, 0)).unwrap().id;
    let pad10_flags: Vec<_> =
        track::lands(view(&s)).into_iter().filter(|land| land.key == (fp_id.clone(), "10".into())).map(|land| land.barrel_connected).collect();
    assert_eq!(pad10_flags, vec![true, false, true], "detached land must sit between the two barrel-connected lands");
    let r1_pad1 = view(&s).footprints().find(|f| f.position == p(5_000_000, 19_000_000)).unwrap().pads[0].center;
    let r2_pad1 = view(&s).footprints().find(|f| f.position == p(5_000_000, 23_000_000)).unwrap().pads[0].center;
    s.apply(
        crate::ADD_TRACKS,
        &json!({
            "layer":front,"width_nm":150_000,
            "points":[r1_pad1, {"x_nm":500_000,"y_nm":19_000_000}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let err = s
        .apply(
            crate::ADD_TRACKS,
            &json!({
                "layer":back,"width_nm":150_000,
                "points":[r2_pad1, {"x_nm":500_000,"y_nm":19_000_000}],
                "expected_revision":s.revision()
            }),
        )
        .unwrap_err();
    let details = match err {
        CommandError::JoinsNets { details, .. } => details,
        other => panic!("expected JoinsNets across unassigned castellated barrel, got {other:?}"),
    };
    assert!(details.get("obstacle").is_some(), "expected located join details across non-adjacent barrel lands: {details}");
}

#[test]
fn castellated_route_quality_reports_dangling_stub_on_detached_lobe() {
    use crate::{
        ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR,
        board::{
            compound_pad::{Anchor, CompoundPad, Primitive},
            definition::basic_components,
            setup::LayerPurpose,
        },
    };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let u_shape = CompoundPad {
        anchor: Anchor::Circle,
        primitives: vec![
            Primitive::Line { start: p(0, 0), end: p(-1_500_000, 0), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 0), end: p(-1_500_000, 3_000_000), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 3_000_000), end: p(1_500_000, 3_000_000), stroke_nm: 300_000 },
        ],
    };
    let item = module_with_pads(true, |pad| {
        pad.center.y_nm = (pad.center.y_nm / 1_270_000) * 1_900_000;
        if pad.number == "10" {
            pad.shape = PadShape::Compound { geometry: std::sync::Arc::new(u_shape.clone()), offset_nm: 0, paste_anchor_height_nm: None };
        }
    });
    let definition = item.footprint().unwrap();
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let manifest =
        json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Castellated stub fixture","license":definition.license})
            .to_string();
    let native = item.export_native().unwrap().to_string();
    s.execute(
        "library.load_source",
        &json!({"source":"castellated-stub-fixture","documents":{"library.json":manifest,"footprints/module.json":native}}),
    )
    .unwrap();
    for x in [0_i64, 10_000_000] {
        s.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), format!("component-{}", symbol.component))).collect();
    let unused: Vec<_> = definition.pads.iter().filter(|pad| pad.number != "1" && pad.number != "10").map(|pad| &pad.number).collect();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({
            "component":symbols[0].1,"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"10","2":"1"},"unconnected_pads":unused,"expected_revision":s.revision()
        }),
    )
    .unwrap();
    let peer_def = basic_components("resistor-0402").unwrap();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({
            "component":symbols[1].1,"library":peer_def.library,"definition":peer_def.id,
            "definition_revision":peer_def.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()
        }),
    )
    .unwrap();
    s.apply(
        CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0].0,"terminal":"1"},"to":{"symbol":symbols[1].0,"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":symbols[0].1,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":symbols[1].1,"x_nm":5_000_000,"y_nm":22_000_000,"expected_revision":s.revision()}))
        .unwrap();
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "layer":outline_layer,"closed":true,
            "points":[{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0},{"x_nm":20_000_000,"y_nm":25_000_000},{"x_nm":0,"y_nm":25_000_000}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let board = view(&s).target.board;
    s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let front = copper_layers(&s)[0];
    let r1_pad1 = view(&s).footprints().find(|f| f.position == p(5_000_000, 22_000_000)).unwrap().pads[0].center;
    s.apply(
        crate::ADD_TRACKS,
        &json!({
            "layer":front,"width_nm":150_000,
            "points":[r1_pad1, {"x_nm":1_000_000,"y_nm":22_000_000}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let report = s.route_quality_query(&json!({})).unwrap();
    let findings = report["route_quality"]["findings"].as_array().unwrap();
    assert!(
        findings.iter().any(|finding| finding["kind"] == "dangling_end"),
        "track ending on detached castellation lobe must report dangling_end: {report}"
    );
}

#[test]
fn castellated_drc_reports_worst_crossing_across_later_layer_groups() {
    let item = module_with_pads(true, |pad| {
        if pad.number == "1" {
            let large_back = LandGeometry { width_nm: 2_600_000, height_nm: 2_600_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };
            let copper = vec![CopperOverride {
                layer: CopperSelector::Opposite,
                feature: LayerFeature::Shape { land: OffsetLand { geometry: large_back, offset: Point { x_nm: 0, y_nm: 0 } } },
            }];
            pad.pad_stack = Some(Box::new(PadStack { copper, ..Default::default() }));
        }
    });
    let mut s = place_castellated_board(&item, 0);
    let board = view(&s).target.board;
    s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    // F.Cu (radius 750 um) has 120 um gap (< 300 um clearance, crosses = false);
    // B.Cu (radius 1300 um) crosses y = 400 um (crosses = true).
    move_edge(&mut s, 0, 400_000);
    let report = view(&s).check_design(Default::default());
    let crossings: Vec<_> = report.violations.iter().filter(|v| v.message.contains("another board edge")).collect();
    assert_eq!(crossings.len(), 1, "{crossings:?}");
    assert!(crossings[0].measure.as_ref().is_some_and(|m| m.crosses), "later layer crossing must override earlier clearance: {crossings:?}");
    check_in_steps(&s);
}

#[test]
fn castellated_press_fit_rejected_by_binding_drc_and_fabrication() {
    use crate::board::{drc::castellation::Binding, finished_hole::FinishedHole};
    let item = module_with_pads(true, |pad| {
        if pad.number == "1" {
            pad.finished_hole = Some(FinishedHole { tolerance: None, press_fit: true });
        }
    });
    let mut s = place_castellated_board(&item, 0);
    let board = view(&s).target.board;
    let err = s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap_err().to_string();
    assert!(err.contains("press-fit"), "expected press-fit binding refusal, got: {err}");
    let fp_id = view(&s).footprints().next().unwrap().id;
    let outline_id = view(&s).authored_outline()[0].id;
    let mut next = s.snapshot().unwrap();
    std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut next).board).castellations.insert(format!("{fp_id}:1"), Binding::new(outline_id, 3));
    s.open_snapshot(next);
    let report = view(&s).check_design(Default::default());
    let unresolved = report
        .violations
        .iter()
        .find(|v| v.message.contains("Unresolved castellated pad") && v.items.iter().any(|item| item == &format!("{fp_id}:1")));
    assert!(unresolved.is_some_and(|v| v.measure.is_none()), "press-fit castellation must be unresolved and unwaivable: {report:?}");
    assert!(view(&s).fabrication_outputs().is_err());
}

#[test]
fn castellated_delete_footprints_and_drawing_prune_stale_bindings() {
    let mut s = bound();
    assert_eq!(s.project().unwrap().board.castellations.len(), 10);
    let fp_id = view(&s).footprints().next().unwrap().id;
    s.apply(crate::DELETE_FOOTPRINTS, &json!({"footprints":[fp_id],"expected_revision":s.revision()})).unwrap();
    assert!(s.project().unwrap().board.castellations.is_empty());
    let inspected = s.inspect();
    assert!(inspected["project"]["boards"][0].get("castellations").is_none(), "{inspected}");
    let board_path = s.project().unwrap().board_document_path().unwrap();
    let saved_after_fp = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_after_fp = std::str::from_utf8(&saved_after_fp[&board_path]).unwrap();
    assert!(!board_after_fp.contains("pcbcraft-board/103"), "{board_after_fp}");
    assert!(!board_after_fp.contains("\"castellations\""), "{board_after_fp}");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.castellations.len(), 10);
    let outline_id = view(&s).authored_outline()[0].id;
    s.apply(crate::DELETE_DRAWING, &json!({"drawing":outline_id,"expected_revision":s.revision()})).unwrap();
    assert!(s.project().unwrap().board.castellations.is_empty());
    let saved_after_outline = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_after_outline = std::str::from_utf8(&saved_after_outline[&board_path]).unwrap();
    assert!(!board_after_outline.contains("pcbcraft-board/103"), "{board_after_outline}");
    assert!(!board_after_outline.contains("\"castellations\""), "{board_after_outline}");
}

fn add_tracks(s: &mut Session, layer: Uuid, points: &[Point]) {
    s.apply(crate::ADD_TRACKS, &json!({"layer":layer,"width_nm":150_000,"points":points,"expected_revision":s.revision()})).unwrap();
}

/// Place a via assigned to the module's terminal 2 (pad 10) on a branch to its loose arm.
fn assigned_on_branch(s: &mut Session, module: &str, at: Point) -> String {
    let target = view(s).net_class_target_for_copper(&format!("{module}:10")).unwrap().unwrap();
    s.apply(crate::ADD_VIA, &json!({"at":at,"target":target,"expected_revision":s.revision()})).unwrap();
    view(s).vias()[0].id.to_string()
}

#[test]
fn castellated_loose_arm_is_not_a_pad_for_an_assigned_via() {
    let (mut s, module) = split_castellation(true);
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let front = copper_layers(&s)[0];
    let at = p(1_200_000, 21_000_000);
    let via = assigned_on_branch(&mut s, &module, at);
    add_tracks(&mut s, front, &[at, p(1_200_000, 22_000_000)]);
    let unconnected = |s: &Session| {
        check_in_steps(s);
        view(s).check_design(Default::default()).violations.iter().any(|v| v.kind == Kind::Unconnected && v.items.contains(&via))
    };
    assert!(unconnected(&s));
    add_tracks(&mut s, front, &[at, p(1_200_000, 19_000_000), p(500_000, 19_000_000)]);
    assert!(!unconnected(&s));
}

#[test]
fn castellated_hole_spacing_checks_loose_copper_with_the_same_name() {
    let (mut s, module) = split_castellation(true);
    let board = view(&s).target.board;
    let rules = view(&s).effective_rules().values;
    let hole = format!("{module}:10");
    // 3 mm pitch less the 0.4 mm drill radius and 0.15 mm half stroke.
    for (limit, count) in [(2_400_000, 0), (2_500_000, 1)] {
        s.apply(crate::SET_RULES, &json!({"board":board,"rules":rules,"hole_spacing":{"hole_to_copper_nm":limit},"expected_revision":s.revision()}))
            .unwrap();
        let report = s.check_design(&json!({})).unwrap();
        let hits =
            report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == "hole_to_copper" && v["items"] == json!([hole, hole])).count();
        assert_eq!(hits, count, "{report:#}");
        check_in_steps(&s);
    }
}

fn route_barrel(s: &mut Session) -> String {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let front = copper_layers(s)[0];
    let peer = view(s).footprints().find(|f| f.position == p(5_000_000, 22_000_000)).unwrap();
    let end = peer.pads.iter().find(|pad| pad.number == "1").unwrap().center;
    let id = peer.id.clone();
    add_tracks(s, front, &[p(500_000, 19_000_000), p(end.x_nm, 19_000_000), end]);
    id
}

#[test]
fn castellated_unroute_drops_a_spur_to_loose_copper_unless_a_via_anchors_it() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    for assigned in [false, true] {
        let (mut s, module) = split_castellation(true);
        let front = copper_layers(&s)[0];
        if assigned {
            assigned_on_branch(&mut s, &module, p(1_200_000, 21_000_000));
        }
        let peer = route_barrel(&mut s);
        add_tracks(&mut s, front, &[p(1_200_000, 19_000_000), p(1_200_000, 22_000_000)]);
        let mut params = json!({"board":view(&s).target.board,"from":{"footprint":module,"pad":"10"},"to":{"footprint":peer,"pad":"1"},"expected_revision":s.revision(),"dry_run":true});
        let preview = s.execute(crate::UNROUTE_CONNECTION, &params).unwrap();
        assert_eq!(preview["removed"]["tracks"].as_array().unwrap().len(), 3 - usize::from(assigned));
        params["dry_run"] = json!(false);
        let applied = s.execute(crate::UNROUTE_CONNECTION, &params).unwrap();
        assert_eq!(applied["removed"], preview["removed"]);
        assert_eq!(view(&s).tracks().len(), usize::from(assigned));
        assert_eq!(track::lands(view(&s)).iter().filter(|land| !land.barrel_connected).count(), 2);
    }
}

#[test]
fn castellated_package_credits_only_the_barrel_and_not_the_loose_arm() {
    let (mut s, module) = split_castellation(true);
    route_barrel(&mut s);
    let peer = view(&s).footprints().find(|f| f.position.x_nm == 10_000_000).unwrap().id;
    for touching in [false, true] {
        if touching {
            s.apply(
                crate::SET_FOOTPRINT_TRANSFORM,
                &json!({"footprint":peer,"x_nm":2_000_000,"y_nm":22_000_000,"rotation":0,"side":"front","expected_revision":s.revision()}),
            )
            .unwrap();
        }
        let board = view(&s);
        let reference = board.footprints().find(|f| f.id == module).unwrap().reference.into_owned();
        let archive = Archive::new(&board.fabrication_outputs().unwrap()).unwrap();
        let mut package = review::Package::read(archive.bytes()).unwrap();
        let report = board.check_fabrication_package(&package);
        assert!(report.incomplete.is_empty() && report.shorts.is_empty() && report.missing_pads.is_empty(), "{report:?}");
        assert_eq!(report.opens.len(), 1, "only the unrouted net of pin 1 stays open: {report:?}");
        assert!(!report.opens[0].fragments.iter().flatten().any(|p| p.reference == reference && p.pad == "10"));
        for layer in &mut package.layers {
            layer.castellated_hits.clear();
        }
        assert!(!board.check_fabrication_package(&package).incomplete.is_empty());
    }
}

/// Net-tie artwork may touch the plated part of a member pad, not copper cut off it.
#[test]
fn castellated_tie_bridge_does_not_approve_a_detached_lobe() {
    use crate::{
        board::{
            clearance::BoardGeometry,
            compound_pad::{Anchor, CompoundPad, Primitive},
            definition::USER_ARTWORK_FORMAT,
            pad_groups::Group,
            user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let u_shape = CompoundPad {
        anchor: Anchor::Circle,
        primitives: vec![
            Primitive::Line { start: p(0, 0), end: p(-1_500_000, 0), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 0), end: p(-1_500_000, 3_000_000), stroke_nm: 300_000 },
            Primitive::Line { start: p(-1_500_000, 3_000_000), end: p(1_500_000, 3_000_000), stroke_nm: 300_000 },
        ],
    };
    let item = module_with_pads(true, |pad| match pad.number.as_str() {
        "9" => {
            pad.castellated = false;
            pad.center = p(1_000_000, 15_700_000);
        }
        "10" => {
            pad.shape = PadShape::Compound { geometry: std::sync::Arc::new(u_shape.clone()), offset_nm: 0, paste_anchor_height_nm: None };
        }
        _ => {}
    });
    let mut s = place_castellated_board(&item, 0);
    let mut next = s.snapshot().unwrap();
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut next).board);
    let key = board.footprints()[0].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.net_ties.push(Group { id: "tie-1".into(), pads: vec!["9".into(), "10".into()] });
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "tie-1".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: p(500_000, 15_600_000), max: p(900_000, 15_800_000) },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    s.open_snapshot(next);
    let board = view(&s).target.board;
    s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let error = view(&s).require_pad_group_geometry_support().unwrap_err();
    assert!(
        error.contains("\"tie-1\"") && error.contains("has disconnected pads"),
        "the bridge touches only the lobe that profiling cut off: {error}"
    );
    // With the edge clear of the pad its copper is whole again, so the same contact is approved.
    move_edge(&mut s, -2_000_000, 0);
    view(&s).require_pad_group_geometry_support().unwrap();
    assert!(BoardGeometry::try_with_arcs(view(&s)).unwrap().unauthorized_tie_contacts().is_empty());
}

/// Tracks on the plated part and on a loose piece both follow a moved module.
#[test]
fn castellated_module_move_carries_barrel_and_lobe_tracks() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, module) = split_castellation(true);
    let front = copper_layers(&s)[0];
    add_tracks(&mut s, front, &[p(600_000, 19_000_000), p(3_000_000, 19_000_000)]);
    add_tracks(&mut s, front, &[p(1_200_000, 22_000_000), p(3_000_000, 22_000_000)]);
    let before = s.snapshot().unwrap();
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":module,"x_nm":0,"y_nm":500_000,"rotation":0,"side":"front","expected_revision":s.revision()}),
    )
    .unwrap();
    let ends = |tracks: &[track::Track]| {
        let mut ends: Vec<_> = tracks.iter().map(|track| [track.start, track.end].map(|at| (at.x_nm, at.y_nm))).collect();
        ends.sort_unstable();
        ends
    };
    let expected = [[(600_000, 19_500_000), (3_000_000, 19_000_000)], [(1_200_000, 22_500_000), (3_000_000, 22_000_000)]];
    assert_eq!(ends(view(&s).tracks()), expected);

    // The direct and the stepped pass agree when each starts from the unmoved tracks.
    let mut candidate = s.project().unwrap().clone();
    std::sync::Arc::make_mut(&mut candidate.board).tracks = before.board.tracks.clone();
    let target = before.board_target().unwrap();
    let moved: std::collections::BTreeSet<_> = [module].into();
    let carried = track::carry(before.board_view(target).unwrap(), candidate.board_view(target).unwrap(), &moved).unwrap();
    assert_eq!(ends(&carried), expected);
    let mut pass = track::CarryPass::new(candidate, moved, target);
    assert!((0..64).any(|_| pass.step(&before, 1).unwrap()), "the stepped pass finishes");
    let (finished, _, added) = pass.finish();
    assert_eq!(added.len(), 2);
    assert_eq!(ends(&finished.board.tracks), expected);
}

/// Without an accepted netlist, a loose piece must not turn its pad into a made-up net.
#[test]
fn castellated_lobe_track_gets_no_made_up_net_without_a_baseline() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, _) = split_castellation(false);
    let front = copper_layers(&s)[0];
    add_tracks(&mut s, front, &[p(1_200_000, 22_000_000), p(3_000_000, 22_000_000)]);
    let mut next = s.snapshot().unwrap();
    std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut next).board).baseline = None;
    s.open_snapshot(next);
    let output = view(&s).fabrication_outputs().unwrap();
    let copper = file(&output, "-Top.gbr");
    assert!(copper.contains("CastellatedPad"));
    assert!(!copper.contains("Unconnected"), "{copper}");
}

/// A binding to an edge that a footprint helps to draw outlives unrelated edits.
#[test]
fn castellated_joined_profile_bindings_survive_unrelated_edits() {
    use crate::board::{definition::USER_ARTWORK_FORMAT, setup::LayerPurpose};
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, module) = split_castellation(true);
    let board = view(&s).target.board;
    let mut next = s.snapshot().unwrap();
    let data = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut next).board);
    let key = data.footprints().iter().find(|f| format!("footprint-{}", f.id) == module).unwrap().key().unwrap();
    let definition = std::sync::Arc::make_mut(data.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.outline_segments = vec![vec![p(0, 0), p(0, 25_000_000)]];
    s.open_snapshot(next);
    let outline = view(&s).authored_outline()[0].id;
    let open = [p(0, 25_000_000), p(20_000_000, 25_000_000), p(20_000_000, 0), p(0, 0)];
    s.apply(crate::SET_DRAWING, &json!({"drawing":outline,"closed":false,"points":open,"expected_revision":s.revision()})).unwrap();
    s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let bindings = s.project().unwrap().board.castellations.clone();
    assert_eq!(bindings.len(), 10);
    assert!(bindings.values().all(|binding| binding.drawing() != outline), "the joined contour has its own identity");
    assert!(view(&s).fabrication_outputs().is_ok());
    let edge_findings = |s: &Session| view(s).check_design(Rules::default()).counts.get(&Kind::EdgeClearance).copied();
    let findings = edge_findings(&s);

    let silk = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen).unwrap().id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({"layer":silk,"closed":false,"stroke_nm":150_000,"points":[p(12_000_000, 12_000_000), p(14_000_000, 12_000_000)],"expected_revision":s.revision()}),
    )
    .unwrap();
    let r2 = view(&s).footprints().find(|f| f.position == p(10_000_000, 5_000_000)).unwrap().id;
    s.apply(crate::DELETE_FOOTPRINTS, &json!({"footprints":[r2],"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.project().unwrap().board.castellations, bindings);
    assert!(view(&s).fabrication_outputs().is_ok());
    assert_eq!(edge_findings(&s), findings);

    s.apply(crate::DELETE_FOOTPRINTS, &json!({"footprints":[module],"expected_revision":s.revision()})).unwrap();
    assert!(s.project().unwrap().board.castellations.is_empty());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.castellations, bindings);
}

/// An accepted board update drops the bindings of a package that has no castellated pads.
#[test]
fn castellated_board_update_drops_bindings_with_the_package() {
    let update = |s: &mut Session, library: &str, id: &str, revision: Value, unused: Vec<String>| {
        let component = s.project().unwrap().components().next().unwrap().id();
        s.apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":library,"definition":id,"definition_revision":revision,"mapping":{"1":"1","2":"2"},"unconnected_pads":unused,"expected_revision":s.revision()}),
        )
        .unwrap();
        let preview = s.execute(crate::PREVIEW_UPDATE, &json!({"expected_revision":s.revision()})).unwrap()["board_update_preview"].clone();
        s.apply(crate::APPLY_UPDATE, &json!({"plan_token":preview["plan_token"],"expected_revision":s.revision()})).unwrap();
    };
    let mut s = bound();
    let plain = crate::board::definition::basic_components("resistor-0402").unwrap();
    update(&mut s, &plain.library, &plain.id, json!(plain.revision), Vec::new());
    assert!(s.project().unwrap().board.castellations.is_empty());
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = s.project().unwrap().board_document_path().unwrap();
    assert!(!std::str::from_utf8(&saved[&path]).unwrap().contains("pcbcraft-board/103"));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.castellations.len(), 10);

    // The same module from another library still has the pads, so their intent stays.
    let mut s = bound();
    let item = castellated_module_item(true);
    let definition = item.footprint().unwrap();
    let old = format!("\"library\":{}", json!(definition.library));
    let native = item.export_native().unwrap().to_string().replace(&old, "\"library\":\"castellated-copy\"");
    let manifest =
        json!({"format":crate::library::LIBRARY_FORMAT,"id":"castellated-copy","name":"Castellated copy","license":definition.license}).to_string();
    s.execute("library.load_source", &json!({"source":"castellated-copy","documents":{"library.json":manifest,"footprints/module.json":native}}))
        .unwrap();
    let unused = definition.pads.iter().skip(2).map(|pad| pad.number.clone()).collect();
    let bindings = s.project().unwrap().board.castellations.clone();
    update(&mut s, "castellated-copy", &definition.id, json!(definition.revision), unused);
    assert_eq!(s.project().unwrap().board.footprints()[0].key().unwrap().0, "castellated-copy");
    assert_eq!(s.project().unwrap().board.castellations, bindings);
}

/// Replacing the whole outline prunes its bindings in the same undo step; a dry run does not.
#[test]
fn castellated_outline_replacement_prunes_bindings_in_one_undo_step() {
    use crate::board::{artwork_import::IMPORT_ARTWORK, setup::LayerPurpose};
    const SVG: &str =
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20"><rect x="0" y="0" width="40" height="20"/></svg>"#;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let layer = |s: &Session, purpose| view(s).layers().into_iter().find(|layer| layer.purpose == purpose).unwrap().id;
    let mut s = bound();
    let points = [p(2_000_000, 2_000_000), p(18_000_000, 2_000_000), p(18_000_000, 18_000_000), p(2_000_000, 18_000_000)];
    let silk = layer(&s, LayerPurpose::Silkscreen);
    s.apply(crate::ADD_DRAWING, &json!({"layer":silk,"closed":true,"stroke_nm":150_000,"points":points,"expected_revision":s.revision()})).unwrap();
    let square = view(&s).drawings().into_iter().find(|drawing| drawing.layer == silk).unwrap().id;
    let import = json!({"format":"svg","text":SVG,"layer":layer(&s, LayerPurpose::Outline),"origin":p(0, 0),"replace_outline":true});
    for (command, params) in [(crate::SET_OUTLINE_FROM_DRAWINGS, json!({"drawings":[square]})), (IMPORT_ARTWORK, import)] {
        for dry_run in [true, false] {
            let mut params = params.clone();
            params["dry_run"] = json!(dry_run);
            params["expected_revision"] = json!(s.revision());
            s.execute(command, &params).unwrap();
            assert_eq!(s.project().unwrap().board.castellations.len(), if dry_run { 10 } else { 0 }, "{command}");
        }
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project().unwrap().board.castellations.len(), 10, "{command}");
    }
}

/// The drill-map package records its origin like every other package.
#[test]
fn castellated_drill_map_package_records_its_origin() {
    let s = bound();
    let archive = s.export_fabrication_archive(&json!({"drill_maps":true})).unwrap();
    let package = review::Package::read(archive.bytes()).unwrap();
    assert_eq!(package.origin_record, Some(view(&s).placement_origin().unwrap().record().unwrap()));
}

/// A loose piece on another net does not own its pad's hole: signal escape refuses the spot that
/// DRC reports for hole-to-copper spacing.
#[test]
fn castellated_loose_piece_does_not_lend_its_net_to_the_hole() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, module) = split_castellation(true);
    let board = view(&s).target.board;
    let front = copper_layers(&s)[0];
    let r3 = view(&s).footprints().find(|f| f.position == p(10_000_000, 5_000_000)).unwrap().id;
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":r3,"x_nm":3_000_000,"y_nm":19_000_000,"rotation":0,"side":"front","expected_revision":s.revision()}),
    )
    .unwrap();
    // Pad 1 shares the net of R3 pad 1. Its track ends on the piece cut off pad 10.
    let loop_to_piece =
        [p(600_000, 1_900_000), p(8_000_000, 1_900_000), p(8_000_000, 24_000_000), p(1_200_000, 24_000_000), p(1_200_000, 22_000_000)];
    add_tracks(&mut s, front, &loop_to_piece);
    let escape = |s: &mut Session| {
        let params = json!({
            "board":board,"pads":[{"footprint":r3,"pad":"1"}],"direction":"left","width_nm":150_000,"dry_run":true,"expected_revision":s.revision()
        });
        s.execute(crate::ESCAPE_PADS, &params).unwrap()["escape"].clone()
    };
    let plain = escape(&mut s);
    assert_eq!(plain["refused"], json!([]), "copper clearance alone allows the escape");
    let stub = plain["escaped"][0]["tracks"][0].clone();

    let rules = view(&s).effective_rules().values;
    s.apply(crate::SET_RULES, &json!({"board":board,"rules":rules,"hole_spacing":{"hole_to_copper_nm":1_600_000},"expected_revision":s.revision()}))
        .unwrap();
    let hole = format!("{module}:10");
    let refused = escape(&mut s);
    assert_eq!(refused["escaped"], json!([]), "{refused}");
    let blocked = &refused["refused"][0]["blocked"];
    assert_eq!((&blocked["rule"], &blocked["other_object"]), (&json!("hole_to_copper"), &json!(hole)), "{refused}");

    let before: Vec<_> = view(&s).tracks().iter().map(|track| track.id).collect();
    let ends = [&stub["start"], &stub["end"]].map(|at| serde_json::from_value::<Point>(at.clone()).unwrap());
    add_tracks(&mut s, front, &ends);
    let added = view(&s).tracks().iter().find(|track| !before.contains(&track.id)).unwrap().id.to_string();
    let report = s.check_design(&json!({})).unwrap();
    let reported = report["violations"].as_array().unwrap().iter().any(|v| {
        let items = v["items"].as_array().unwrap();
        v["kind"] == "hole_to_copper" && items.contains(&json!(hole)) && items.contains(&json!(added))
    });
    assert!(reported, "DRC reports the same spot: {report:#}");
}

/// A proposal may route a split pad's plated part and its loose pieces, which carry no net to protect.
#[test]
fn castellated_corner_cannot_drop_its_only_contact_with_a_loose_face() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, module) = split_castellation(true);
    let front = copper_layers(&s)[0];
    add_tracks(&mut s, front, &[p(3_650_000, 22_000_000), p(1_650_000, 22_000_000), p(1_650_000, 20_000_000)]);
    let query = s.clearance_query(view(&s).target, 200_000).unwrap();
    let name = format!("{module}:10");
    let keys: std::collections::BTreeSet<_> = query.objects().iter().filter(|o| o.name == name).map(|o| o.contact_key()).collect();
    assert_eq!(keys.len(), 3, "the barrel and each loose face have distinct contact exemptions");
    let tracks: Vec<_> = view(&s).tracks().iter().map(|t| t.id).collect();
    let params = json!({"tracks":tracks,"radius_nm":1_000_000,"expected_revision":s.revision()});
    let error = s.apply(crate::board::round_corners::ROUND_CORNERS, &params).unwrap_err();
    assert!(matches!(error, CommandError::InvalidValue { reason: "corner_disconnects", .. }), "{error}");
}

#[test]
fn castellated_loop_splits_at_the_loose_finger_not_the_drill() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    // At 1.7 mm only the width of the strand reaches the rounded finger tip.
    for x in [1_200_000, 1_700_000] {
        let (mut s, module) = split_castellation(true);
        let layer = copper_layers(&s)[0];
        let (start, end) = (p(x, 20_000_000), p(x, 24_500_000));
        add_tracks(&mut s, layer, &[start, end]);
        let original = view(&s).tracks()[0].id;
        let points = [p(500_000, 22_000_000), p(500_000, 24_000_000), p(x, 24_000_000)];
        for dry_run in [true, false] {
            let params =
                json!({"layer":layer,"width_nm":150_000,"points":points,"remove_loops":true,"dry_run":dry_run,"expected_revision":s.revision()});
            let result = s.execute(crate::ADD_TRACKS, &params).unwrap();
            let report = &result["loop_removal"];
            assert_eq!(report["removed_tracks"], json!([original]), "{report}");
            assert_eq!(report["split_tracks"][0]["original"], json!(original));
            assert_eq!(report["split_tracks"][0]["kept_tracks"].as_array().unwrap().len(), 2);
            if dry_run {
                assert_eq!(view(&s).tracks().len(), 1);
                assert_eq!(view(&s).tracks()[0].id, original);
            }
        }
        let board = view(&s);
        let tracks = board.tracks();
        assert_eq!(tracks.len(), 4);
        for (a, b) in [(start, p(x, 22_000_000)), (points[2], end)] {
            assert!(tracks.iter().any(|t| (t.start, t.end) == (a, b) || (t.start, t.end) == (b, a)), "{tracks:?}");
        }
        let copper = board.copper().unwrap();
        let island = copper.tracks[&tracks[0].id];
        assert!(tracks.iter().all(|t| copper.tracks[&t.id] == island));
        assert_ne!(island, copper.pads[&(module, "10".into())]);
        assert_eq!(copper.loose.values().filter(|&&id| id == island).count(), 1);
    }
}

#[test]
fn castellated_live_route_reaches_the_island_of_one_loose_face() {
    use crate::board::ratsnest::RoutePreview;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, module) = split_castellation(true);
    let layers = copper_layers(&s);
    let peer = view(&s).footprints().find(|f| f.position == p(5_000_000, 22_000_000)).unwrap();
    let end = peer.pads.iter().find(|pad| pad.number == "1").unwrap().center;
    add_tracks(&mut s, layers[0], &[end, p(1_200_000, 22_000_000)]);
    let board = view(&s);
    let net = board.footprint(&module).unwrap().pads.iter().find(|pad| pad.number == "10").unwrap().net_membership.unwrap();
    let copper = board.copper().unwrap();
    assert_eq!(board.ratsnest().unwrap().lines.iter().filter(|line| line.net == net).count(), 1);
    let (start, tip) = (p(500_000, 19_000_000), p(500_000, 22_000_000));
    for &layer in &layers {
        let draft = RoutePreview { segments: vec![(layer, start, tip, 150_000)], arcs: vec![], vias: vec![], tip, tip_layer: Some(layer) };
        let live = board.ratsnest_live_for_net(&copper, net, &draft).unwrap();
        assert_eq!(live.is_empty(), layer == layers[0]);
    }
    add_tracks(&mut s, layers[0], &[start, tip]);
    assert!(!view(&s).ratsnest().unwrap().lines.iter().any(|line| line.net == net));
}

#[test]
fn castellated_drag_preserves_a_stationary_loose_bridge_without_fill() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, module) = crate::board::definition::tests::split_castellation_bridge();
    let front = copper_layers(&s)[0];
    let peer = |at| {
        let fp = view(&s).footprints().find(|f| f.position == at).unwrap();
        let end = fp.pads.iter().find(|pad| pad.number == "1").unwrap().center;
        (fp.id, end)
    };
    let (id, a) = peer(p(5_000_000, 22_000_000));
    let (_, b) = peer(p(10_000_000, 5_000_000));
    let net = view(&s).ratsnest().unwrap().lines[0].net;
    add_tracks(&mut s, front, &[a, p(1_200_000, 22_000_000)]);
    add_tracks(&mut s, front, &[b, p(2_500_000, b.y_nm), p(2_500_000, 20_500_000), p(500_000, 20_500_000), p(500_000, 22_000_000)]);
    let board = view(&s);
    assert!(board.filled_zones().is_none());
    let copper = board.copper().unwrap();
    let bridge = copper.tracks[&board.tracks()[0].id];
    assert_ne!(bridge, copper.pads[&(module, "10".into())]);
    assert_eq!(copper.loose.values().filter(|&&island| island == bridge).count(), 1);
    assert!(board.ratsnest().unwrap().lines.is_empty());
    let pos = p(5_100_000, 22_000_000);
    let affected = board.ratsnest_moved_footprint_nets(&copper, &id, pos, 0, false).unwrap();
    assert!(affected.contains(&net));
    let live = board.ratsnest_live_for_moved_footprint(&copper, &affected, &id, pos, 0, false).unwrap();
    assert!(live.is_empty());
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":id,"x_nm":pos.x_nm,"y_nm":pos.y_nm,"rotation":0,"side":"front","expected_revision":s.revision()}),
    )
    .unwrap();
    assert_eq!(view(&s).ratsnest().unwrap().lines, live);
}

#[test]
fn castellated_layout_reports_a_stationary_end_switching_loose_fingers() {
    use crate::board::compound_pad::{Anchor, CompoundPad, Primitive};
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let item = module_with_pads(true, |pad| {
        if pad.number == "10" {
            let line = |start, end| Primitive::Line { start, end, stroke_nm: 300_000 };
            let e = CompoundPad {
                anchor: Anchor::Circle,
                primitives: vec![
                    line(p(0, 0), p(-1_500_000, 0)),
                    line(p(-1_500_000, 0), p(-1_500_000, 4_000_000)),
                    line(p(-1_500_000, 3_000_000), p(1_500_000, 3_000_000)),
                    line(p(-1_500_000, 4_000_000), p(1_500_000, 4_000_000)),
                ],
            };
            pad.shape = PadShape::Compound { geometry: std::sync::Arc::new(e), offset_nm: 0, paste_anchor_height_nm: None };
        }
    });
    let mut s = place_castellated_board(&item, 0);
    s.apply(BIND_CASTELLATIONS, &json!({"board":view(&s).target.board,"expected_revision":s.revision()})).unwrap();
    let front = copper_layers(&s)[0];
    add_tracks(&mut s, front, &[p(1_000_000, 16_700_000), p(3_000_000, 16_700_000)]);
    let before = view(&s);
    let moved = [before.footprints().next().unwrap().id].into();
    let track = before.tracks()[0].id;
    for (shift, switched) in [(50_000, false), (1_000_000, true)] {
        let mut candidate = s.project().unwrap().clone();
        std::sync::Arc::make_mut(&mut candidate.board).footprints[0].y_nm += shift;
        let after = candidate.board_view(before.target).unwrap();
        assert_eq!(after.copper().unwrap().loose.len(), 4);
        let lost = track::detached_tracks(before, after, &moved, &Default::default());
        assert_eq!(lost.contains(&track), switched);
        let report = track::detached_report(before, after, &moved);
        assert_eq!(report["count"], usize::from(switched), "{report}");
    }
}

#[test]
fn castellated_split_pad_accepts_a_routing_proposal() {
    use crate::board::routing_proposal::RoutingProposal;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, _) = split_castellation(true);
    let layer = copper_layers(&s)[0];
    let r2 = view(&s).footprints().find(|f| f.position == p(5_000_000, 22_000_000)).unwrap();
    let land = r2.pads.iter().find(|pad| pad.number == "1").unwrap().center;
    let query = s.clearance_query(view(&s).target, 200_000).unwrap();
    // Pad 10 and R2 pad 1 share a net, so the second track is on the net of the pad it was cut from.
    let from = query.objects().iter().position(|object| object.name == format!("{}:1", r2.id)).unwrap();
    let mut proposal = RoutingProposal::new(&query);
    for (id, start, end, intended_from) in
        [(0x7261, p(600_000, 19_000_000), p(3_000_000, 19_000_000), None), (0x7262, p(1_200_000, 22_000_000), land, Some(from))]
    {
        let track = track::Track { id: Uuid::from_u128(id), locked: false, layer, width_nm: 150_000, start, end };
        proposal.add_track(track, intended_from, None).unwrap();
    }
    proposal.check_drc().unwrap();
    s.apply_routing_proposal(&proposal).unwrap();
    assert_eq!(view(&s).tracks().len(), 2);
}

/// Castellated lands and drills extend past the profile, so a panel must keep the next copy and
/// the rails out of their reach. Only the sides that carry them need the space.
#[test]
fn castellated_panel_keeps_copies_and_rails_out_of_reach() {
    use crate::board::panel::Panel;
    let s = bound();
    let findings = |spacing_nm, rotations: &[u16], left_rail| {
        let panel = Panel { rows: 1, columns: 2, spacing_nm, rotations: rotations.to_vec(), rails_nm: [0, 0, 0, left_rail], ..Default::default() };
        let mut findings = panel.findings(view(&s)).unwrap();
        assert!(findings.pop().unwrap().starts_with("Minimum copy gap"));
        findings
    };
    let copies = ["Copies 1 and 2 are too close for the castellated pads on their board edges."];
    assert_eq!(findings(740_000, &[], 0), copies);
    assert!(findings(760_000, &[], 0).is_empty());
    assert!(findings(0, &[0, 180], 0).is_empty(), "the castellated edges face outwards");
    assert_eq!(findings(1_490_000, &[180, 0], 0), copies);
    assert!(findings(1_510_000, &[180, 0], 0).is_empty());
    assert_eq!(findings(760_000, &[], 1_000_000), ["Copy 1 is too close to a rail for the castellated pads on its board edge."]);

    let layers: Vec<_> = view(&s).layers().iter().filter(|layer| supports_gerber_layer(layer)).map(|layer| layer.id).collect();
    let mut config = json!({"board":view(&s).target.board,"name":"Panel","file_stem":"panel","units":"mm","drill":true,"gerber_layers":layers,
        "origin":{"kind":"board_zero"},"panel":{"rows":1,"columns":2,"spacing_nm":0}});
    let refused = s.export_fabrication(&json!({"configuration":config})).unwrap_err().to_string();
    assert!(refused.contains(copies[0]), "{refused}");
    config["panel"]["spacing_nm"] = json!(2_000_000);
    assert!(s.export_fabrication(&json!({"configuration":config})).is_ok());
}

/// A check of one net still reports that net's unbound pad, at once and in steps alike.
#[test]
fn castellated_unresolved_pad_is_found_by_its_net() {
    let (mut s, module) = split_castellation(true);
    move_edge(&mut s, -2_000_000, 0);
    let board = view(&s);
    let pads = board.footprints().find(|footprint| footprint.id == module).unwrap().pads;
    let member = pads.iter().find(|pad| pad.number == "1").unwrap().net_membership.unwrap();
    let params = json!({"nets":[board.net_membership_name(member).unwrap()]});
    let report = s.check_design(&params).unwrap();
    let text = report.to_string();
    assert!(text.contains(&format!("Unresolved castellated pad {module}:1:")), "{text}");
    assert!(!text.contains(&format!("Unresolved castellated pad {module}:3:")), "{text}");
    let mut job = s.design_check_job(&params).unwrap();
    assert!((0..10_000).any(|_| job.step(1)));
    assert_eq!(json!(job.take_report().unwrap()), report);
}

fn split_with_strict_edge(pad: &str) -> (Session, String) {
    let (mut s, module) = split_castellation(true);
    s.apply(crate::net_classes::CREATE, &json!({"name":"StrictEdge","rules":{"edge_clearance_nm":600_000},"expected_revision":s.revision()}))
        .unwrap();
    let strict = s.project().unwrap().net_classes().definitions.last().unwrap().id;
    let target = view(&s).net_class_target_for_copper(&format!("{module}:{pad}")).unwrap().unwrap();
    s.apply(crate::nets::SET_CLASSES, &json!({"target":target,"classes":[strict],"expected_revision":s.revision()})).unwrap();
    (s, module)
}

fn set_split_height(s: &mut Session, top: i64) {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let outline_id = view(s).authored_outline()[0].id;
    let points = [p(0, 0), p(20_000_000, 0), p(20_000_000, top), p(0, top)];
    s.apply(crate::SET_DRAWING, &json!({"drawing":outline_id,"closed":true,"points":points,"expected_revision":s.revision()})).unwrap();
}

fn add_barrel_cutout(s: &mut Session) -> Uuid {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let outline_layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let outline_id = view(s).authored_outline()[0].id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "layer":outline_layer,"closed":true,
            "points":[p(1_300_000, 18_200_000),p(3_000_000, 18_200_000),p(3_000_000, 19_800_000),p(1_300_000, 19_800_000)],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    view(s).authored_outline().into_iter().find(|d| d.id != outline_id).unwrap().id
}

/// The detached finger touches the bound segment. Its zero gap must not hide a second,
/// unrelated boundary finding, or give the barrel the finger's stricter class.
#[test]
fn castellated_detached_finger_uses_its_own_net_edge_clearance() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, module) = split_with_strict_edge("1");
    let front = copper_layers(&s)[0];
    let check = |s: &Session, finger_limit: i64, other: Option<(i64, i64)>| {
        let report = view(s).check_design(Default::default());
        let edge: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::EdgeClearance).collect();
        assert_eq!(edge.len(), 1 + usize::from(other.is_some()), "{edge:?}");
        let listed = s.check_design(&json!({})).unwrap();
        let verify = |message: &str, distance, limit| {
            let finding = edge.iter().find(|v| v.message.contains(message)).unwrap();
            assert_eq!(finding.items, vec![format!("{module}:10")]);
            let measure = finding.measure.unwrap();
            assert_eq!((measure.value, measure.limit, measure.crosses), (distance, limit, false), "{finding:?}");
            let row = listed["violations"].as_array().unwrap().iter().find(|v| v["message"] == finding.message).unwrap();
            assert_eq!(row["rule_source"], if limit == 600_000 { "class_rules" } else { "sources" }, "{row}");
        };
        verify("bound board edge", 0, finger_limit);
        if let Some((distance, limit)) = other {
            verify("another board edge", distance, limit);
        }
        check_in_steps(s);
    };
    check(&s, 300_000, None);
    let pad1_target = view(&s).net_class_target_for_copper(&format!("{module}:1")).unwrap().unwrap();
    s.apply(crate::ADD_VIA, &json!({"at":p(1_200_000, 21_000_000),"target":pad1_target,"expected_revision":s.revision()})).unwrap();
    add_tracks(&mut s, front, &[p(1_200_000, 21_000_000), p(1_200_000, 22_000_000)]);
    check(&s, 600_000, None);
    set_split_height(&mut s, 22_700_000);
    check(&s, 600_000, Some((550_000, 600_000)));

    // A cutout 550 um from the barrel clears the board default; at 250 um it fails.
    set_split_height(&mut s, 25_000_000);
    let cutout_id = add_barrel_cutout(&mut s);
    check(&s, 600_000, None);
    s.apply(
        crate::SET_DRAWING,
        &json!({
            "drawing":cutout_id,"closed":true,
            "points":[p(1_000_000, 18_200_000),p(3_000_000, 18_200_000),p(3_000_000, 19_800_000),p(1_000_000, 19_800_000)],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    check(&s, 600_000, Some((250_000, 300_000)));
}

/// Reverse the class assignment. Only the unconnected finger is 550 um from the top;
/// the joined copper ends at y = 19.75 mm, 2.95 mm from that edge.
#[test]
fn castellated_barrel_edge_rule_does_not_reach_a_detached_finger() {
    let (mut s, module) = split_with_strict_edge("10");
    let rules = Rules { edge_clearance_nm: 0, ..Default::default() };
    let board = view(&s).target.board;
    s.apply(crate::SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":s.revision()})).unwrap();
    set_split_height(&mut s, 22_700_000);
    let check = |s: &Session, expected: &[(i64, i64, bool)]| {
        let report = view(s).check_design(rules);
        let pad = format!("{module}:10");
        let measured: Vec<_> = report
            .violations
            .iter()
            .filter(|v| v.kind == Kind::EdgeClearance && v.items.contains(&pad))
            .map(|v| {
                let m = v.measure.unwrap();
                (m.value, m.limit, m.crosses)
            })
            .collect();
        assert_eq!(measured, expected, "{:?}", report.violations);
        check_in_steps(s);
    };
    check(&s, &[]);
    // Move the same 550 um gap to the actual barrel; the strict rule now applies.
    add_barrel_cutout(&mut s);
    check(&s, &[(550_000, 600_000, false)]);
}

/// An authored pad-local clearance override applies only to the barrel-connected pad copper, not
/// to a piece severed by profiling that shares only the pad name.
#[test]
fn castellated_detached_piece_does_not_inherit_pad_local_clearance() {
    use crate::board::pad_process::Process;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (mut s, module) = split_castellation(true);
    let mut project = s.snapshot().unwrap().as_ref().clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    for definition in board.definitions.values_mut() {
        let definition = std::sync::Arc::make_mut(definition);
        if let Some(pad) = definition.pads.iter_mut().find(|pad| pad.number == "10") {
            pad.process = Some(Process { clearance_nm: Some(380_000), ..Process::default() });
        }
    }
    s.open_snapshot(std::sync::Arc::new(project));
    let front = copper_layers(&s)[0];

    // 300 um from the detached front finger (y = 22.15 mm): clears the 200 um board default,
    // inside pad 10's 380 um local clearance (pad 9 is 400 um away), so the detached finger must
    // not inherit pad 10's override.
    add_tracks(&mut s, front, &[p(500_000, 22_525_000), p(1_500_000, 22_525_000)]);
    let clear = view(&s).check_design(Default::default());
    assert!(clear.violations.iter().all(|v| v.kind != Kind::Clearance), "{:?}", clear.violations);
    check_in_steps(&s);

    // 300 um from pad 10's barrel (x = 750 um): must report pad 10's 380 um local clearance.
    add_tracks(&mut s, front, &[p(1_125_000, 18_800_000), p(1_125_000, 19_200_000)]);
    let hit = view(&s).check_design(Default::default());
    let clearance: Vec<_> = hit.violations.iter().filter(|v| v.kind == Kind::Clearance).collect();
    assert_eq!(clearance.len(), 1, "{clearance:?}");
    assert!(clearance[0].items.iter().any(|item| item == &format!("{module}:10")), "{clearance:?}");
    let measure = clearance[0].measure.expect("pad clearance finding must include measurement");
    assert_eq!((measure.value, measure.limit), (300_000, 380_000), "{measure:?}");
    let listed = s.check_design(&json!({})).unwrap();
    let row = listed["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "clearance").unwrap();
    assert_eq!(row["rule_source"], "pad", "{row}");
    check_in_steps(&s);
}
