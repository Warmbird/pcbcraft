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
