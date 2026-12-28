use super::*;
use crate::{
    board::{
        drc, fill,
        track::tests::{copper_layers, route, view},
        zones,
    },
    persistence::decode_documents,
};

const ANTENNA: &[(i32, &str)] = &[(0, "LWPOLYLINE"), (10, "0"), (20, "0"), (10, "0"), (20, "2"), (10, "4"), (20, "2")];
const SPLINE: &[(i32, &str)] = &[
    (0, "SPLINE"),
    (71, "2"),
    (40, "0"),
    (40, "0"),
    (40, "0"),
    (40, "1"),
    (40, "1"),
    (40, "1"),
    (10, "4"),
    (20, "2"),
    (10, "6"),
    (20, "4"),
    (10, "8"),
    (20, "2"),
];
const LOGO: &[(i32, &str)] = &[
    (0, "HATCH"),
    (70, "1"),
    (91, "2"),
    (92, "3"),
    (72, "0"),
    (73, "1"),
    (93, "4"),
    (10, "10"),
    (20, "0"),
    (10, "15"),
    (20, "0"),
    (10, "15"),
    (20, "5"),
    (10, "10"),
    (20, "5"),
    (97, "0"),
    (92, "2"),
    (72, "0"),
    (73, "1"),
    (93, "4"),
    (10, "11"),
    (20, "1"),
    (10, "14"),
    (20, "1"),
    (10, "14"),
    (20, "4"),
    (10, "11"),
    (20, "4"),
    (97, "0"),
    (75, "0"),
];

fn assigned_board() -> (Session, Uuid, Uuid) {
    let mut s = fill::tests::fixture(zones::Connection::Solid, 0);
    let zone = view(&s).zones()[0].clone();
    s.apply(zones::DELETE_ZONES, &json!({"zones":[zone.id],"expected_revision":s.revision()})).unwrap();
    let top = copper_layers(&s)[0];
    let lines = view(&s).ratsnest().unwrap().lines;
    for line in &lines {
        let (a, b) = (line.from.position, line.to.position);
        let y = if lines.iter().filter(|other| other.net == line.net).count() == 2 { 5_000_000 } else { -1_000_000 };
        route(&mut s, top, &[a, pt(a.x_nm, y), pt(b.x_nm, y), b]).unwrap();
    }
    (s, top, zone.net)
}

