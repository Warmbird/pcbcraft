use super::*;
use crate::{
    BIND_CASTELLATIONS,
    board::{
        definition::tests::{castellated_module_item, module_with_pads, place_castellated_board},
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

/// Step one item at a time so separate layer groups straddle the job boundary.
fn check_in_steps(s: &Session) {
    let mut job = s.design_check_job(&json!({})).unwrap();
    assert!((0..10_000).any(|_| job.step(1)));
    assert_eq!(json!(job.take_report().unwrap()), s.check_design(&json!({})).unwrap());
}

#[test]
fn castellated_layer_groups_report_once_and_share_the_plated_size_override() {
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
    assert!(rows.iter().all(|row| row.symbol == "Z" && row.tool_key == "pth:800000"));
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
    let u_shape = CompoundPad {
        anchor: Anchor::Circle,
        primitives: vec![
            Primitive::Line { start: Point { x_nm: 0, y_nm: 0 }, end: Point { x_nm: -1_500_000, y_nm: 0 }, stroke_nm: 300_000 },
            Primitive::Line {
                start: Point { x_nm: -1_500_000, y_nm: 0 },
                end: Point { x_nm: -1_500_000, y_nm: 3_000_000 },
                stroke_nm: 300_000,
            },
            Primitive::Line {
                start: Point { x_nm: -1_500_000, y_nm: 3_000_000 },
                end: Point { x_nm: 1_500_000, y_nm: 3_000_000 },
                stroke_nm: 300_000,
            },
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
    let lands = track::lands(view(&s));
    let fp_id = view(&s).footprints().next().unwrap().id;
    let pad10_key = (fp_id, "10".to_owned());
    let pad10_lands: Vec<_> = lands.iter().filter(|land| land.key == pad10_key).collect();
    assert_eq!(pad10_lands.len(), 2, "clipped U-shaped compound land splits into drilled and detached arms");
    assert_eq!(pad10_lands.iter().filter(|land| land.barrel_connected).count(), 1);
    let detached_land = pad10_lands.iter().find(|land| !land.barrel_connected).unwrap();
    assert!(detached_land.net.is_none());
    assert!(detached_land.role_membership.is_none());
    assert!(detached_land.round_drill.is_none());
    let layer = pad10_lands[0].layers[0];
    let probe = |id: u128, x_nm: i64, y_nm: i64| track::Track {
        id: Uuid::from_u128(id),
        locked: false,
        layer,
        width_nm: 150_000,
        start: Point { x_nm, y_nm },
        end: Point { x_nm, y_nm: y_nm + 100_000 },
    };
    let drilled_arm = probe(1, 500_000, 12_700_000);
    let detached_arm_a = probe(2, 500_000, 15_700_000);
    let detached_arm_b = probe(3, 1_200_000, 15_700_000);
    let discarded_bridge = probe(4, -1_500_000, 14_200_000);
    let tracks = [drilled_arm.clone(), detached_arm_a.clone(), detached_arm_b.clone(), discarded_bridge.clone()];
    let (islands, _) = track::islands(&lands, &tracks, &[]);
    let pad_island = islands.pads[&pad10_key];
    assert_eq!(islands.tracks[&drilled_arm.id], pad_island);
    assert_ne!(islands.tracks[&detached_arm_a.id], pad_island);
    assert_ne!(islands.tracks[&detached_arm_a.id], islands.tracks[&drilled_arm.id]);
    assert_eq!(islands.tracks[&detached_arm_a.id], islands.tracks[&detached_arm_b.id]);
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
    assert!(s.apply(BIND_CASTELLATIONS, &json!({"board":board,"expected_revision":s.revision()})).is_err());
    assert!(view(&s).fabrication_outputs().is_err());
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
    let copied = s
        .execute(COPY, &json!({"items":{"footprints":[fp_id],"drawings":[outline_id]},"expected_revision":s.revision()}))
        .unwrap();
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
    let solo_copy = solo
        .execute(COPY, &json!({"items":{"footprints":[solo_fp]},"expected_revision":solo.revision()}))
        .unwrap();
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
    let cut = moved
        .execute(CUT, &json!({"items":{"footprints":[moved_fp],"drawings":[moved_outline]},"expected_revision":moved.revision()}))
        .unwrap();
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
