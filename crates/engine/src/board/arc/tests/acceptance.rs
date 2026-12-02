//! Synthetic checks of the native side of circular copper handover. These fixtures are authored
//! through commands, not through a foreign importer; successful reopen is not import acceptance.
use super::*;
use crate::board::drc::tests::outline;

/// Independent expected geometry at the destination of the synthetic layer/identity mapping.
struct Reference {
    id: Uuid,
    layer: Uuid,
    center: Point,
    radius_nm: i64,
    direction: Direction,
    width_nm: i64,
}

/// Squared Euclidean distance without floating point or the production arc radius function.
fn distance_squared(a: Point, b: Point) -> i128 {
    let x = i128::from(a.x_nm) - i128::from(b.x_nm);
    let y = i128::from(a.y_nm) - i128::from(b.y_nm);
    x * x + y * y
}

/// Compare one native arc per reference identity, without falling back to straight tracks.
/// Center and radius errors are independently bounded by 1 nm, inclusive.
fn compare_arcs(expected: &[Reference], actual: &[ArcTrack]) -> Result<(), &'static str> {
    if actual.len() != expected.len() {
        return Err("arc count differs");
    }
    for reference in expected {
        let mut candidates = actual.iter().filter(|arc| arc.id == reference.id);
        let arc = candidates.next().ok_or("expected arc missing")?;
        if candidates.next().is_some() {
            return Err("duplicate arc identity");
        }
        if (arc.layer, arc.direction, arc.width_nm) != (reference.layer, reference.direction, reference.width_nm) {
            return Err("arc layer, sweep or width differs");
        }
        if distance_squared(reference.center, arc.center) > 1 {
            return Err("center is more than 1 nm from reference");
        }
        let r = i128::from(reference.radius_nm);
        if !((r - 1).pow(2)..=(r + 1).pow(2)).contains(&distance_squared(arc.center, arc.start)) {
            return Err("radius is more than 1 nm from reference");
        }
    }
    Ok(())
}

/// Compare exact synthetic endpoints by identity, separately from the 1 nm precision check.
/// This distinguishes angular position and sweep length from radius and direction alone.
fn compare_synthetic_endpoints(expected: &[(Uuid, Point, Point)], actual: &[ArcTrack]) -> Result<(), &'static str> {
    for &(id, start, end) in expected {
        let arc = actual.iter().find(|arc| arc.id == id).ok_or("expected arc missing")?;
        if arc.start != start {
            return Err("arc start differs");
        }
        if arc.end != end {
            return Err("arc end differs");
        }
    }
    Ok(())
}

/// Source expectations are listed independently of the command endpoints. Both layers and
/// both directions are represented, including a reflex sweep on the back copper layer.
/// Valid same-radius arcs with a wrong start or end must still fail the endpoint comparison.
#[test]
fn synthetic_arc_references_match_native_archive_reopen() {
    let (mut s, _) = fixture();
    outline(&mut s);
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let ids = [Uuid::from_u128(201), Uuid::from_u128(202)];
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let expected = [
        Reference {
            id: ids[0],
            layer: front,
            center: p(6_350_000, 3_810_000),
            radius_nm: 1_270_000,
            direction: Direction::Clockwise,
            width_nm: 254_000,
        },
        Reference {
            id: ids[1],
            layer: back,
            center: p(8_890_000, 5_080_000),
            radius_nm: 635_000,
            direction: Direction::Counterclockwise,
            width_nm: 381_000,
        },
    ];
    let endpoints = [(ids[1], p(9_525_000, 5_080_000), p(8_890_000, 5_715_000)), (ids[0], p(7_620_000, 3_810_000), p(6_350_000, 5_080_000))];
    let arcs = json!([
        {"id":ids[1],"layer":back,"center":p(8_890_000,5_080_000),"start":p(9_525_000,5_080_000),"end":p(8_890_000,5_715_000),"direction":"counterclockwise","width_nm":381_000},
        {"id":ids[0],"layer":front,"center":p(6_350_000,3_810_000),"start":p(7_620_000,3_810_000),"end":p(6_350_000,5_080_000),"direction":"clockwise","width_nm":254_000},
    ]);
    let target = view(&s).target;
    s.apply(SET_ARCS, &json!({"board":target.board,"expected_revision":s.revision(),"arcs":arcs})).unwrap();
    let packed = encode_packed(s.snapshot().unwrap()).unwrap();
    let reopened = decode_packed(&packed).unwrap().project;
    let reopened_view = reopened.board_view(target).unwrap();
    let seen = reopened_view.arc_tracks();
    assert_eq!(compare_arcs(&expected, seen), Ok(()));
    assert_eq!(compare_synthetic_endpoints(&endpoints, seen), Ok(()));
    assert_eq!(reopened_view.fabrication_outputs().unwrap(), view(&s).fabrication_outputs().unwrap());
    assert_eq!(compare_arcs(&expected, &seen[..1]), Err("arc count differs"));
    assert_eq!(compare_arcs(&expected, &[seen[0].clone(), seen[0].clone()]), Err("duplicate arc identity"));
    let wrong_id = ArcTrack { id: Uuid::from_u128(203), ..seen[1].clone() };
    assert_eq!(compare_arcs(&expected, &[seen[0].clone(), wrong_id]), Err("expected arc missing"));
    assert_eq!(
        compare_arcs(&expected, &[seen[0].clone(), ArcTrack { direction: Direction::Clockwise, ..seen[1].clone() }]),
        Err("arc layer, sweep or width differs")
    );

    // Move the back arc's start from east to west: same radius and direction, 90° instead of 270°.
    let mut wrong_start = seen.to_vec();
    wrong_start.iter_mut().find(|arc| arc.id == ids[1]).unwrap().start = p(8_255_000, 5_080_000);
    s.apply(SET_ARCS, &params(&s, &wrong_start)).unwrap();
    let packed = encode_packed(s.snapshot().unwrap()).unwrap();
    let reopened = decode_packed(&packed).unwrap().project;
    let bad_start = reopened.board_view(target).unwrap().arc_tracks();
    assert_eq!(compare_arcs(&expected, bad_start), Ok(()));
    assert_eq!(compare_synthetic_endpoints(&endpoints, bad_start), Err("arc start differs"));

    // Move the back arc's end from south to north: same radius, start and direction, 90° instead of 270°.
    let mut wrong_end = seen.to_vec();
    wrong_end.iter_mut().find(|arc| arc.id == ids[1]).unwrap().end = p(8_890_000, 4_445_000);
    s.apply(SET_ARCS, &params(&s, &wrong_end)).unwrap();
    let packed = encode_packed(s.snapshot().unwrap()).unwrap();
    let reopened = decode_packed(&packed).unwrap().project;
    let bad_end = reopened.board_view(target).unwrap().arc_tracks();
    assert_eq!(compare_arcs(&expected, bad_end), Ok(()));
    assert_eq!(compare_synthetic_endpoints(&endpoints, bad_end), Err("arc end differs"));
}