#[test]
fn antenna_and_holed_logo_round_trip_as_one_edit() {
    let (mut s, top, net) = assigned_board();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = dxf_text(&[ANTENNA, LOGO, SPLINE], Some("4"));
    let mut params = json!({"layer":top,"net":net,"format":"dxf","text":text,"stroke_nm":250_000,"origin":pt(0,20_000_000),"dry_run":true});
    let preview = import(&mut s, params.clone()).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let report = &preview["artwork_import"];
    assert_eq!(report["conflicts"], json!([]));
    assert_eq!(report["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(report["zones"].as_array().unwrap().len(), 1);
    assert_eq!(report["tolerance_nm"], 1000);
    let entities = report["entities"].as_array().unwrap();
    assert_eq!(entities.iter().map(|e| e["status"].as_str().unwrap()).collect::<Vec<_>>(), ["exact", "exact", "approximated"]);
    assert_eq!(entities[2]["kind"], "SPLINE");
    assert!((1..=1000).contains(&entities[2]["max_error_nm"].as_i64().unwrap()));
    params["dry_run"] = json!(false);
    let result = import(&mut s, params).unwrap();
    let applied = &result["artwork_import"];
    for field in ["entities", "tracks", "zones", "conflicts"] {
        assert_eq!(applied[field], report[field]);
    }
    let board = view(&s);
    assert_eq!(board.zones().len(), 1);
    assert_eq!(board.zones()[0].net, net);
    assert_eq!(board.zones()[0].holes.len(), 1);
    let ids: Vec<Uuid> = serde_json::from_value(applied["track_ids"].clone()).unwrap();
    let tracks: Vec<_> = ids.iter().map(|id| board.tracks().iter().find(|t| t.id == *id).unwrap()).collect();
    assert!(tracks.len() > 3 && tracks.windows(2).all(|pair| pair[0].end == pair[1].start));
    assert!(tracks.iter().all(|t| t.layer == top && t.width_nm == 250_000));
    let drc = board.check_design(board.effective_rules().values);
    assert_eq!(drc.total, 0, "{:?}", drc.violations);
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let inspection = reopened.boards().next().unwrap().inspect_routed();
    for id in ids {
        assert_eq!(inspection.tracks.iter().find(|t| t["id"] == json!(id)).unwrap()["net_id"], json!(net));
    }
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

#[test]
fn mask_gerber_and_floating_pour_keep_the_logo_hole() {
    let mut s = session();
    drc::tests::outline(&mut s);
    let mask =
        view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Mask && l.side == Some(crate::board::setup::Side::Front)).unwrap().id;
    let text = dxf_text(&[LOGO, ANTENNA, SPLINE, &[(0, "TEXT"), (1, "caption")]], Some("4"));
    let params = json!({"format":"dxf","layer":mask,"text":text,"origin":pt(0,20_000_000),"skip_unsupported":true});
    let result = import(&mut s, params).unwrap();
    let rows = result["artwork_import"]["entities"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    let dropped = |r: &Value| r["status"] == "dropped" && r["reason"].is_string() && r.get("max_error_nm").is_none() && r.get("error_mm").is_none();
    assert!(rows[1..].iter().all(dropped), "{rows:?}");
    let drawings = drawings_on(&s, mask);
    assert!(drawings.iter().all(|d| d.filled && d.stroke_nm.is_none()));
    assert_eq!(drawings.iter().map(|d| twice_area(&d.points).abs()).sum::<i128>(), 32_000_000_000_000);
    let output = view(&s).fabrication_outputs().unwrap();
    let gerber = output.iter().find(|file| file.name.ends_with("-Mask_Top.gbr")).unwrap();
    assert_eq!(gerber.contents.matches("G36*").count(), drawings.len());
    let top = copper_layers(&s)[0];
    let params = json!({"format":"dxf","layer":top,"text":dxf_text(&[LOGO],None),"origin":pt(0,20_000_000)});
    import(&mut s, params).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let poured = reopened.boards().next().unwrap().fill_for_check().unwrap();
    let region = &poured.zones[0].islands[0].region;
    assert_eq!(region.contains([10_500_000, 18_000_000]).unwrap(), Some(true));
    assert_eq!(region.contains([12_000_000, 18_000_000]).unwrap(), Some(false));
}

#[test]
fn two_vertex_hatch_hole_needs_bulges_on_copper_and_mask() {
    let mut s = session();
    drc::tests::outline(&mut s);
    let top = copper_layers(&s)[0];
    let mask = layer(&s, LayerPurpose::Mask);
    let mut logo = LOGO.iter().copied().take_while(|pair| *pair != (92, "2")).collect::<Vec<_>>();
    logo.extend([
        (92, "2"),
        (72, "1"),
        (73, "1"),
        (93, "2"),
        (10, "11"),
        (20, "2.5"),
        (42, "1"),
        (10, "14"),
        (20, "2.5"),
        (42, "1"),
        (97, "0"),
        (75, "0"),
    ]);
    let mut flat = logo.clone();
    flat.retain(|pair| pair.0 != 42);
    let text = dxf_text(&[&logo, &flat], Some("4"));
    for dest in [mask, top] {
        let mut params = json!({"format":"dxf","layer":dest,"text":text,"origin":pt(0,20_000_000)});
        let refused = message(import(&mut s, params.clone()).unwrap_err());
        assert!(refused.contains("hatch requires closed polyline boundaries"), "{refused}");
        params["skip_unsupported"] = json!(true);
        let result = import(&mut s, params).unwrap();
        let rows = result["artwork_import"]["entities"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["kind"], "HATCH");
        assert_eq!(rows[0]["status"], "approximated");
        assert!((1..=1000).contains(&rows[0]["max_error_nm"].as_i64().unwrap()));
        assert_eq!(rows[1]["status"], "dropped");
        assert!(rows[1]["reason"].as_str().unwrap().contains("closed polyline boundaries"));
        let center = pt(12_500_000, 17_500_000);
        if dest == top {
            let board = view(&s);
            assert_eq!(board.zones().len(), 1);
            assert_eq!(board.zones()[0].holes.len(), 1);
            assert!(contains(&board.zones()[0].holes[0], center));
        } else {
            let drawings = drawings_on(&s, mask);
            assert!(drawings.iter().any(|d| d.filled && contains(&d.points, pt(10_500_000, 17_500_000))));
            assert!(!drawings.iter().any(|d| contains(&d.points, center)));
        }
    }
}

#[test]
fn shallow_closed_bulges_stay_regions_even_with_loose_tolerance() {
    let mut s = session();
    drc::tests::outline(&mut s);
    let top = copper_layers(&s)[0];
    let mask = layer(&s, LayerPurpose::Mask);
    let lens = &[(0, "LWPOLYLINE"), (70, "1"), (10, "0"), (20, "0"), (42, "0.01"), (10, "10"), (20, "0"), (42, "0.01")];
    // The second closed path rounds to just two board points. It must not become a 1 mm track either.
    let flat = &[(0, "LWPOLYLINE"), (70, "1"), (10, "0"), (20, "2"), (10, "10"), (20, "2"), (10, "10"), (20, "2.0000001")];
    let text = dxf_text(&[lens, flat], Some("4"));
    for dest in [mask, top] {
        let params = json!({"format":"dxf","layer":dest,"text":text,"origin":pt(10_000_000,20_000_000),"stroke_nm":1_000_000,"tolerance_nm":100_000});
        let result = import(&mut s, params).unwrap();
        let rows = result["artwork_import"]["entities"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["status"], "approximated");
        assert_eq!(rows[0]["max_error_nm"], 12_503);
        assert_eq!(rows[1]["status"], "dropped");
        assert!(rows[1]["reason"].is_string() && rows[1].get("max_error_nm").is_none());
        let board = view(&s);
        assert!(board.tracks().is_empty());
        if dest == top {
            assert_eq!(board.zones().len(), 1);
            assert_eq!(twice_area(&board.zones()[0].points).abs(), 1_000_000_000_000);
        } else {
            let drawings = drawings_on(&s, mask);
            assert_eq!(drawings.len(), 1);
            assert!(drawings[0].filled && drawings[0].closed);
            assert_eq!(twice_area(&drawings[0].points).abs(), 1_000_000_000_000);
        }
    }
}

#[test]
fn shallow_joined_arcs_and_spline_spans_keep_their_area_without_a_stroke() {
    let forward = &[(0, "LWPOLYLINE"), (10, "0"), (20, "0"), (42, "0.01"), (10, "10"), (20, "0")];
    let back = &[(0, "LWPOLYLINE"), (10, "10"), (20, "0"), (42, "0.01"), (10, "0"), (20, "0")];
    let upper = &[(0, "ARC"), (10, "5"), (20, "-99.9847695156"), (40, "100"), (50, "89"), (51, "91")];
    let lower = &[(0, "ARC"), (10, "5"), (20, "99.9847695156"), (40, "100"), (50, "269"), (51, "271")];
    let spline = &[
        (0, "SPLINE"),
        (70, "1"),
        (71, "2"),
        (40, "0"),
        (40, "0"),
        (40, "0"),
        (40, "0.5"),
        (40, "0.5"),
        (40, "1"),
        (40, "1"),
        (40, "1"),
        (10, "0"),
        (20, "0"),
        (10, "5"),
        (20, "0.09"),
        (10, "10"),
        (20, "0"),
        (10, "5"),
        (20, "-0.09"),
        (10, "0"),
        (20, "0"),
    ];
    for (text, count, height) in [
        (dxf_text(&[forward, back], Some("4")), 2, 100_000),
        (dxf_text(&[upper, lower], Some("4")), 2, 30_460),
        (dxf_text(&[spline], Some("4")), 1, 90_000),
    ] {
        let mut s = session();
        drc::tests::outline(&mut s);
        let top = copper_layers(&s)[0];
        let mask = layer(&s, LayerPurpose::Mask);
        for dest in [mask, top] {
            let params = json!({"format":"dxf","layer":dest,"text":text,"origin":pt(10_000_000,20_000_000),"tolerance_nm":100_000});
            let result = import(&mut s, params).unwrap();
            let rows = result["artwork_import"]["entities"].as_array().unwrap();
            assert_eq!(rows.len(), count);
            for row in rows {
                assert_eq!(row["status"], "approximated");
                assert!((1..=25_000).contains(&row["max_error_nm"].as_i64().unwrap()));
            }
            let board = view(&s);
            assert!(board.tracks().is_empty());
            let points = if dest == top {
                assert_eq!(board.zones().len(), 1);
                board.zones()[0].points.clone()
            } else {
                let drawings = drawings_on(&s, mask);
                assert_eq!(drawings.len(), 1);
                assert!(drawings[0].filled && drawings[0].closed);
                drawings[0].points.clone()
            };
            assert!(contains(&points, pt(15_000_000, 20_000_000)));
            let ys = points.iter().map(|p| p.y_nm);
            assert_eq!(ys.clone().max().unwrap() - ys.min().unwrap(), height);
        }
    }
}

#[test]
fn nested_positive_fills_keep_the_center_on_mask_and_assigned_copper() {
    let (mut s, top, net) = assigned_board();
    let mask = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Mask).unwrap().id;
    let outer = &[(0, "SOLID"), (10, "0"), (20, "0"), (11, "10"), (21, "0"), (12, "0"), (22, "10"), (13, "10"), (23, "10")];
    let center = pt(5_000_000, 15_000_000);
    for (layer, kind) in [(mask, "SOLID"), (top, "SOLID"), (mask, "TRACE"), (top, "TRACE")] {
        let inner = &[(0, kind), (10, "3"), (20, "3"), (11, "7"), (21, "3"), (12, "3"), (22, "7"), (13, "7"), (23, "7")];
        let text = dxf_text(&[outer, inner], Some("4"));
        let mut params = json!({"format":"dxf","layer":layer,"text":text,"origin":pt(0,20_000_000)});
        if layer == top {
            params["net"] = json!(net);
        }
        let result = import(&mut s, params).unwrap();
        let rows = result["artwork_import"]["entities"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["kind"], kind);
        assert!(rows.iter().all(|row| row["status"] == "exact"));
        if layer == top {
            let board = view(&s);
            assert_eq!(board.zones().len(), 1);
            let zone = &board.zones()[0];
            assert_eq!(zone.net, net);
            assert!(zone.holes.is_empty() && contains(&zone.points, center));
        } else {
            let drawings = drawings_on(&s, mask);
            assert_eq!(drawings.len(), 1);
            assert!(drawings[0].filled && contains(&drawings[0].points, center));
        }
        s.apply("edit.undo", &json!({})).unwrap();
    }
}

#[test]
fn translated_spline_span_gap_uses_the_board_tolerance() {
    let (mut s, top, net) = assigned_board();
    for gap in ["0.005", "0.0005"] {
        let spline = &[
            (0, "SPLINE"),
            (71, "1"),
            (40, "0"),
            (40, "0"),
            (40, "1"),
            (40, "1"),
            (40, "2"),
            (40, "2"),
            (10, "10000000"),
            (20, "0"),
            (10, "10000001"),
            (20, "0"),
            (10, "10000001"),
            (20, gap),
            (10, "10000002"),
            (20, gap),
        ];
        let line = &[(0, "LINE"), (10, "10000000"), (20, "2"), (11, "10000002"), (21, "2")];
        let text = dxf_text(&[spline, line], Some("4"));
        let params = json!({"format":"dxf","layer":top,"net":net,"text":text,"stroke_nm":250_000,"anchor":"center",
            "origin":pt(5_000_000,15_000_000),"skip_unsupported":true,"dry_run":true});
        let result = import(&mut s, params).unwrap();
        let row = &result["artwork_import"]["entities"][0];
        if gap == "0.005" {
            assert_eq!(row["status"], "dropped");
            assert!(row["reason"].as_str().unwrap().contains("gap"));
            assert!(row.get("max_error_nm").is_none());
        } else {
            assert_eq!(row["status"], "approximated");
            assert!((500..=1000).contains(&row["max_error_nm"].as_i64().unwrap()));
        }
    }
}

fn board_with_two_nets() -> (Session, Uuid, Uuid, Uuid) {
    let mut s = crate::board::track::tests::routed_fixture();
    drc::tests::outline(&mut s);
    let top = copper_layers(&s)[0];
    let lines = view(&s).ratsnest().unwrap().lines;
    let second = lines.iter().find(|line| line.net != lines[0].net).unwrap();
    let [a, b] = [&lines[0], second].map(|line| {
        let pad = format!("{}:{}", line.from.footprint, line.from.pad.number.as_str());
        let target = view(&s).net_class_target_for_copper(&pad).unwrap().unwrap();
        let (next, net) = s.project().unwrap().with_promoted_net(&target).unwrap();
        s.change(next).unwrap();
        net
    });
    assert_ne!(a, b);
    (s, top, a, b)
}

/// Preview and refusal plan independently, with different fresh track IDs.
fn clearance_locations(s: &mut Session, text: String) -> Vec<Point> {
    let top = copper_layers(s)[0];
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut params = json!({"format":"dxf","layer":top,"text":text,"stroke_nm":250_000,"dry_run":true});
    let preview = import(s, params.clone()).unwrap();
    let conflicts = preview["artwork_import"]["conflicts"].as_array().unwrap();
    assert!(!conflicts.is_empty() && conflicts.iter().all(|issue| issue["kind"] == "clearance"), "{preview}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    params["dry_run"] = json!(false);
    let refusal = message(import(s, params).unwrap_err());
    assert!(refusal.contains(&conflicts[0]["at"].to_string()), "{refusal}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    conflicts.iter().map(|issue| serde_json::from_value(issue["at"].clone()).unwrap()).collect()
}

#[test]
fn clearance_marks_contact_inside_both_the_track_and_the_non_plated_hole() {
    use crate::{
        authoring::{Action, Item, Kind, Primitive},
        board::definition::{CircularNpth, tests::place_mounting_fixture},
    };
    let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let center = pt(10 * MM, 10 * MM);
    let hole = CircularNpth { center, diameter_nm: 2 * MM, machining: Vec::new(), finished_hole: None };
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::NonPlatedHole { hole } }).unwrap();
    let mut s = place_mounting_fixture(editor.snapshot().as_ref(), false);
    drc::tests::outline(&mut s);
    let text = dxf_text(&[&[(0, "LINE"), (10, "5"), (20, "-10.1"), (11, "15"), (21, "-10.1")]], Some("4"));
    let locations = clearance_locations(&mut s, text);
    assert_eq!(locations.len(), 1);
    let at = locations[0];
    assert!((5 * MM..=15 * MM).contains(&at.x_nm) && (at.y_nm - 10_100_000).abs() <= 125_000, "{at:?}");
    assert!((at.x_nm - center.x_nm).pow(2) + (at.y_nm - center.y_nm).pow(2) <= MM * MM, "{at:?}");
}

#[test]
fn clearance_orders_parallel_and_end_gaps_independently_of_track_ids() {
    let forward = &[(0, "LINE"), (10, "2"), (20, "-5"), (11, "22"), (21, "-5")];
    let reverse = &[(0, "LINE"), (10, "22"), (20, "-5.35"), (11, "2"), (21, "-5.35")];
    let left = &[(0, "LINE"), (10, "12"), (20, "-15"), (11, "13"), (21, "-15")];
    let right = &[(0, "LINE"), (10, "13.35"), (20, "-15"), (11, "14.35"), (21, "-15")];
    // Import all four at once, then pin the reverse track below and above any fresh
    // v4 UUID so both DRC name orders are exercised without relying on randomness.
    for fixed in [None, Some(Uuid::from_u128(1)), Some(Uuid::from_u128(u128::MAX))] {
        let mut s = session();
        drc::tests::outline(&mut s);
        let text = if let Some(id) = fixed {
            let top = copper_layers(&s)[0];
            let text = dxf_text(&[reverse], Some("4"));
            import(&mut s, json!({"format":"dxf","layer":top,"text":text,"stroke_nm":250_000})).unwrap();
            let mut next = s.project().unwrap().clone();
            std::sync::Arc::make_mut(&mut next.board).tracks[0].id = id;
            s.change(next).unwrap();
            dxf_text(&[forward, left, right], Some("4"))
        } else {
            dxf_text(&[forward, reverse, left, right], Some("4"))
        };
        assert_eq!(clearance_locations(&mut s, text), [pt(2 * MM, 5_175_000), pt(13_175_000, 15 * MM)]);
    }
}

#[test]
fn clearance_marks_the_gap_at_an_arc_endpoint() {
    use crate::board::{
        arc::{self, ArcTrack, Direction},
        local_nets::{LocalNets, Row},
    };
    let (mut s, top, a, b) = board_with_two_nets();
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c),
        layer: top,
        width_nm: 250_000,
        center: pt(10 * MM, 10 * MM),
        start: pt(20 * MM, 10 * MM),
        end: pt(10 * MM, 20 * MM),
        direction: Direction::Clockwise,
    };
    let board = view(&s).target.board;
    run(&mut s, arc::SET_ARCS, json!({"board":board,"arcs":[arc]})).unwrap();
    let mut next = s.project().unwrap().clone();
    let board = std::sync::Arc::make_mut(&mut next.board);
    board.local_nets = LocalNets::from_rows(vec![Row::Track { object: arc.id, net: a }], board).unwrap().into();
    s.change(next).unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = dxf_text(&[&[(0, "LINE"), (10, "20.35"), (20, "0"), (11, "22"), (21, "0")]], Some("4"));
    let mut params = json!({"format":"dxf","layer":top,"net":b,"text":text,"stroke_nm":250_000,"origin":pt(0,10*MM),"dry_run":true});
    let preview = import(&mut s, params.clone()).unwrap();
    let issue = &preview["artwork_import"]["conflicts"][0];
    assert_eq!(issue["kind"], "clearance", "{preview}");
    assert_eq!(issue["at"], json!(pt(20_175_000, 10 * MM)));
    params["dry_run"] = json!(false);
    let refusal = message(import(&mut s, params).unwrap_err());
    assert!(refusal.contains(&issue["at"].to_string()), "{refusal}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn off_center_short_marks_the_contact_not_either_track_midpoint() {
    let (mut s, top, a, b) = board_with_two_nets();
    let mm = |x: i64, y: i64| pt(x * 1_000_000, y * 1_000_000);
    let horizontal = dxf_text(&[&[(0, "LINE"), (10, "0"), (20, "0"), (11, "20"), (21, "0")]], Some("4"));
    let vertical = dxf_text(&[&[(0, "LINE"), (10, "0"), (20, "0"), (11, "0"), (21, "-20")]], Some("4"));
    let line = |net, y| json!({"format":"dxf","layer":top,"net":net,"text":horizontal,"stroke_nm":250_000,"origin":mm(2,y)});
    import(&mut s, line(a, 5)).unwrap();
    let mut params = json!({"format":"dxf","layer":top,"net":b,"text":vertical,"stroke_nm":250_000,"origin":mm(4,3)});
    let check = |s: &mut Session, mut params: Value, expected: &[Point]| {
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let revision = s.revision();
        params["dry_run"] = json!(true);
        let preview = import(s, params.clone()).unwrap();
        let issue = &preview["artwork_import"]["conflicts"][0];
        assert_eq!(issue["kind"], "short", "{preview}");
        let at: Point = serde_json::from_value(issue["at"].clone()).unwrap();
        assert!(expected.contains(&at), "{issue}");
        params["dry_run"] = json!(false);
        let refusal = message(import(s, params).unwrap_err());
        assert!(refusal.contains(&issue["at"].to_string()), "{refusal}");
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    };
    check(&mut s, params.clone(), &[mm(4, 5)]);
    // A second crossing with the import's own net is not the short. Without an
    // assignment the imported segment bridges the two existing nets instead.
    import(&mut s, line(b, 15)).unwrap();
    check(&mut s, params.clone(), &[mm(4, 5)]);
    params.as_object_mut().unwrap().remove("net");
    check(&mut s, params, &[mm(4, 5), mm(4, 15)]);
}

#[test]
fn all_dropped_process_imports_report_reasons_without_an_edit() {
    let mut s = session();
    let top = copper_layers(&s)[0];
    let mask = layer(&s, LayerPurpose::Mask);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let open = dxf_text(&[&[(0, "LINE"), (10, "0"), (20, "0"), (11, "1"), (21, "0")]], Some("4"));
    let tiny = dxf_text(&[&[(0, "LINE"), (10, "0"), (20, "0"), (11, "0.0000001"), (21, "0")]], Some("4"));
    let text = dxf_text(&[&[(0, "TEXT"), (1, "caption")]], Some("4"));
    for (dest, source, kind, reason) in
        [(mask, &open, "LINE", "mask opening"), (top, &tiny, "LINE", "collapsed"), (top, &text, "TEXT", "explode"), (mask, &text, "TEXT", "explode")]
    {
        for dry_run in [true, false] {
            let params = json!({"format":"dxf","layer":dest,"text":source,"skip_unsupported":kind == "TEXT","dry_run":dry_run});
            let reply = import(&mut s, params).unwrap();
            let report = &reply["artwork_import"];
            let rows = report["entities"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["kind"], kind);
            assert_eq!(rows[0]["status"], "dropped");
            assert!(rows[0]["reason"].as_str().unwrap().contains(reason), "{report}");
            assert_eq!(report["dry_run"], dry_run);
            assert_eq!(report.get("bounds"), Some(&Value::Null));
            if dest == top {
                for field in ["tracks", "zones", "conflicts"] {
                    assert_eq!(report[field], json!([]));
                }
            } else {
                assert_eq!(report["drawings"], json!([]));
                assert_eq!(report["filled_points"], 0);
            }
            if kind == "TEXT" {
                assert_eq!(report["skipped"][0]["what"], rows[0]["reason"]);
            }
            assert_eq!(s.revision(), revision);
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        }
    }
}

#[test]
fn short_clearance_and_clipped_pour_preview_but_do_not_publish() {
    let (mut s, top, net) = assigned_board();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let pads = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap().pads;
    let (a, b) = (pads[0].center, pads[1].center);
    let mid = pt((a.x_nm + b.x_nm) / 2, a.y_nm);
    for (x, y, kind) in [("2", "0", "short"), ("0", "0.2", "clearance")] {
        let text = dxf_text(&[&[(0, "LINE"), (10, "0"), (20, "0"), (11, x), (21, y)]], None);
        let origin = if kind == "short" { pt(mid.x_nm - 1_000_000, mid.y_nm) } else { mid };
        let mut params = json!({"format":"dxf","layer":top,"net":net,"text":text,"stroke_nm":150_000,"origin":origin,"dry_run":true});
        let preview = import(&mut s, params.clone()).unwrap();
        let conflicts = preview["artwork_import"]["conflicts"].as_array().unwrap();
        assert!(conflicts.iter().any(|c| c["kind"] == kind && c["at"]["x_nm"].is_number()), "{conflicts:?}");
        params["dry_run"] = json!(false);
        assert!(message(import(&mut s, params).unwrap_err()).contains("x_nm"));
    }
    let params = json!({"format":"dxf","layer":top,"text":dxf_text(&[LOGO],None),"origin":pt(12_000_000,20_000_000)});
    assert!(message(import(&mut s, params).unwrap_err()).contains("clip"));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Run a board command at the session's current revision.
fn run(s: &mut Session, command: &str, params: Value) -> Result<Value, CommandError> {
    let mut params = params;
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params)
}

/// The saved board document's format header.
fn board_format(saved: &crate::persistence::Documents) -> String {
    let board: Value = serde_json::from_slice(&saved[&crate::persistence::test_board_path(saved)]).unwrap();
    board["format"].as_str().unwrap().to_owned()
}

/// The saved documents with the board's format header replaced.
fn relabel(saved: &crate::persistence::Documents, format: &str) -> crate::persistence::Documents {
    let path = crate::persistence::test_board_path(saved);
    let header = format!("\"format\": \"{}\"", board_format(saved));
    let text = String::from_utf8(saved[&path].clone()).unwrap();
    assert!(text.contains(&header));
    let mut relabelled = saved.clone();
    relabelled.insert(path, text.replacen(&header, &format!("\"format\": \"{format}\""), 1).into_bytes());
    relabelled
}

/// Imported copper on a persistent net, mask openings and unassigned pours are written as board
/// format 102, which earlier formats (including hatched-zone format 95, jumper-waiver format 100
/// and outline-tied-plane format 101) refuse; format 102 also carries hatched zones, jumper
/// waivers, outline-tied planes and sticky `pad_override_format`, and removing the artwork returns
/// the board to its earlier format.
#[test]
fn imported_artwork_needs_board_format_102() {
    let newest = crate::persistence::ARTWORK_COPPER_BOARD_FORMAT;
    let hatched = crate::persistence::HATCHED_ZONE_BOARD_FORMAT;
    let jumper = crate::persistence::JUMPER_WAIVER_BOARD_FORMAT;
    let tied = crate::persistence::TIED_PLANE_BOARD_FORMAT;
    let refusal = format!("requires board format {newest}");
    let (mut s, top, net) = assigned_board();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_ne!(board_format(&before), newest);
    let text = dxf_text(&[ANTENNA], Some("4"));
    import(&mut s, json!({"layer":top,"net":net,"format":"dxf","text":text,"stroke_nm":250_000,"origin":pt(0,20_000_000)})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_format(&saved), newest);
    assert_eq!(s.snapshot().unwrap().board_write_format(), newest);
    // Earlier headers (including format 66 local nets, format 95 hatched zones, format 100 jumper waivers and format 101 outline ties) refuse the track assignment.
    for older in [board_format(&before).as_str(), crate::persistence::LOCAL_NETS_BOARD_FORMAT, hatched, tied] {
        let error = decode_documents(&relabel(&saved, older)).unwrap_err();
        assert!(error.contains(&refusal), "{older}: {error}");
    }
    assert!(decode_documents(&relabel(&saved, jumper)).is_err());
    let error = decode_documents(&relabel(&before, newest)).unwrap_err();
    assert!(error.contains("and that format requires one"), "{error}");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    // An ordinary assigned zone alone does not upgrade the board to format 102; adding hatched fill
    // saves as format 95, adding persistent-net tracks upgrades it to format 102 (preserving
    // pad_override_format), and undoing the tracks steps back down to format 95.
    import(&mut s, json!({"layer":top,"net":net,"format":"dxf","text":dxf_text(&[LOGO],Some("4")),"origin":pt(0,20_000_000)})).unwrap();
    let assigned_logo_only = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_ne!(board_format(&assigned_logo_only), newest);
    let zone_id = view(&s).zones()[0].id;
    let mut options = view(&s).zones()[0].options.clone();
    options.hatch = Some(zones::Hatch { line_width_nm: 250_000, gap_nm: 500_000, angle_mdeg: 0 });
    run(&mut s, zones::SET_ZONE, json!({"zone":zone_id,"options":options})).unwrap();
    let hatched_only = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_format(&hatched_only), hatched);
    import(&mut s, json!({"layer":top,"net":net,"format":"dxf","text":text,"stroke_nm":250_000,"origin":pt(0,20_000_000)})).unwrap();
    let both = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_format(&both), newest);
    assert_eq!(encode_documents(decode_documents(&both).unwrap()).unwrap(), both);
    let mut marked = (*s.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut marked.board).pad_override_format = true;
    let marked_docs = encode_documents(std::sync::Arc::new(marked)).unwrap();
    assert_eq!(board_format(&marked_docs), newest);
    assert!(decode_documents(&marked_docs).unwrap().board.pad_override_format);
    assert!(decode_documents(&relabel(&both, hatched)).unwrap_err().contains(&refusal));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), hatched_only);

    // A mask opening alone, then an unassigned pour alone, each need format 100 too.
    let mut s = session();
    drc::tests::outline(&mut s);
    let plain = board_format(&encode_documents(s.snapshot().unwrap()).unwrap());
    let mask = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Mask).unwrap().id;
    import(&mut s, json!({"format":"dxf","layer":mask,"text":dxf_text(&[LOGO],None),"origin":pt(0,20_000_000)})).unwrap();
    let opened = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_format(&opened), newest);
    assert!(decode_documents(&relabel(&opened, &plain)).is_err());
    assert!(decode_documents(&relabel(&opened, crate::persistence::FILLED_DRAWING_BOARD_FORMAT)).unwrap_err().contains(&refusal));
    assert!(decode_documents(&relabel(&opened, hatched)).is_err());
    s.apply("edit.undo", &json!({})).unwrap();
    let top = copper_layers(&s)[0];
    import(&mut s, json!({"format":"dxf","layer":top,"text":dxf_text(&[LOGO],None),"origin":pt(0,20_000_000)})).unwrap();
    let poured = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_format(&poured), newest);
    assert!(decode_documents(&relabel(&poured, &plain)).is_err());
    assert!(decode_documents(&relabel(&poured, crate::persistence::ZONE_HOLES_BOARD_FORMAT)).unwrap_err().contains(&refusal));
    assert!(decode_documents(&relabel(&poured, hatched)).is_err());
    assert_eq!(encode_documents(decode_documents(&poured).unwrap()).unwrap(), poured);
}

