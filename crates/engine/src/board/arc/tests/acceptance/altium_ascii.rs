use super::*;
use crate::board::track::{lands, tests::route};
use pcbcraft_altium_ascii::framing::{Dialect, Limits, Records};

// Synthetic Altium ASCII. All three branches meet at the same through via. The
// top branch joins straight copper at both ends; the inner branch is traversed
// towards the via, opposite to the increasing angular interval stored on disk.
const SOURCE: &[u8] = b"\
|RECORD=Arc|NET=7|LAYER=TOP|LOCATION.X=350mil|LOCATION.Y=-400mil|RADIUS=50mil|STARTANGLE=0|ENDANGLE=9.0E+0001|WIDTH=10mil\r\n\
|RECORD=Arc|NET=7|LAYER=MID1|LOCATION.X=374.8749mil|LOCATION.Y=-400mil|RADIUS=25.1251mil|STARTANGLE=0|ENDANGLE=270|WIDTH=8mil\r\n\
|RECORD=Arc|NET=7|LAYER=BOTTOM|LOCATION.X=350mil|LOCATION.Y=-400mil|RADIUS=50mil|STARTANGLE=0|ENDANGLE=135|WIDTH=12mil\r\n";

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

#[test]
fn oblique_ends_round_to_one_valid_circle_in_either_traversal() {
    // Nearest lattice points alone give radii of 254033.516 and 254032.354 nm.
    let source = b"|RECORD=Arc|NET=0|LAYER=TOP|LOCATION.X=0mil|LOCATION.Y=0mil|RADIUS=10.0013mil|STARTANGLE=23|ENDANGLE=135|WIDTH=8mil\r\n";
    let row = Records::new(&source[..], Dialect::new().with_kind_property("RECORD"), Limits::default()).next().unwrap().unwrap();
    let import = |direction| altium::import_netted_arc(&row, Uuid::from_u128(1), |_| Some(Uuid::from_u128(2)), direction);
    let (_, forward) = import(Direction::Counterclockwise).unwrap();
    let (_, reverse) = import(Direction::Clockwise).unwrap();
    assert_eq!(forward, reverse);
    for direction in [Direction::Clockwise, Direction::Counterclockwise] {
        let (net, arc) = import(direction).unwrap();
        assert_eq!(net, 0);
        assert_eq!(arc.direction, Direction::Counterclockwise);
        assert_eq!(arc.center, p(0, 0));
        assert_eq!(arc.source_radius_cnm, Some(25_403_302));
        assert_eq!(geometry::ArcGeometry::from_track(&arc).unwrap().radius(), 254_033.02);
        assert!(ArcTrack { source_radius_cnm: Some(25_403_502), ..arc.clone() }.validate().is_err());
        for point in [arc.start, arc.end] {
            assert!(((25_403_302_i128 - 100).pow(2)..=(25_403_302_i128 + 100).pow(2)).contains(&(distance_squared(arc.center, point) * 10_000)));
        }
        assert!(arc.validate().is_ok());
    }
}