/// Command-authored destination drift of 1 nm passes; the first excessive center or radius
/// drift fails even when the destination arc is itself valid native geometry.
#[test]
fn synthetic_arc_precision_rejects_the_first_outside_value() {
    let (mut s, source) = fixture();
    let reference = Reference {
        id: source.id,
        layer: source.layer,
        center: Point { x_nm: 0, y_nm: 0 },
        radius_nm: 5_000_000,
        direction: Direction::Clockwise,
        width_nm: 250_000,
    };
    for (x, y, dr, result) in [
        (1, 0, 1, Ok(())),
        (0, -1, -1, Ok(())),
        (1, 1, 0, Err("center is more than 1 nm from reference")),
        (2, 0, 0, Err("center is more than 1 nm from reference")),
        (0, 0, 2, Err("radius is more than 1 nm from reference")),
        (0, 0, -2, Err("radius is more than 1 nm from reference")),
    ] {
        let arc = ArcTrack {
            center: Point { x_nm: x, y_nm: y },
            start: Point { x_nm: x + 5_000_000 + dr, y_nm: y },
            end: Point { x_nm: x, y_nm: y + 5_000_000 + dr },
            ..source.clone()
        };
        s.apply(SET_ARCS, &params(&s, &[arc])).unwrap();
        assert_eq!(compare_arcs(std::slice::from_ref(&reference), view(&s).arc_tracks()), result);
    }
}

/// Synthetic circular copper exports to Gerber and keeps the exact same DRC report before and
/// after native archive reopen, including an arc-specific width finding when tightened.
/// This validates the native handover side only; real foreign import acceptance still requires
/// an importer that emits circular tracks.
#[test]
fn synthetic_arc_export_and_drc_survive_native_archive_reopen() {
    let (mut s, arc) = fixture();
    outline(&mut s);
    let target = view(&s).target;
    let addressed = json!({"board":target.board});
    let baseline = s.check_design(&addressed).unwrap();
    assert!(baseline["total"].is_number());
    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();
    assert!(s.export_fabrication_archive(&addressed).unwrap().bytes().starts_with(b"PK"));
    let with_arc = s.check_design(&addressed).unwrap();
    assert!(with_arc["counts"].get("unsupported_geometry").is_none(), "{with_arc}");
    assert_eq!(with_arc, baseline);
    let packed = encode_packed(s.snapshot().unwrap()).unwrap();
    let reopened = decode_packed(&packed).unwrap().project;
    assert_eq!(json!(reopened.board_view(target).unwrap().check_design(Default::default())), with_arc);

    let strict_width = arc.width_nm + 1;
    let strict = s.check_design(&json!({"board":target.board,"min_track_width_nm":strict_width})).unwrap();
    let arc_id = arc.id.to_string();
    assert_eq!(strict["counts"]["track_width"], json!(1), "{strict}");
    assert!(
        strict["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["kind"] == "track_width" && finding["items"].as_array().unwrap().iter().any(|item| item == &arc_id)),
        "{strict}"
    );
    assert_eq!(
        json!(reopened.board_view(target).unwrap().check_design(crate::board::drc::Rules { min_track_width_nm: strict_width, ..Default::default() })),
        strict
    );
}