/// An unassigned imported pour splits and copies into unassigned pours, refuses a merge, and
/// region inspection reports it as unassigned rather than as a missing net.
#[test]
fn unassigned_pour_splits_copies_and_inspects() {
    use crate::board::{
        region::INSPECT_REGION,
        zones::reshape::{COPY_ZONE, MERGE_ZONES, SPLIT_ZONE},
    };
    let mut s = session();
    drc::tests::outline(&mut s);
    let copper = copper_layers(&s);
    import(&mut s, json!({"format":"dxf","layer":copper[0],"text":dxf_text(&[LOGO],None),"origin":pt(0,20_000_000)})).unwrap();
    let id = view(&s).zones()[0].id;
    assert!(view(&s).zones()[0].is_floating());
    let line = [pt(12_500_000, 14_000_000), pt(12_500_000, 21_000_000)];
    let reply = run(&mut s, SPLIT_ZONE, json!({"zone":id,"line":line})).unwrap();
    assert_eq!(reply["zones"]["created"].as_array().unwrap().len(), 1, "{reply}");
    assert_eq!(view(&s).zones().len(), 2);
    assert!(view(&s).zones().iter().all(zones::Zone::is_floating));
    let reply = run(&mut s, COPY_ZONE, json!({"zone":id,"layers":[copper[1]]})).unwrap();
    assert_eq!(reply["zones"]["created"].as_array().unwrap().len(), 1, "{reply}");
    let pours = view(&s).zones();
    assert_eq!(pours.len(), 3);
    assert!(pours.iter().all(zones::Zone::is_floating));
    let front: Vec<Uuid> = pours.iter().filter(|zone| zone.layers == [copper[0]]).map(|zone| zone.id).collect();
    let error = run(&mut s, MERGE_ZONES, json!({"zones":front})).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(text) if text.contains("Unassigned zones cannot be merged")), "{error:?}");
    let region =
        run(&mut s, INSPECT_REGION, json!({"bounds":{"min":pt(9_000_000,14_000_000),"max":pt(16_000_000,21_000_000)},"kinds":["zones"]})).unwrap();
    let found = region["region"]["objects"].as_array().unwrap();
    assert_eq!(found.len(), 3, "{region}");
    assert!(found.iter().all(|zone| zone["net_state"] == "unassigned"), "{region}");
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let poured = decode_documents(&saved).unwrap().boards().next().unwrap().fill_for_check().unwrap();
    assert_eq!(poured.zones.len(), 3);
}