#[test]
fn netted_arcs_match_source_geometry_connectivity_and_drc() {
    let mut s = crate::board::ratsnest::tests::fixture();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    outline(&mut s);
    let [top, bottom] = copper_layers(&s)[..] else { panic!("two outer layers") };
    let inner = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side.is_none()).unwrap().id;
    let via = p(10_160_000, 10_160_000);
    let north = p(8_890_000, 8_890_000);
    let pad = lands(view(&s)).into_iter().filter(|l| l.net.as_deref() == Some("ACCEPTED")).max_by_key(|l| l.center.x_nm).unwrap().center;
    route(&mut s, top, &[pad, p(pad.x_nm, via.y_nm), via]).unwrap();
    route(&mut s, top, &[north, p(6_350_000, north.y_nm)]).unwrap();
    s.apply(crate::ADD_VIA, &json!({"at":via,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();

    // Reference board in integer nm, independent of the reader and trigonometry.
    let ids = [201, 202, 203].map(Uuid::from_u128);
    let ccw = Direction::Counterclockwise;
    let expected = [
        Reference { id: ids[0], layer: top, center: p(8_890_000, 10_160_000), radius_nm: 1_270_000, direction: ccw, width_nm: 254_000 },
        Reference {
            id: ids[1],
            layer: inner,
            center: p(9_521_822, 10_160_000),
            radius_nm: 638_178,
            direction: Direction::Clockwise,
            width_nm: 203_200,
        },
        Reference { id: ids[2], layer: bottom, center: p(8_890_000, 10_160_000), radius_nm: 1_270_000, direction: ccw, width_nm: 304_800 },
    ];
    let endpoints = [(ids[0], via, north), (ids[1], p(9_521_822, 10_798_178), via), (ids[2], via, p(7_991_974, 9_261_974))];
    let reference: Vec<_> = expected
        .iter()
        .zip(endpoints)
        .map(|(r, (id, start, end))| ArcTrack {
            source_center_offset_cnm: [0, 0],
            source_radius_cnm: None,
            id,
            layer: r.layer,
            width_nm: r.width_nm,
            center: r.center,
            start,
            end,
            direction: r.direction,
        })
        .collect();
    s.apply(SET_ARCS, &params(&s, &reference)).unwrap();
    let reports = |s: &Session| [json!({}), json!({"min_track_width_nm":210_000})].map(|rules| s.check_design(&rules).unwrap());
    let baseline = reports(&s);
    assert_eq!(baseline[1]["counts"]["track_width"], json!(1));
    s.apply(SET_ARCS, &params(&s, &[])).unwrap();

    let layer = |name: &[u8]| match name {
        b"TOP" => Some(top),
        b"MID1" => Some(inner),
        b"BOTTOM" => Some(bottom),
        _ => None,
    };
    let mut imported = Vec::new();
    for (i, row) in Records::new(SOURCE, Dialect::new().with_kind_property("RECORD"), Limits::default()).enumerate() {
        let traversal = if i == 1 { Direction::Clockwise } else { ccw };
        let (net, arc) = altium::import_netted_arc(&row.unwrap(), ids[i], layer, traversal).unwrap();
        assert_eq!(net, 7);
        imported.push(arc);
    }
    s.apply(SET_ARCS, &params(&s, &imported)).unwrap();
    let board = view(&s);
    assert_eq!(compare_arcs(&expected, board.arc_tracks()), Ok(()));
    assert_eq!(compare_synthetic_endpoints(&endpoints, board.arc_tracks()), Ok(()));
    // Check against the unrounded source in hundredths of a nm as well.
    let (copper, nets) = board.copper_with_nets().unwrap();
    for arc in board.arc_tracks() {
        let (cx, radius) = if arc.layer == inner { (952_182_246_i128, 63_817_754_i128) } else { (889_000_000, 127_000_000) };
        let dx = i128::from(arc.center.x_nm) * 100 - cx;
        let dy = i128::from(arc.center.y_nm) * 100 - 1_016_000_000;
        assert!(dx * dx + dy * dy <= 10_000);
        let geometry = geometry::ArcGeometry::from_track(arc).unwrap();
        assert_eq!(geometry.center(), (cx as f64 / 100.0, 10_160_000.0));
        assert_eq!(geometry.radius(), radius as f64 / 100.0);
        for point in [arc.start, arc.end] {
            assert!(((radius - 100).pow(2)..=(radius + 100).pow(2)).contains(&(distance_squared(arc.center, point) * 10_000)));
        }
        assert_eq!(nets[&arc.id], "ACCEPTED");
        assert!(board.tracks().iter().all(|track| copper.tracks[&track.id] == copper.arcs[&arc.id]));
    }
    assert_eq!(reports(&s), baseline);
    let packed = encode_packed(s.snapshot().unwrap()).unwrap();
    let reopened = decode_packed(&packed).unwrap().project;
    assert_eq!(reopened.board_view(board.target).unwrap().arc_tracks(), board.arc_tracks());
    check_bottom_clearance(&mut s, &reference, imported);
}

fn check_bottom_clearance(s: &mut Session, reference: &[ArcTrack], imported: Vec<ArcTrack>) {
    // A separate copper island across the north extremum: 1_828_800 nm
    // minus the source radius and two half-widths leaves exactly 254_000 nm.
    let bottom = &reference[2];
    let points = [p(8_000_000, 8_331_200), p(9_780_000, 8_331_200)];
    s.apply(crate::board::track::ADD_TRACKS, &json!({"layer":bottom.layer,"width_nm":304_800,"points":points,"expected_revision":s.revision()}))
        .unwrap();
    let northeast = p(9_788_026, 9_261_974);
    let northwest = p(7_991_974, 9_261_974);
    let west = p(7_620_000, 10_160_000);
    for (angles, start, end, direction, source_radius_cnm) in [
        ("STARTANGLE=0|ENDANGLE=135", bottom.start, northwest, Direction::Counterclockwise, None),
        ("STARTANGLE=45|ENDANGLE=180", west, northeast, Direction::Clockwise, None),
        ("STARTANGLE=45|ENDANGLE=135", northeast, northwest, Direction::Counterclockwise, Some(127_000_000)),
    ] {
        let source = format!("|RECORD=Arc|NET=7|LAYER=BOTTOM|LOCATION.X=350mil|LOCATION.Y=-400mil|RADIUS=50mil|{angles}|WIDTH=12mil\r\n");
        let mut expected = reference.to_vec();
        expected[2] = ArcTrack { start, end, direction, source_radius_cnm, ..bottom.clone() };
        check_clearance_case(s, &expected, imported.clone(), source.as_bytes());
    }
    // Equal fractional shifts cancel at the north tangent. Keeping only the
    // radius would move the sweep 0.48 nm into the clearance envelope.
    let source =
        b"|RECORD=Arc|NET=7|LAYER=BOTTOM|LOCATION.X=350mil|LOCATION.Y=-400.0012mil|RADIUS=50.0012mil|STARTANGLE=45|ENDANGLE=135|WIDTH=12mil\r\n";
    let mut expected = reference.to_vec();
    expected[2] = ArcTrack {
        center: p(8_890_000, 10_160_030),
        start: p(9_788_047, 9_261_983),
        end: p(7_991_953, 9_261_983),
        source_center_offset_cnm: [0, 48],
        source_radius_cnm: Some(127_003_048),
        ..bottom.clone()
    };
    check_clearance_case(s, &expected, imported, source);
}

fn check_clearance_case(s: &mut Session, reference: &[ArcTrack], mut imported: Vec<ArcTrack>, source: &[u8]) {
    let bottom = &reference[2];
    let reports = |s: &Session| [254_000, 254_001].map(|clearance| s.check_design(&json!({"clearance_nm":clearance})).unwrap());
    s.apply(SET_ARCS, &params(s, reference)).unwrap();
    let baseline = reports(s);
    let id = json!(bottom.id);
    let line = json!(view(s).tracks().iter().find(|track| track.layer == bottom.layer).unwrap().id);
    for (report, expected) in baseline.iter().zip([false, true]) {
        let found = report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["kind"] == "clearance" && v["items"].as_array().is_some_and(|items| items.contains(&id) && items.contains(&line)));
        assert_eq!(found, expected, "{report}");
    }
    let row = Records::new(source, Dialect::new().with_kind_property("RECORD"), Limits::default()).next().unwrap().unwrap();
    for direction in [Direction::Counterclockwise, Direction::Clockwise] {
        let (net, arc) = altium::import_netted_arc(&row, bottom.id, |_| Some(bottom.layer), direction).unwrap();
        assert_eq!(net, 7);
        let geometry = geometry::ArcGeometry::from_track(&arc).unwrap();
        let fractional = bottom.source_center_offset_cnm != [0, 0];
        assert_eq!(geometry.radius(), if fractional { 1_270_030.48 } else { 1_270_000.0 });
        assert_eq!(geometry.center().0, 8_890_000.0);
        assert!((geometry.center().1 - geometry.radius() - 8_890_000.0).abs() < 1e-6);
        if fractional {
            let origin = p(0, 0);
            let vertical = crate::schematic::MirrorAxis::Vertical;
            assert_eq!(arc.rotated_quarter_turns(origin, 1).unwrap().source_center_offset_cnm, [48, 0]);
            assert_eq!(arc.mirrored(origin, vertical).unwrap().source_center_offset_cnm, [0, -48]);
            assert_eq!(arc.apply_transform(origin, Some(vertical), 1, 1, 2).unwrap().source_center_offset_cnm, [-48, 0]);
            assert_eq!(arc.transformed(origin, origin, 3).unwrap().source_center_offset_cnm, [-48, 0]);
        }
        if arc.direction == bottom.direction {
            assert_eq!(&arc, bottom);
        } else {
            assert!(bottom.source_radius_cnm.is_some());
            assert_eq!((arc.start, arc.end), (bottom.end, bottom.start));
        }
        imported[2] = arc;
        s.apply(SET_ARCS, &params(s, &[])).unwrap();
        s.apply(SET_ARCS, &params(s, &imported)).unwrap();
        assert_eq!(reports(s), baseline);
    }
}