/// Rounding the corner of an imported antenna on a net keeps the arc on that net through save
/// and reopen; replacing the antenna's path keeps the net on the new segments.
#[test]
fn edited_antenna_keeps_its_net() {
    let (mut s, top, net) = assigned_board();
    let text = dxf_text(&[ANTENNA], Some("4"));
    let reply = import(&mut s, json!({"layer":top,"net":net,"format":"dxf","text":text,"stroke_nm":250_000,"origin":pt(0,20_000_000)})).unwrap();
    let ids: Vec<Uuid> = serde_json::from_value(reply["artwork_import"]["track_ids"].clone()).unwrap();
    assert_eq!(ids.len(), 2);
    let imported = encode_documents(s.snapshot().unwrap()).unwrap();

    run(&mut s, crate::board::round_corners::ROUND_CORNERS, json!({"tracks":ids,"radius_nm":500_000})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let routed = reopened.boards().next().unwrap().inspect_routed();
    assert_eq!(routed.arcs.len(), 1);
    assert_eq!(routed.arcs[0]["net_id"], json!(net));
    let antenna: Vec<&Value> = routed.tracks.iter().filter(|t| t["start"]["y_nm"].as_i64().unwrap() >= 15_000_000).collect();
    assert!(antenna.len() == 2 && antenna.iter().all(|t| t["net_id"] == json!(net)), "{antenna:?}");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), imported);

    // DXF Y points up, so the antenna runs (0, 20 mm), (0, 18 mm), (4 mm, 18 mm) on the board.
    let path = [pt(0, 20_000_000), pt(4_000_000, 20_000_000), pt(4_000_000, 18_000_000)];
    run(&mut s, crate::REPLACE_TRACK_PATH, json!({"tracks":ids,"points":path})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let routed = reopened.boards().next().unwrap().inspect_routed();
    let replaced: Vec<&Value> = routed.tracks.iter().filter(|t| t["start"]["y_nm"].as_i64().unwrap() >= 15_000_000).collect();
    assert_eq!(replaced.len(), 2);
    assert!(replaced.iter().all(|t| t["net_id"] == json!(net)), "{replaced:?}");
}

/// Drawings and outlines still join DXF ends within 100 nm in the file, while copper joins only
/// within 1 nm on the board, so its reported error bound covers the joins.
#[test]
fn outline_ends_join_within_the_file_distance() {
    // A 10 mm square whose last side ends 50 nm short of the first corner.
    let line = |a: [&'static str; 2], b: [&'static str; 2]| -> Vec<(i32, &'static str)> {
        vec![(0, "LINE"), (10, a[0]), (20, a[1]), (11, b[0]), (21, b[1])]
    };
    let sides =
        [line(["0", "0"], ["10", "0"]), line(["10", "0"], ["10", "10"]), line(["10", "10"], ["0", "10"]), line(["0", "10"], ["0", "0.00005"])];
    let entities: Vec<&[(i32, &str)]> = sides.iter().map(Vec::as_slice).collect();
    let text = dxf_text(&entities, Some("4"));
    let mut s = session();
    let outline = layer(&s, LayerPurpose::Outline);
    import(&mut s, json!({"format":"dxf","layer":outline,"text":text})).unwrap();
    let drawings = drawings_on(&s, outline);
    assert!(drawings.len() == 1 && drawings[0].closed, "{drawings:?}");

    let top = copper_layers(&s)[0];
    let params = json!({"format":"dxf","layer":top,"text":text,"scale":0.5,"origin":pt(2_000_000,2_000_000),"stroke_nm":150_000,"dry_run":true});
    let report = &import(&mut s, params).unwrap()["artwork_import"];
    assert_eq!((report["tracks"].as_array().unwrap().len(), report["zones"].as_array().unwrap().len()), (1, 0), "{report}");
}

/// The shorter segment supplies the only authored net, even if merging deletes it without
/// reshaping the unassigned covering track. Force both orders around the imported v4 UUID.
#[test]
fn merging_covered_antenna_keeps_its_net_in_either_id_order() {
    for cover in [Uuid::from_u128(1), Uuid::from_u128(u128::MAX)] {
        let (mut s, top, net) = assigned_board();
        let start = pt(2 * MM, 20 * MM);
        let end = pt(12 * MM, 20 * MM);
        route(&mut s, top, &[start, end]).unwrap();
        let mut next = s.project().unwrap().clone();
        let tracks = &mut std::sync::Arc::make_mut(&mut next.board).tracks;
        tracks.iter_mut().find(|track| track.start == start).unwrap().id = cover;
        tracks.sort_by_key(|track| track.id);
        s.change(next).unwrap();
        let text = dxf_text(&[&[(0, "LINE"), (10, "4"), (20, "0"), (11, "8"), (21, "0")]], Some("4"));
        let params = json!({"format":"dxf","layer":top,"net":net,"text":text,"stroke_nm":250_000,"origin":pt(0,20*MM)});
        let reply = import(&mut s, params).unwrap();
        let imported: Uuid = serde_json::from_value(reply["artwork_import"]["track_ids"][0].clone()).unwrap();
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let params = json!({"board":view(&s).target.board,"tracks":[cover,imported]});
        let report = run(&mut s, crate::MERGE_TRACKS, params).unwrap();
        assert_eq!(report["merge_tracks"]["removed"], json!([cover.max(imported)]));
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let reopened = decode_documents(&saved).unwrap();
        assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
        let routed = reopened.boards().next().unwrap().inspect_routed();
        let kept = routed.tracks.iter().find(|t| t["id"] == json!(cover.min(imported))).unwrap();
        assert_eq!(kept["net_id"], json!(net), "{kept}");
        assert_eq!((kept["start"].clone(), kept["end"].clone()), (json!(start), json!(end)));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// Straightening a route that joins an imported persistent-net segment with unassigned tracks
/// preserves the persistent net even when the imported segment itself is removed.
#[test]
fn straightening_antenna_joined_to_unassigned_tracks_keeps_net() {
    let (mut s, top, net) = assigned_board();
    let mm = |x: i64, y: i64| pt(x * 1_000_000, y * 1_000_000);
    let before_ids: std::collections::BTreeSet<Uuid> = view(&s).tracks().iter().map(|track| track.id).collect();
    // DXF segment (5, 0) -> (12, 0) placed at origin (0, 22 mm) lands at board (5 mm, 22 mm) -> (12 mm, 22 mm).
    let bridge = dxf_text(&[&[(0, "LINE"), (10, "5"), (20, "0"), (11, "12"), (21, "0")]], Some("4"));
    let reply = import(
        &mut s,
        json!({"layer":top,"net":net,"format":"dxf","text":bridge,"stroke_nm":crate::board::track::DEFAULT_WIDTH_NM,"origin":mm(0, 22)}),
    )
    .unwrap();
    let imported_id: Uuid = serde_json::from_value(reply["artwork_import"]["track_ids"][0].clone()).unwrap();
    // Extend both ends with unassigned detour legs so straightening collapses the route into one
    // straight segment that reuses an unassigned track's ID and removes `imported_id`.
    route(&mut s, top, &[mm(0, 18), mm(5, 18), mm(5, 22)]).unwrap();
    route(&mut s, top, &[mm(12, 22), mm(12, 18), mm(18, 18)]).unwrap();
    let tracks: Vec<Uuid> = view(&s).tracks().iter().map(|track| track.id).filter(|id| !before_ids.contains(id)).collect();
    assert_eq!(tracks.len(), 5);

    let report = run(&mut s, crate::STRAIGHTEN_TRACKS, json!({"tracks":tracks})).unwrap()["straighten_tracks"].clone();
    assert_eq!(report["changed"], true, "{report}");
    let kept: Vec<Uuid> = view(&s).tracks().iter().map(|track| track.id).filter(|id| !before_ids.contains(id)).collect();
    assert_eq!(kept.len(), 1);
    assert!(!kept.contains(&imported_id), "the imported segment was replaced by a kept unassigned leg");

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let routed = reopened.boards().next().unwrap().inspect_routed();
    let kept_track = routed.tracks.iter().find(|t| t["id"] == json!(kept[0])).unwrap();
    assert_eq!(kept_track["net_id"], json!(net), "{kept_track}");
}

/// Straightening a track that holds back a higher-priority floating artwork pour checks the
/// floating pour's fill change and refuses the shortcut when it would split an active-net zone.
#[test]
fn straightening_respects_floating_artwork_pour_holding_back_a_zone() {
    use crate::board::zones::{Connection, Options};
    let mut s = crate::board::track::tests::routed_fixture();
    drc::tests::outline_square(&mut s, -100, -100, 250);
    let mm = |x: i64, y: i64| pt(x * 1_000_000, y * 1_000_000);
    let front = copper_layers(&s)[0];
    let pad = view(&s)
        .footprints()
        .find_map(|placed| {
            let pad = placed.pads.iter().find(|pad| pad.net_membership.is_some())?;
            Some(format!("{}:{}", placed.id, pad.number))
        })
        .unwrap();
    let target = json!(view(&s).net_class_target_for_copper(&pad).unwrap().unwrap());

    // Import an 18 mm x 4 mm floating pour spanning x in [-4, 14] mm, y in [50, 54] mm (72 mm^2).
    let rect: &[(i32, &str)] =
        &[(0, "LWPOLYLINE"), (70, "1"), (10, "0"), (20, "0"), (10, "18"), (20, "0"), (10, "18"), (20, "4"), (10, "0"), (20, "4")];
    let imported = import(&mut s, json!({"format":"dxf","layer":front,"text":dxf_text(&[rect], Some("4")),"origin":mm(-4, 54)})).unwrap();
    let floating_id: Uuid = serde_json::from_value(imported["artwork_import"]["zone_ids"][0].clone()).unwrap();
    assert!(view(&s).zones().iter().find(|zone| zone.id == floating_id).unwrap().is_floating());
    let floating_opts = Options {
        priority: 1,
        connection: Connection::Solid,
        remove_unconnected_islands: false,
        min_unconnected_island_area_nm2: 40_000_000_000_000,
        ..Options::default()
    };
    run(&mut s, zones::SET_ZONE, json!({"zone":floating_id,"options":floating_opts})).unwrap();

    for at in [mm(0, 42), mm(0, 62)] {
        run(&mut s, crate::ADD_VIA, json!({"at":at,"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000})).unwrap();
    }
    let vias: Vec<Uuid> = view(&s).vias().iter().map(|via| via.id).collect();
    let active_opts = Options { priority: 0, connection: Connection::Solid, remove_unconnected_islands: true, ..Options::default() };
    let active_points = [mm(-2, 40), mm(2, 40), mm(2, 64), mm(-2, 64)];
    run(&mut s, zones::ADD_ZONE, json!({"layer":front,"target":target,"points":active_points,"options":active_opts})).unwrap();
    let joined = |s: &Session| {
        let fill = fill::compute(view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(!joined(&s), "the higher-priority floating artwork pour splits the active zone");

    // Route an unassigned detour through x = 4 mm (outside the active zone), splitting the
    // floating pour into two pieces below its 40 mm^2 limit so the active zone joins both vias.
    let before_ids: std::collections::BTreeSet<Uuid> = view(&s).tracks().iter().map(|track| track.id).collect();
    route(&mut s, front, &[mm(20, 44), mm(4, 44), mm(4, 60), mm(20, 60)]).unwrap();
    let tracks: Vec<Uuid> = view(&s).tracks().iter().map(|track| track.id).filter(|id| !before_ids.contains(id)).collect();
    assert!(joined(&s), "cutting the floating pour below its island area limit lets the active zone join");

    let report = run(&mut s, crate::STRAIGHTEN_TRACKS, json!({"tracks":tracks})).unwrap()["straighten_tracks"].clone();
    assert_eq!(report["changed"], false, "{report}");
    assert_eq!(report["skipped"][0]["reason"], "divides_zone", "{report}");
    assert!(joined(&s), "the active zone remains joined");
}

/// Entities whose edges collapse to zero length on board-grid rounding are reported dropped even
/// when chained onto surviving geometry, across open ends, reversed middle pieces and closed loops.
#[test]
fn collapsed_segment_in_joined_chain_is_reported_dropped() {
    let (mut s, top, net) = assigned_board();
    let before_tracks = view(&s).tracks().len();
    let dropped = |r: &Value| r["status"] == "dropped" && r["reason"].is_string() && r.get("max_error_nm").is_none() && r.get("error_mm").is_none();

    // Exact F1 pair: 1 mm LINE followed by a 0.1 nm LINE that joins and collapses on nm rounding.
    let pair = dxf_text(
        &[&[(0, "LINE"), (10, "0"), (20, "0"), (11, "1"), (21, "0")], &[(0, "LINE"), (10, "1"), (20, "0"), (11, "1.0000001"), (21, "0")]],
        Some("4"),
    );
    let mut params = json!({"format":"dxf","layer":top,"net":net,"text":pair,"stroke_nm":150_000,"origin":pt(0,20_000_000),"dry_run":true});
    let preview = import(&mut s, params.clone()).unwrap()["artwork_import"].clone();
    assert_eq!(preview["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(preview["tracks"][0]["points"].as_array().unwrap().len(), 2);
    let preview_rows = preview["entities"].as_array().unwrap();
    assert_eq!(preview_rows.len(), 2, "{preview_rows:?}");
    assert_eq!(preview_rows[0]["status"], "exact");
    assert!(dropped(&preview_rows[1]), "{preview_rows:?}");

    params["dry_run"] = json!(false);
    let applied = import(&mut s, params).unwrap()["artwork_import"].clone();
    assert_eq!(applied["entities"], preview["entities"]);
    assert_eq!(applied["track_ids"].as_array().unwrap().len(), 1);
    assert_eq!(view(&s).tracks().len(), before_tracks + 1);

    // Reversed 0.1 nm middle piece in a 3-LINE chain: ends stay exact, collapsed middle drops.
    let middle = dxf_text(
        &[
            &[(0, "LINE"), (10, "0"), (20, "0"), (11, "1"), (21, "0")],
            &[(0, "LINE"), (10, "1.0000001"), (20, "0"), (11, "1"), (21, "0")],
            &[(0, "LINE"), (10, "1.0000001"), (20, "0"), (11, "2"), (21, "0")],
        ],
        Some("4"),
    );
    let mid_report =
        import(&mut s, json!({"format":"dxf","layer":top,"net":net,"text":middle,"stroke_nm":150_000,"origin":pt(0,22_000_000),"dry_run":true}))
            .unwrap()["artwork_import"]
            .clone();
    let mid_rows = mid_report["entities"].as_array().unwrap();
    assert_eq!(mid_rows.len(), 3, "{mid_rows:?}");
    assert_eq!(mid_rows[0]["status"], "exact");
    assert!(dropped(&mid_rows[1]), "{mid_rows:?}");
    assert_eq!(mid_rows[2]["status"], "exact");
    assert_eq!(mid_report["tracks"][0]["points"].as_array().unwrap().len(), 3);

    // Closed loop whose 2nd edge is 0.1 nm long: all 5 LINEs join into one closed contour, the 4
    // surviving sides stay exact, and the collapsed 0.1 nm edge is reported dropped on copper and mask.
    let closed_loop = dxf_text(
        &[
            &[(0, "LINE"), (10, "0"), (20, "0"), (11, "5"), (21, "0")],
            &[(0, "LINE"), (10, "5"), (20, "0"), (11, "5"), (21, "0.0000001")],
            &[(0, "LINE"), (10, "5"), (20, "0.0000001"), (11, "5"), (21, "5")],
            &[(0, "LINE"), (10, "5"), (20, "5"), (11, "0"), (21, "5")],
            &[(0, "LINE"), (10, "0"), (20, "5"), (11, "0"), (21, "0")],
        ],
        Some("4"),
    );
    let mask = layer(&s, LayerPurpose::Mask);
    for dest in [top, mask] {
        let report = import(&mut s, json!({"format":"dxf","layer":dest,"text":closed_loop,"origin":pt(8_000_000,20_000_000),"dry_run":true}))
            .unwrap()["artwork_import"]
            .clone();
        let rows = report["entities"].as_array().unwrap();
        assert_eq!(rows.len(), 5, "{rows:?}");
        assert_eq!(rows[0]["status"], "exact", "{rows:?}");
        assert!(dropped(&rows[1]), "{rows:?}");
        assert!(rows[2..].iter().all(|r| r["status"] == "exact"), "{rows:?}");
    }
}

/// Solid HATCH group 75 controls nested region fill on both copper and mask: style 0 alternates
/// parity, style 1 keeps outer and first hole only (omitting deeper islands), style 2 ignores all
/// inner loops, and unknown styles refuse or drop when `skip_unsupported` is set.
#[test]
fn hatch_style_controls_nested_copper_and_mask_regions() {
    let nested_hatch = |style: &'static str| -> Vec<(i32, &'static str)> {
        vec![
            (0, "HATCH"),
            (70, "1"),
            (91, "3"),
            // Outer 10x10 square (area 100 mm^2)
            (92, "3"),
            (72, "0"),
            (73, "1"),
            (93, "4"),
            (10, "0"),
            (20, "0"),
            (10, "10"),
            (20, "0"),
            (10, "10"),
            (20, "10"),
            (10, "0"),
            (20, "10"),
            (97, "0"),
            // Middle 6x6 square (area 36 mm^2)
            (92, "2"),
            (72, "0"),
            (73, "1"),
            (93, "4"),
            (10, "2"),
            (20, "2"),
            (10, "8"),
            (20, "2"),
            (10, "8"),
            (20, "8"),
            (10, "2"),
            (20, "8"),
            (97, "0"),
            // Inner 2x2 square (area 4 mm^2)
            (92, "2"),
            (72, "0"),
            (73, "1"),
            (93, "4"),
            (10, "4"),
            (20, "4"),
            (10, "6"),
            (20, "4"),
            (10, "6"),
            (20, "6"),
            (10, "4"),
            (20, "6"),
            (97, "0"),
            (75, style),
        ]
    };

    // Place at origin (10 mm, 25 mm): DXF (x, y) -> board (10 + x, 25 - y) mm.
    // Probes: outer ring (11, 24) mm, middle ring (13, 22) mm, inner center (15, 20) mm.
    let probes = [[11_000_000, 24_000_000], [13_000_000, 22_000_000], [15_000_000, 20_000_000]];
    for (style, expected_zones, expected_holes, expected_copper, expected_mask_mm2) in
        [("0", 2usize, 1usize, [true, false, true], 68i128), ("1", 1, 1, [true, false, false], 64), ("2", 1, 0, [true, true, true], 100)]
    {
        let mut s = session();
        drc::tests::outline(&mut s);
        let top = copper_layers(&s)[0];
        let mask =
            view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Mask && l.side == Some(crate::board::setup::Side::Front)).unwrap().id;
        let hatch = nested_hatch(style);
        let text = dxf_text(&[&hatch], Some("4"));

        // Mask destination first (before adding unpoured copper zones): check filled area and Gerber openings.
        let mask_reply = import(&mut s, json!({"format":"dxf","layer":mask,"text":text,"origin":pt(10_000_000, 25_000_000)})).unwrap();
        assert_eq!(mask_reply["artwork_import"]["entities"][0]["status"], "exact");
        let drawings = drawings_on(&s, mask);
        assert!(drawings.iter().all(|d| d.filled && d.stroke_nm.is_none()));
        let mask_area: i128 = drawings.iter().map(|d| twice_area(&d.points).abs()).sum();
        assert_eq!(mask_area, 2 * expected_mask_mm2 * 1_000_000_000_000, "mask area style {style}");
        let output = view(&s).fabrication_outputs().unwrap();
        let gerber = output.iter().find(|file| file.name.ends_with("-Mask_Top.gbr")).unwrap();
        assert_eq!(gerber.contents.matches("G36*").count(), drawings.len(), "gerber style {style}");

        // Copper destination: check zone count, hole count, and filled copper at all 3 probes.
        let copper_reply = import(&mut s, json!({"format":"dxf","layer":top,"text":text,"origin":pt(10_000_000, 25_000_000)})).unwrap();
        assert_eq!(copper_reply["artwork_import"]["entities"][0]["status"], "exact");
        assert_eq!(view(&s).zones().len(), expected_zones, "style {style}");
        assert_eq!(view(&s).zones().iter().map(|z| z.holes.len()).sum::<usize>(), expected_holes, "style {style}");
        let poured = view(&s).fill_for_check().unwrap();
        let has_copper = |p: [i64; 2]| poured.zones.iter().flat_map(|z| &z.islands).any(|i| i.region.contains(p).unwrap() == Some(true));
        let actual = probes.map(has_copper);
        assert_eq!(actual, expected_copper, "copper probes for style {style}");
    }

    // Unknown hatch style refuses by default and drops with a reason when skip_unsupported is set.
    let mut s = session();
    drc::tests::outline(&mut s);
    let top = copper_layers(&s)[0];
    let mask = layer(&s, LayerPurpose::Mask);
    let bad = nested_hatch("3");
    let keep: &[(i32, &str)] =
        &[(0, "LWPOLYLINE"), (70, "1"), (10, "12"), (20, "0"), (10, "14"), (20, "0"), (10, "14"), (20, "2"), (10, "12"), (20, "2")];
    let text = dxf_text(&[&bad, keep], Some("4"));
    for dest in [top, mask] {
        let refused = message(import(&mut s, json!({"format":"dxf","layer":dest,"text":text,"origin":pt(10_000_000, 25_000_000)})).unwrap_err());
        assert!(refused.contains("unsupported hatch style 3"), "{refused}");
        let skipped = import(
            &mut s,
            json!({"format":"dxf","layer":dest,"text":text,"origin":pt(10_000_000, 25_000_000),"skip_unsupported":true,"dry_run":true}),
        )
        .unwrap()["artwork_import"]
            .clone();
        let rows = skipped["entities"].as_array().unwrap();
        assert_eq!(rows[0]["status"], "dropped", "{rows:?}");
        assert!(rows[0]["reason"].as_str().unwrap().contains("unsupported hatch style 3"), "{rows:?}");
        assert!(rows[0].get("max_error_nm").is_none());
        assert_eq!(rows[1]["status"], "exact", "{rows:?}");
    }
}

/// Two diagonally separated foreign pads inside an imported copper zone must report a witness on
/// an actual clipped patch rather than the aggregate bounding-box corner in intact copper.
#[test]
fn clipped_pour_reports_witness_on_actual_clipped_patch() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    for (index, (x_nm, y_nm)) in [(5_000_000_i64, 15_000_000_i64), (15_000_000_i64, 5_000_000_i64)].into_iter().enumerate() {
        s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":index as i64 * 10_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let component = s.project().unwrap().symbols[index].component;
        s.apply(
            crate::board::assignment::ASSIGN_FOOTPRINT,
            &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
        )
        .unwrap();
        s.apply(
            crate::board::assignment::PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":format!("component-{component}"),"x_nm":x_nm,"y_nm":y_nm,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    drc::tests::outline(&mut s);
    let top = copper_layers(&s)[0];
    let square: &[(i32, &str)] =
        &[(0, "LWPOLYLINE"), (70, "1"), (10, "0"), (20, "0"), (10, "20"), (20, "0"), (10, "20"), (20, "20"), (10, "0"), (20, "20")];
    let text = dxf_text(&[square], Some("4"));
    let mut params = json!({"format":"dxf","layer":top,"text":text,"origin":pt(0, 20_000_000),"dry_run":true});
    let preview = import(&mut s, params.clone()).unwrap();
    let conflicts = preview["artwork_import"]["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    let at = &conflicts[0]["at"];
    let (x, y) = (at["x_nm"].as_i64().unwrap(), at["y_nm"].as_i64().unwrap());
    let near_first = (x - 5_000_000).abs() <= 2_000_000 && (y - 15_000_000).abs() <= 2_000_000;
    let near_second = (x - 15_000_000).abs() <= 2_000_000 && (y - 5_000_000).abs() <= 2_000_000;
    assert!(near_first || near_second, "witness ({x}, {y}) must lie on a clipped patch near (5,15) or (15,5) mm, not (5,5)");
    params["dry_run"] = json!(false);
    let refused = message(import(&mut s, params).unwrap_err());
    assert!(refused.contains("clip"), "{refused}");
    assert!(refused.contains(&at.to_string()), "refusal must report the same witness {at}: {refused}");

    // Give each pad cluster its own zone. Reversing placement order must also reverse the
    // witnesses, independent of the zone IDs generated separately for preview and apply.
    let square = |lo, hi| [(0, "LWPOLYLINE"), (70, "1"), (10, lo), (20, lo), (10, hi), (20, lo), (10, hi), (20, hi), (10, lo), (20, hi)];
    let (first, second) = (square("2", "8"), square("12", "18"));
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    for (squares, centers) in [([&first, &second], [5, 15]), ([&second, &first], [15, 5])] {
        let text = dxf_text(&squares.map(|square| square.as_slice()), Some("4"));
        let mut params = json!({"format":"dxf","layer":top,"text":text,"origin":pt(0,20*MM),"dry_run":true});
        let preview = import(&mut s, params.clone()).unwrap();
        let conflicts = preview["artwork_import"]["conflicts"].as_array().unwrap();
        assert_eq!(conflicts.len(), 2, "{preview}");
        for (conflict, center) in conflicts.iter().zip(centers) {
            let at: Point = serde_json::from_value(conflict["at"].clone()).unwrap();
            assert!((at.x_nm - center * MM).abs() < 2 * MM && (at.y_nm - (20 - center) * MM).abs() < 2 * MM, "{preview}");
        }
        params["dry_run"] = json!(false);
        let refused = message(import(&mut s, params).unwrap_err());
        assert!(refused.contains(&conflicts[0]["at"].to_string()), "{refused}");
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// A solid HATCH whose inner hole collapses on the nanometre board grid must not silently emit its
/// surviving outer loop as exact: it refuses by default and drops as a whole under
/// `skip_unsupported` while importing a valid companion shape on both copper and mask.
#[test]
fn hatch_with_grid_collapsing_hole_refuses_or_drops_whole_entity() {
    let damaged_hatch: &[(i32, &str)] = &[
        (0, "HATCH"),
        (70, "1"),
        (91, "2"),
        // Outer 10x10 mm square
        (92, "3"),
        (72, "0"),
        (73, "1"),
        (93, "4"),
        (10, "0"),
        (20, "0"),
        (10, "10"),
        (20, "0"),
        (10, "10"),
        (20, "10"),
        (10, "0"),
        (20, "10"),
        (97, "0"),
        // Inner 0.4 nm-wide slit from x=2 to 2.0000004 mm, y=2 to 4 mm (collapses to 2 grid points)
        (92, "2"),
        (72, "0"),
        (73, "1"),
        (93, "4"),
        (10, "2"),
        (20, "2"),
        (10, "2.0000004"),
        (20, "2"),
        (10, "2.0000004"),
        (20, "4"),
        (10, "2"),
        (20, "4"),
        (97, "0"),
        (75, "0"),
    ];
    let companion: &[(i32, &str)] =
        &[(0, "LWPOLYLINE"), (70, "1"), (10, "12"), (20, "0"), (10, "14"), (20, "0"), (10, "14"), (20, "2"), (10, "12"), (20, "2")];
    let text = dxf_text(&[damaged_hatch, companion], Some("4"));

    for is_copper in [false, true] {
        let mut s = session();
        drc::tests::outline(&mut s);
        let dest = if is_copper {
            copper_layers(&s)[0]
        } else {
            view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Mask && l.side == Some(crate::board::setup::Side::Front)).unwrap().id
        };
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let refused = message(import(&mut s, json!({"format":"dxf","layer":dest,"text":text,"origin":pt(10_000_000, 25_000_000)})).unwrap_err());
        assert!(refused.contains("hatch boundary loop collapsed at board resolution"), "{refused}");
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

        let params = json!({"format":"dxf","layer":dest,"text":text,"origin":pt(10_000_000, 25_000_000),"skip_unsupported":true});
        let applied = import(&mut s, params).unwrap()["artwork_import"].clone();
        let rows = applied["entities"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0]["status"], "dropped", "{rows:?}");
        assert!(rows[0]["reason"].as_str().unwrap().contains("hatch boundary loop collapsed at board resolution"), "{rows:?}");
        assert!(rows[0].get("max_error_nm").is_none());
        assert_eq!(rows[1]["status"], "exact", "{rows:?}");
        let skipped = applied["skipped"].as_array().unwrap();
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(skipped[0]["what"].as_str().unwrap().contains("hatch boundary loop collapsed at board resolution"), "{skipped:?}");

        if is_copper {
            assert_eq!(view(&s).zones().len(), 1);
            let poured = view(&s).fill_for_check().unwrap();
            let has_copper = |p: [i64; 2]| poured.zones.iter().flat_map(|z| &z.islands).any(|i| i.region.contains(p).unwrap() == Some(true));
            assert!(!has_copper([15_000_000, 20_000_000]), "damaged hatch outer must not be emitted");
            assert!(has_copper([23_000_000, 24_000_000]), "companion shape must be emitted");
        } else {
            let drawings = drawings_on(&s, dest);
            assert_eq!(drawings.len(), 1);
            let mask_area: i128 = drawings.iter().map(|d| twice_area(&d.points).abs()).sum();
            assert_eq!(mask_area, 2 * 4 * 1_000_000_000_000, "only the 2x2 mm companion opening may be emitted");
            let output = view(&s).fabrication_outputs().unwrap();
            let gerber = output.iter().find(|file| file.name.ends_with("-Mask_Top.gbr")).unwrap();
            assert_eq!(gerber.contents.matches("G36*").count(), 1);
        }
    }
}

/// Default chord tolerance is 1 µm for DXF on copper or solder mask and stays 10 µm for
/// unrelated imports (silkscreen, outline, SVG).
#[test]
fn default_tolerance_is_one_micron_only_for_dxf_copper_and_mask() {
    let mut s = session();
    drc::tests::outline(&mut s);
    let top = copper_layers(&s)[0];
    let mask = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Mask).unwrap().id;
    let silk = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap().id;
    let outline = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let dxf_logo = dxf_text(&[LOGO], Some("4"));
    let svg_box =
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm" viewBox="0 0 10 10"><rect x="1" y="1" width="4" height="4"/></svg>"#;

    let copper_report =
        import(&mut s, json!({"format":"dxf","layer":top,"text":dxf_logo,"origin":pt(0,20_000_000),"dry_run":true})).unwrap()["artwork_import"]
            .clone();
    assert_eq!(copper_report["tolerance_nm"], COPPER_MASK_DEFAULT_TOLERANCE_NM);

    let mask_report =
        import(&mut s, json!({"format":"dxf","layer":mask,"text":dxf_logo,"origin":pt(0,20_000_000),"dry_run":true})).unwrap()["artwork_import"]
            .clone();
    assert_eq!(mask_report["tolerance_nm"], COPPER_MASK_DEFAULT_TOLERANCE_NM);

    let dxf_silk =
        import(&mut s, json!({"format":"dxf","layer":silk,"text":dxf_logo,"stroke_nm":150_000,"dry_run":true})).unwrap()["artwork_import"].clone();
    assert_eq!(dxf_silk["tolerance_nm"], DEFAULT_TOLERANCE_NM);

    let dxf_outline = import(
        &mut s,
        json!({"format":"dxf","layer":outline,"text":dxf_logo,"origin":pt(5_000_000,5_000_000),"replace_outline":true,"dry_run":true}),
    )
    .unwrap()["artwork_import"]
        .clone();
    assert_eq!(dxf_outline["tolerance_nm"], DEFAULT_TOLERANCE_NM);

    let svg_silk =
        import(&mut s, json!({"format":"svg","layer":silk,"text":svg_box,"stroke_nm":150_000,"dry_run":true})).unwrap()["artwork_import"].clone();
    assert_eq!(svg_silk["tolerance_nm"], DEFAULT_TOLERANCE_NM);
}

/// A board with both a jumper waiver (format 100) and imported DXF copper artwork upgrades cleanly
/// to format 102, round-trips preserving both features, refuses format 100 while artwork is
/// present, and steps back down to format 100 when the artwork is undone.
#[test]
fn jumper_waiver_and_imported_artwork_work_together() {
    use crate::board::definition::USER_ARTWORK_FORMAT;
    use crate::board::drc::waivers;

    let manifest = json!({
        "format": crate::library::LIBRARY_FORMAT,
        "id": "jumper-artwork-fixture",
        "name": "Jumper and artwork fixture",
        "license": "MIT OR Apache-2.0"
    });
    let footprint = json!({
        "format": USER_ARTWORK_FORMAT,
        "library": "jumper-artwork-fixture",
        "id": "jumper-2",
        "revision": 1,
        "name": "jumper-2",
        "license": "MIT OR Apache-2.0",
        "source": { "kind": "original", "reference": "test", "locator": "test" },
        "pads": [
            { "number": "1", "center": { "x_nm": -2_500_000, "y_nm": 0 }, "width_nm": 1_000_000, "height_nm": 1_000_000, "rotation": 0, "shape": "rectangle", "copper": "component_side" },
            { "number": "2", "center": { "x_nm":  2_500_000, "y_nm": 0 }, "width_nm": 1_000_000, "height_nm": 1_000_000, "rotation": 0, "shape": "rectangle", "copper": "component_side" }
        ],
        "graphics": [],
        "jumper_groups": [{ "id": "j1", "pads": ["1", "2"] }]
    });
    let documents = json!({ "library.json": manifest.to_string(), "footprints/jumper-2.json": footprint.to_string() });

    let mut s = session();
    s.apply("library.load_source", &json!({ "source": "jumper-artwork-fixture", "documents": documents })).unwrap();
    drc::tests::outline(&mut s);
    run(&mut s, crate::PLACE_RESISTOR, json!({ "x_nm": 0, "y_nm": 0 })).unwrap();
    let (comp, pins) = {
        let symbol = &s.project().unwrap().symbols[0];
        (symbol.component_id(), symbol.pins())
    };
    for (name, pin) in ["GND", "+5V"].iter().zip(&pins) {
        run(&mut s, crate::net_labels::ADD, json!({ "name": name, "style": "global", "x_nm": pin.x_nm, "y_nm": pin.y_nm })).unwrap();
    }
    run(
        &mut s,
        crate::ASSIGN_FOOTPRINT,
        json!({ "component": comp, "library": "jumper-artwork-fixture", "definition": "jumper-2", "definition_revision": 1, "mapping": { "1": "1", "2": "2" } }),
    )
    .unwrap();
    run(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({ "component": comp, "x_nm": 10_000_000, "y_nm": 10_000_000 })).unwrap();
    run(&mut s, crate::board::update::INITIALIZE_BASELINE, json!({})).unwrap();

    let board = view(&s).target.board;
    let report = s.check_design(&json!({})).unwrap();
    let finding = report["violations"].as_array().unwrap().iter().find(|f| f["kind"] == "jumper_nets").expect("jumper finding").clone();
    run(&mut s, waivers::WAIVE_FINDING, json!({ "board": board, "finding": finding, "reason": "Intentional bridge" })).unwrap();

    let with_jumper = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_format(&with_jumper), crate::persistence::JUMPER_WAIVER_BOARD_FORMAT);

    let top = copper_layers(&s)[0];
    let gnd = s.project().unwrap().net_registry.records[0].id;
    import(&mut s, json!({ "layer": top, "net": gnd, "format": "dxf", "text": dxf_text(&[ANTENNA], Some("4")), "stroke_nm": 250_000, "origin": pt(0, 20_000_000) }))
        .unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_format(&combined), crate::persistence::ARTWORK_COPPER_BOARD_FORMAT);
    let jumper_refusal = decode_documents(&relabel(&combined, crate::persistence::JUMPER_WAIVER_BOARD_FORMAT)).unwrap_err();
    assert!(jumper_refusal.contains("requires board format pcbcraft-board/102"), "{jumper_refusal}");
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    let mut check_s = Session::default();
    check_s.open_snapshot(reopened);
    let reopened_drc = check_s.check_design(&json!({})).unwrap();
    assert_eq!(reopened_drc["waived"][0]["finding"], finding);

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), with_jumper);
}

/// A board with an outline-tied plane (format 101) and imported DXF copper artwork upgrades cleanly
/// to format 102, round-trips preserving and validating both features, refuses format 101 while
/// artwork is present, and steps back down to format 101 when the artwork is undone.
#[test]
fn outline_tied_plane_and_imported_artwork_work_together() {
    let (mut s, top, net) = assigned_board();
    let bottom = copper_layers(&s)[1];
    let (board, setup) = (view(&s).target.board, view(&s).setup().unwrap().clone());
    run(
        &mut s,
        crate::SET_BOARD_SETUP,
        json!({ "board": board, "setup": setup, "reference_intent": { "plane_defaults": [{ "layer": bottom, "net": net }] } }),
    )
    .unwrap();
    let mut plane_args = json!({
        "board": board,
        "layer": bottom,
        "options": crate::board::zones::Options::default(),
        "pullback_nm": 500_000,
        "tie_to_outline": true,
    });
    let preview = run(&mut s, crate::board::plane_zone::PREVIEW_PLANE_ZONE, plane_args.clone()).unwrap();
    plane_args["acceptance"] = preview["acceptance"].clone();
    run(&mut s, crate::board::plane_zone::APPLY_PLANE_ZONE, plane_args).unwrap();
    let with_tied = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_format(&with_tied), crate::persistence::TIED_PLANE_BOARD_FORMAT);

    import(&mut s, json!({ "layer": top, "net": net, "format": "dxf", "text": dxf_text(&[ANTENNA], Some("4")), "stroke_nm": 250_000, "origin": pt(0, 20_000_000) }))
        .unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_format(&combined), crate::persistence::ARTWORK_COPPER_BOARD_FORMAT);
    let tied_refusal = decode_documents(&relabel(&combined, crate::persistence::TIED_PLANE_BOARD_FORMAT)).unwrap_err();
    assert!(tied_refusal.contains("requires board format pcbcraft-board/102"), "{tied_refusal}");
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(reopened.board.zones.iter().filter(|zone| zone.outline_tie.is_some()).count(), 1);
    assert!(!reopened.board.local_nets.track_assignments().is_empty());
    assert_eq!(encode_documents(reopened).unwrap(), combined);

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), with_tied);
}

/// A through-hole pad with an omitted Bottom copper override emits two `BoardGeometry::items`
/// entries under the same `footprint:pad` name (Top land first, Bottom drill barrel second).
/// Pairwise clearance relocation must match the shared-layer Top land rather than overwriting it
/// with the Bottom barrel.
#[test]
fn clearance_marks_shared_layer_land_for_pad_with_bottom_copper_omitted() {
    use crate::board::{
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LayerFeature, PadStack, SET_PAD_PROPERTIES},
    };
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2})).unwrap();
    drc::tests::outline(&mut s);
    let definition = crate::board::definition::basic_components("header-1x02-254").unwrap();
    run(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0})).unwrap();
    let (comp, pins) = {
        let symbol = &s.project().unwrap().symbols[0];
        (symbol.component_id(), symbol.pins())
    };
    for (name, pin) in ["NET_A", "NET_B"].iter().zip(&pins) {
        run(&mut s, crate::net_labels::ADD, json!({"name":name,"style":"global","x_nm":pin.x_nm,"y_nm":pin.y_nm})).unwrap();
    }
    run(
        &mut s,
        crate::ASSIGN_FOOTPRINT,
        json!({"component":comp,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
    )
    .unwrap();
    run(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":comp,"x_nm":10 * MM,"y_nm":10 * MM})).unwrap();
    run(&mut s, crate::board::update::INITIALIZE_BASELINE, json!({})).unwrap();

    let footprint = view(&s).footprints().next().unwrap().id;
    let pad1_center = view(&s).footprint(&footprint).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
    let mut properties = view(&s).pad_properties(&footprint, "1").unwrap().effective.clone();
    properties.width_nm = 2 * MM;
    properties.height_nm = 2 * MM;
    properties.shape = PadShape::Circle;
    properties.drill_nm = Some(500_000);
    properties.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":"1","properties":properties})).unwrap();

    let top = copper_layers(&s)[0];
    let target = view(&s).net_class_target_for_copper(&format!("{footprint}:2")).unwrap().unwrap();
    let (next, net_b) = s.project().unwrap().with_promoted_net(&target).unwrap();
    s.change(next).unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();

    // Pad 1 Top land radius is 1.000 mm (left edge at x = center - 1.000 mm).
    // Place a 0.250 mm wide Top DXF LINE ending at x = center - 1.225 mm (right edge at center - 1.100 mm).
    // Actual Top gap is 0.100 mm with midpoint at x = center - 1.050 mm (below the 0.200 mm rule).
    let text = dxf_text(&[&[(0, "LINE"), (10, "-5"), (20, "0"), (11, "-1.225"), (21, "0")]], Some("4"));
    let mut params = json!({"format":"dxf","layer":top,"net":net_b,"text":text,"stroke_nm":250_000,"origin":pad1_center,"dry_run":true});
    let preview = import(&mut s, params.clone()).unwrap();
    let issue = &preview["artwork_import"]["conflicts"][0];
    assert_eq!(issue["kind"], "clearance", "{preview}");
    let expected = pt(pad1_center.x_nm - 1_050_000, pad1_center.y_nm);
    assert_eq!(issue["at"], json!(expected), "{preview}");

    params["dry_run"] = json!(false);
    let refusal = message(import(&mut s, params).unwrap_err());
    assert!(refusal.contains(&issue["at"].to_string()), "{refusal}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}
