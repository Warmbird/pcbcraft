use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, SET_FOOTPRINT_TRANSFORM,
    board::track::tests::{copper_layers, route, routed_fixture, view},
};
use serde_json::json;
use std::collections::BTreeSet;

/// Close a Board Outline rectangle around every fixture footprint, with room to spare.
pub(crate) fn outline(s: &mut Session) {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    s.apply(
        ADD_DRAWING,
        &json!({"layer":layer,"points":[p(-5_000_000,-5_000_000),p(25_000_000,-5_000_000),p(25_000_000,35_000_000),p(-5_000_000,35_000_000)],"closed":true,"expected_revision":s.revision()}),
    )
    .unwrap();
}

fn check(s: &Session) -> Report {
    view(s).check_design(Rules::default())
}

fn count(report: &Report, kind: Kind) -> usize {
    report.counts.get(&kind).copied().unwrap_or(0)
}

/// The two pad centers of a footprint whose pads are on two different accepted nets.
fn two_net_pads(s: &Session) -> (Point, Point) {
    let f = view(s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
    (f.pads[0].center, f.pads[1].center)
}

/// An unrouted board without an outline reports the missing outline and one unconnected item
/// per airwire, and nothing else. Closing an outline clears the outline finding.
#[test]
fn an_unrouted_board_reports_outline_and_unconnected_items() {
    let mut s = routed_fixture();
    let report = check(&s);
    assert_eq!(count(&report, Kind::NoOutline), 1);
    assert_eq!(count(&report, Kind::Unconnected), view(&s).ratsnest().unwrap().lines.len());
    assert_eq!(report.total, 1 + count(&report, Kind::Unconnected), "{report:#?}");
    outline(&mut s);
    let report = check(&s);
    assert_eq!(count(&report, Kind::NoOutline), 0);
    assert_eq!(report.total, count(&report, Kind::Unconnected), "{report:#?}");
}

/// A thin track through the 0.45 mm gap between two nets' lands is 0.175 mm from each, below a
/// 0.2 mm clearance, so both pairs are reported; a 0.15 mm rule accepts it.
#[test]
fn clearance_between_different_nets_is_measured_edge_to_edge() {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    let (a, b) = two_net_pads(&s);
    let x = (a.x_nm + b.x_nm) / 2;
    s.apply(
        ADD_TRACKS,
        &json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":x,"y_nm":a.y_nm - 2_000_000},{"x_nm":x,"y_nm":a.y_nm + 2_000_000}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let report = check(&s);
    let clearance: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::Clearance).collect();
    assert_eq!(clearance.len(), 2, "{clearance:#?}");
    assert!(clearance.iter().all(|v| v.message.contains("0.175 mm")), "{clearance:#?}");
    let relaxed = view(&s).check_design(Rules { clearance_nm: 150_000, ..Rules::default() });
    assert_eq!(count(&relaxed, Kind::Clearance), 0);
    assert_eq!(count(&report, Kind::TrackWidth), 1, "0.1 mm is below the 0.15 mm minimum");
}

/// A routed connection between pads of one net is not a clearance finding, and routing it
/// removes its unconnected item.
#[test]
fn routed_same_net_copper_is_clean() {
    let mut s = routed_fixture();
    outline(&mut s);
    let before = count(&check(&s), Kind::Unconnected);
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let front = copper_layers(&s)[0];
    let (a, b) = (line.from.position, line.to.position);
    let y = a.y_nm.max(b.y_nm) + 2_000_000;
    route(&mut s, front, &[a, Point { x_nm: a.x_nm, y_nm: y }, Point { x_nm: b.x_nm, y_nm: y }, b]).unwrap();
    let report = check(&s);
    assert_eq!(count(&report, Kind::Unconnected), before - 1);
    assert_eq!(count(&report, Kind::Clearance), 0, "{report:#?}");
}

/// Copper outside the outline or within the edge clearance is reported, and a via whose ring
/// is thinner than the minimum is reported.
#[test]
fn outline_edge_and_annular_ring_findings() {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    route(&mut s, front, &[Point { x_nm: 30_000_000, y_nm: 0 }, Point { x_nm: 32_000_000, y_nm: 0 }]).unwrap();
    route(&mut s, front, &[Point { x_nm: 0, y_nm: -4_900_000 }, Point { x_nm: 2_000_000, y_nm: -4_900_000 }]).unwrap();
    s.apply(
        ADD_VIA,
        &json!({"at":{"x_nm":10_000_000,"y_nm":25_000_000},"via_diameter_nm":400_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    let report = check(&s);
    assert_eq!(count(&report, Kind::OutsideBoard), 1, "{report:#?}");
    assert_eq!(count(&report, Kind::EdgeClearance), 1, "{report:#?}");
    assert_eq!(count(&report, Kind::AnnularRing), 1, "{report:#?}");
    let ring = report.violations.iter().find(|v| v.kind == Kind::AnnularRing).unwrap();
    assert_eq!(ring.at, Point { x_nm: 10_000_000, y_nm: 25_000_000 });
}

/// Moving one footprint onto another overlaps their courtyards.
#[test]
fn overlapping_courtyards_are_reported() {
    let mut s = routed_fixture();
    outline(&mut s);
    let (moved, onto) = {
        let footprints: Vec<_> = view(&s).footprints().map(|f| (f.id.clone(), f.position, f.rotation)).collect();
        (footprints[0].clone(), footprints[1].1)
    };
    assert_eq!(count(&check(&s), Kind::CourtyardOverlap), 0);
    s.apply(
        SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":moved.0,"x_nm":onto.x_nm + 300_000,"y_nm":onto.y_nm,"rotation":moved.2,"expected_revision":s.revision()}),
    )
    .unwrap();
    let report = check(&s);
    assert_eq!(count(&report, Kind::CourtyardOverlap), 1, "{report:#?}");
}

/// The command edits nothing, returns its report through execute, and validates its rules.
#[test]
fn check_design_command_reports_without_editing() {
    let mut s = routed_fixture();
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let result = s.execute(CHECK_DESIGN, &json!({"clearance_nm":250_000})).unwrap();
    assert_eq!(result["revision"], revision);
    assert_eq!(result["design_check"]["rules"]["clearance_nm"], 250_000);
    assert_eq!(result["design_check"]["counts"]["no_outline"], 1);
    assert_eq!(s.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert!(s.execute(CHECK_DESIGN, &json!({"clearance_nm":-1})).is_err());
    assert!(s.execute(CHECK_DESIGN, &json!({"board":uuid::Uuid::from_u128(9)})).is_err());
}

/// Add a closed square Board Outline drawing with its lower corner at (`x`, `y`) mm and return
/// the new UUID, even when an existing drawing has the same points.
pub(crate) fn outline_square(s: &mut Session, x_mm: i64, y_mm: i64, side_mm: i64) -> Uuid {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let (x, y, side) = (x_mm * 1_000_000, y_mm * 1_000_000, side_mm * 1_000_000);
    let points = [(x, y), (x + side, y), (x + side, y + side), (x, y + side)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    let existing: BTreeSet<_> = view(s).drawings().into_iter().map(|drawing| drawing.id).collect();
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"expected_revision":s.revision()})).unwrap();
    view(s).drawings().into_iter().find(|drawing| !existing.contains(&drawing.id)).unwrap().id
}

/// The routed fixture inside a 40 mm square board with a closed 10 mm square cut-out from
/// (5, 15) mm to (15, 25) mm, clear of every footprint. Returns the cut-out drawing.
fn cut_out_board() -> (Session, Uuid) {
    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    let cut_out = outline_square(&mut s, 5, 15, 10);
    (s, cut_out)
}

/// Add one front-copper track between two points in millimetres and return its UUID.
fn track_mm(s: &mut Session, from: (f64, f64), to: (f64, f64)) -> String {
    let front = copper_layers(s)[0];
    let at = |(x, y): (f64, f64)| Point { x_nm: (x * 1e6) as i64, y_nm: (y * 1e6) as i64 };
    route(s, front, &[at(from), at(to)]).unwrap();
    view(s).tracks().iter().find(|track| track.start == at(from)).unwrap().id.to_string()
}

/// The outline findings about one copper item.
fn outline_findings<'a>(report: &'a Report, item: &str) -> Vec<&'a Violation> {
    report.violations.iter().filter(|v| matches!(v.kind, Kind::OutsideBoard | Kind::EdgeClearance) && v.items[0] == item).collect()
}

/// A closed contour inside the board outline is a cut-out: copper fully inside it is off the
/// board and the finding names the cut-out drawing, while the same track on solid board is clean.
#[test]
fn copper_inside_a_cut_out_is_outside_the_board() {
    let (mut s, cut_out) = cut_out_board();
    let inside = track_mm(&mut s, (8., 20.), (12., 20.));
    let report = check(&s);
    let found = outline_findings(&report, &inside);
    assert_eq!(found.len(), 1, "{report:#?}");
    assert_eq!(found[0].kind, Kind::OutsideBoard);
    assert_eq!(found[0].message, "Copper lies inside a board cut-out");
    assert_eq!(found[0].items, vec![inside.clone(), cut_out.to_string()]);
    assert_eq!(count(&report, Kind::OutsideBoard), 1, "{report:#?}");

    let (mut s, _) = cut_out_board();
    let solid = track_mm(&mut s, (8., 30.), (12., 30.));
    let report = check(&s);
    assert!(outline_findings(&report, &solid).is_empty(), "{report:#?}");
    assert_eq!(count(&report, Kind::OutsideBoard) + count(&report, Kind::EdgeClearance), 0, "{report:#?}");
}

/// Copper that starts on the board and ends in the cut-out is off the board, as copper leaving
/// the outer edge is; copper with both ends on the board that crosses the cut-out still crosses
/// the outline; copper beside the cut-out keeps the ordinary edge clearance to it.
#[test]
fn copper_at_a_cut_out_edge_keeps_the_edge_findings() {
    let (mut s, cut_out) = cut_out_board();
    let entering = track_mm(&mut s, (3., 20.), (8., 20.));
    let across = track_mm(&mut s, (3., 24.), (17., 24.));
    let near = track_mm(&mut s, (16., 17.), (16., 23.));
    let report = check(&s);
    let entering = outline_findings(&report, &entering);
    assert_eq!(entering.len(), 1, "{report:#?}");
    assert_eq!((entering[0].kind, entering[0].items[1].as_str()), (Kind::OutsideBoard, cut_out.to_string().as_str()));
    let across = outline_findings(&report, &across);
    assert_eq!(across.len(), 1, "{report:#?}");
    assert_eq!((across[0].kind, across[0].message.as_str()), (Kind::EdgeClearance, "Copper crosses the Board Outline"));
    assert!(outline_findings(&report, &near).is_empty(), "1 mm from the cut-out clears the 0.3 mm rule: {report:#?}");
    let strict = view(&s).check_design(Rules { edge_clearance_nm: 1_000_000, ..Rules::default() });
    let near = outline_findings(&strict, &near);
    assert_eq!(near.len(), 1, "{strict:#?}");
    assert_eq!(near[0].kind, Kind::EdgeClearance);
}

/// Copper that starts inside a cut-out and crosses both the cut-out boundary and the outer
/// outline still names the cut-out drawing, even when the outer outline has a lower UUID.
/// Copper outside every closed contour keeps the existing outer-outline result.
#[test]
fn copper_crossing_cut_out_and_outer_outline_names_cut_out_even_with_lower_outer_uuid() {
    let mut s = routed_fixture();
    let outer_orig = outline_square(&mut s, -5, -5, 40);
    let cut_out_orig = outline_square(&mut s, 5, 15, 10);
    let crossing = track_mm(&mut s, (10., 20.), (-10., 20.));
    let outside = track_mm(&mut s, (-15., 20.), (-12., 20.));

    let outer_id = Uuid::from_u128(1);
    let cut_out_id = Uuid::from_u128(2);
    assert!(outer_id < cut_out_id);
    let mut project = (*s.snapshot().unwrap()).clone();
    for drawing in &mut std::sync::Arc::make_mut(&mut project.board).drawings.as_mut().unwrap().items {
        if drawing.id == outer_orig {
            drawing.id = outer_id;
        } else if drawing.id == cut_out_orig {
            drawing.id = cut_out_id;
        }
    }
    let board_view = project.board_view(project.board_target().unwrap()).unwrap();
    let report = board_view.check_design(Rules::default());
    let found = outline_findings(&report, &crossing);
    assert_eq!(found.len(), 1, "{report:#?}");
    assert_eq!(found[0].kind, Kind::OutsideBoard);
    assert_eq!(found[0].message, "Copper lies inside a board cut-out");
    assert_eq!(found[0].items, vec![crossing, cut_out_id.to_string()]);

    let far = outline_findings(&report, &outside);
    assert_eq!(far.len(), 1, "{report:#?}");
    assert_eq!(far[0].kind, Kind::OutsideBoard);
    assert_eq!(far[0].message, "Copper lies outside the Board Outline");
    assert_eq!(far[0].items, vec![outside]);
    let outline = board_view.outline_edges();
    let far_contour = Contour::capsule(Point { x_nm: -15_000_000, y_nm: 20_000_000 }, Point { x_nm: -12_000_000, y_nm: 20_000_000 }, 125_000.);
    assert_eq!(outline.blocking_edge(&far_contour, true).map(|(id, _, _)| id), Some(outer_id));
}

/// A contour nested inside the cut-out is board again. Copper on that island is legal; copper
/// in the cut-out next to the island is still off the board and names the cut-out, not the
/// nearer island.
#[test]
fn an_island_inside_a_cut_out_is_board_again() {
    let (mut s, cut_out) = cut_out_board();
    let island = outline_square(&mut s, 8, 18, 4);
    let on_island = track_mm(&mut s, (9.5, 20.), (10.5, 20.));
    let beside = track_mm(&mut s, (12.6, 19.), (12.6, 21.));
    let report = check(&s);
    assert!(outline_findings(&report, &on_island).is_empty(), "{report:#?}");
    let beside = outline_findings(&report, &beside);
    assert_eq!(beside.len(), 1, "{report:#?}");
    assert_eq!(beside[0].kind, Kind::OutsideBoard);
    assert_eq!(beside[0].items[1], cut_out.to_string());
    assert_ne!(beside[0].items[1], island.to_string());
}

/// Closed outlines that overlap are one board, not a board with a cut-out: an L-shaped board
/// drawn as two overlapping squares keeps copper in their shared area and in each arm legal.
#[test]
fn overlapping_outlines_form_one_board_without_cut_outs() {
    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    outline_square(&mut s, 25, -5, 20);
    let shared = track_mm(&mut s, (28., 10.), (32., 10.));
    let arm = track_mm(&mut s, (38., 2.), (42., 2.));
    let outside = track_mm(&mut s, (38., 25.), (42., 25.));
    let report = check(&s);
    assert!(outline_findings(&report, &shared).is_empty(), "{report:#?}");
    assert!(outline_findings(&report, &arm).is_empty(), "{report:#?}");
    let outside = outline_findings(&report, &outside);
    assert_eq!(outside.len(), 1, "{report:#?}");
    assert_eq!(outside[0].message, "Copper lies outside the Board Outline");
    assert_eq!(outside[0].items.len(), 1);
    assert_eq!(count(&report, Kind::OutsideBoard), 1, "{report:#?}");
}

/// A Board Outline drawn twice in the same place is still one board: copper on it stays legal,
/// and a contour touching another is not a cut-out either.
#[test]
fn duplicated_or_touching_outlines_make_no_cut_out() {
    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    outline_square(&mut s, -5, -5, 40);
    let solid = track_mm(&mut s, (8., 30.), (12., 30.));
    let report = check(&s);
    assert!(outline_findings(&report, &solid).is_empty(), "{report:#?}");
    assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");

    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    outline_square(&mut s, -5, 15, 10);
    let inside = track_mm(&mut s, (-1., 20.), (1., 20.));
    let report = check(&s);
    assert!(outline_findings(&report, &inside).is_empty(), "{report:#?}");
    assert_eq!(count(&report, Kind::OutsideBoard), 0, "{report:#?}");
}

/// A single closed outline keeps its existing wording, and the resumable check reports exactly
/// what the direct check reports for cut-outs and islands at every batch size.
#[test]
fn cut_out_findings_agree_between_direct_and_resumable_checks() {
    let mut s = routed_fixture();
    outline(&mut s);
    let outside = track_mm(&mut s, (30., 0.), (32., 0.));
    let report = check(&s);
    assert_eq!(outline_findings(&report, &outside)[0].message, "Copper lies outside the Board Outline");
    assert_eq!(outline_findings(&report, &outside)[0].items, vec![outside.clone()]);

    let (mut s, _) = cut_out_board();
    outline_square(&mut s, 8, 18, 4);
    for (from, to) in [((6., 20.), (6.5, 20.)), ((9.5, 20.), (10.5, 20.)), ((3., 23.), (17., 23.)), ((30., 30.), (40., 30.))] {
        track_mm(&mut s, from, to);
    }
    let expected = s.check_design(&json!({})).unwrap();
    assert_eq!(expected["counts"]["outside_board"], 2, "{expected:#}");
    for budget in [1, 3, 256] {
        let mut job = s.design_check_job(&json!({})).unwrap();
        while !job.step(budget) {}
        assert_eq!(json!(job.take_report().unwrap()), expected, "budget={budget}");
    }
}

/// A disjoint cut-out stays off the board even when other Board Outlines overlap each other
/// elsewhere on the board: copper inside the cut-out still reports `outside_board` naming the
/// cut-out drawing, while the overlapping pair is reported explicitly as `ambiguous_outline`.
#[test]
fn cut_out_stays_off_board_when_other_outlines_overlap() {
    let mut s = routed_fixture();
    let outer = outline_square(&mut s, -5, -5, 40);
    let cut_out = outline_square(&mut s, 5, 15, 10);
    let overlap = outline_square(&mut s, 25, -5, 20);
    let inside = track_mm(&mut s, (8., 20.), (12., 20.));
    let shared = track_mm(&mut s, (28., 10.), (32., 10.));

    let report = check(&s);
    let found = outline_findings(&report, &inside);
    assert_eq!(found.len(), 1, "{report:#?}");
    assert_eq!(found[0].kind, Kind::OutsideBoard);
    assert_eq!(found[0].message, "Copper lies inside a board cut-out");
    assert_eq!(found[0].items, vec![inside, cut_out.to_string()]);
    assert!(outline_findings(&report, &shared).is_empty(), "{report:#?}");

    let ambiguous: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::AmbiguousOutline).collect();
    assert_eq!(ambiguous.len(), 1, "{report:#?}");
    let mut expected_ambiguous = vec![outer.to_string(), overlap.to_string()];
    expected_ambiguous.sort();
    assert_eq!(ambiguous[0].items, expected_ambiguous);
    assert!(!ambiguous[0].items.contains(&cut_out.to_string()));

    let expected = s.check_design(&json!({})).unwrap();
    for budget in [1, 3, 256] {
        let mut job = s.design_check_job(&json!({})).unwrap();
        while !job.step(budget) {}
        assert_eq!(json!(job.take_report().unwrap()), expected, "budget={budget}");
    }
}

/// Meeting closed Board Outlines (overlapping, duplicated or touching) report `ambiguous_outline`
/// naming the exact drawings involved, whereas disjoint nested contours report no ambiguity.
#[test]
fn ambiguous_meeting_outlines_report_ambiguity_with_drawing_ids() {
    let (mut disjoint, _) = cut_out_board();
    outline_square(&mut disjoint, 8, 18, 4);
    assert_eq!(count(&check(&disjoint), Kind::AmbiguousOutline), 0);

    for (x, y, size) in [(25, -5, 20), (-5, -5, 40), (-5, 15, 10)] {
        let mut s = routed_fixture();
        let a = outline_square(&mut s, -5, -5, 40);
        let b = outline_square(&mut s, x, y, size);
        let report = check(&s);
        let ambiguous: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::AmbiguousOutline).collect();
        assert_eq!(ambiguous.len(), 1, "({x},{y},{size}): {report:#?}");
        let mut ids = vec![a.to_string(), b.to_string()];
        ids.sort();
        assert_eq!(ambiguous[0].items, ids, "({x},{y},{size}): {report:#?}");
    }
}

/// Build a validated library footprint holding plated circular drills, a plated slot, an SMD pad
/// and non-plated circular holes, and place it on a board.
fn mixed_holes_board(setup_layers: bool) -> Session {
    use crate::{
        ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR,
        board::{
            definition::{CURRENT_FORMAT, CircularNpth, CopperBinding, FootprintDefinition, PadShape, RectPad, Source},
            slot::PlatedSlot,
        },
    };
    let library_id = "mixed-holes-lib";
    let definition = FootprintDefinition {
        format: CURRENT_FORMAT.into(),
        library: library_id.into(),
        id: "mixed-holes-test".into(),
        revision: 1,
        name: "Mixed Holes Fixture".into(),
        license: "MIT".into(),
        source: Source { kind: "test".into(), reference: "local".into(), locator: "mixed-holes".into() },
        pads: vec![
            // Pad 1: large 6.0 mm plated circular drill (PTH max-limit test).
            RectPad {
                number: "1".into(),
                center: Point { x_nm: 0, y_nm: 0 },
                width_nm: 7_000_000,
                height_nm: 7_000_000,
                rotation: 0,
                shape: PadShape::Circle,
                corner_radius_nm: 0,
                copper: CopperBinding::AllCopper,
                drill_nm: Some(6_000_000),
                plated_slot: None,
            },
            // Pad 2: 0.3 mm plated circular drill (PTH min-limit and boundary test).
            RectPad {
                number: "2".into(),
                center: Point { x_nm: 10_000_000, y_nm: 0 },
                width_nm: 1_000_000,
                height_nm: 1_000_000,
                rotation: 0,
                shape: PadShape::Circle,
                corner_radius_nm: 0,
                copper: CopperBinding::AllCopper,
                drill_nm: Some(300_000),
                plated_slot: None,
            },
            // Pad 3: 0.5 mm x 1.5 mm plated slot (measured by width 0.5 mm, not length 1.5 mm).
            RectPad {
                number: "3".into(),
                center: Point { x_nm: 0, y_nm: 10_000_000 },
                width_nm: 2_200_000,
                height_nm: 1_200_000,
                rotation: 0,
                shape: PadShape::Oval,
                corner_radius_nm: 0,
                copper: CopperBinding::AllCopper,
                drill_nm: None,
                plated_slot: Some(PlatedSlot::new(500_000, 1_500_000, 0).unwrap()),
            },
            // Pad 4: SMD pad with no drill or slot — must never trigger drill range findings.
            RectPad {
                number: "4".into(),
                center: Point { x_nm: 10_000_000, y_nm: 10_000_000 },
                width_nm: 1_200_000,
                height_nm: 800_000,
                rotation: 0,
                shape: PadShape::Rectangle,
                corner_radius_nm: 0,
                copper: CopperBinding::ComponentSide,
                drill_nm: None,
                plated_slot: None,
            },
        ],
        non_plated_holes: vec![
            CircularNpth { center: Point { x_nm: 5_000_000, y_nm: 5_000_000 }, diameter_nm: 400_000 },
            CircularNpth { center: Point { x_nm: 5_000_000, y_nm: 15_000_000 }, diameter_nm: 200_000 },
            CircularNpth { center: Point { x_nm: 15_000_000, y_nm: 5_000_000 }, diameter_nm: 8_000_000 },
        ],
        graphics: Vec::new(),
        artwork: Vec::new(),
        silkscreen: Vec::new(),
        reference: None,
        reference_offset: None,
        orientation: None,
    };
    let manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":library_id,"name":"Mixed Holes Lib","license":"MIT"});
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"mixed-holes-test","documents":{
            "library.json":manifest.to_string(),
            "footprints/mixed.json":serde_json::to_string(&definition).unwrap(),
        }}),
    )
    .unwrap();
    if setup_layers {
        s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    }
    s.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let component = s.project().unwrap().components().next().unwrap().id();
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":library_id,"definition":"mixed-holes-test","definition_revision":1,"mapping":{"1":["1","3","4"],"2":"2"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":2_000_000,"y_nm":3_000_000,"expected_revision":s.revision()})).unwrap();
    s
}

/// Piece done test and per-hole-kind drill range enforcement:
/// - 0.4 mm NPTH under 0.5 mm min and 0.12 mm via under 0.15 mm min each produce 1 finding (no duplicate via finding).
/// - 0.2 mm NPTH < 0.3 mm min, 6 mm PTH > 5 mm max, plated slot measured by width (not length), NPTH max.
/// - Exact min/max boundary equality passes; SMD pads are never flagged; check is read-only.
/// - Direct check and incremental CheckJob agree across budgets; rotated/bottom transforms and unconfigured stackup work.
#[test]
fn per_hole_kind_drill_size_ranges_done_test_boundaries_and_parity() {
    use crate::{SET_RULES, board::rules::set_rules_params, persistence::encode_documents};
    let mut s = mixed_holes_board(true);
    let board = s.project().unwrap().board_target().unwrap().board;
    let fp = view(&s).footprints().next().unwrap().id.clone();
    // Add a 0.12 mm drill via (0.4 mm diameter => 0.14 mm annular ring >= 0.1 mm default).
    s.apply(
        ADD_VIA,
        &json!({"board":board,"at":{"x_nm":18_000_000,"y_nm":18_000_000},"via_diameter_nm":400_000,"via_drill_nm":120_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    let via_id = s.project().unwrap().board.vias[0].id.to_string();

    // Default rules pass every supported hole size without findings.
    let default_report = check(&s);
    for kind in [Kind::ViaDrill, Kind::PlatedDrill, Kind::PlatedSlotWidth, Kind::NonPlatedDrill] {
        assert_eq!(count(&default_report, kind), 0, "unexpected {kind:?} on default rules");
    }

    // Done test: 0.4 mm NPTH under 0.5 mm min and 0.12 mm via under 0.15 mm min each give 1 finding
    // (on a board with 0.4 mm and 0.2 mm NPTH we check both exact NPTH findings, and separately a
    // single 0.4 mm NPTH case via request override 0.3 mm vs 0.5 mm).
    let before_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let before_rev = s.revision();
    let report = s
        .check_design(&json!({
            "board": board,
            "min_via_drill_nm": 150_000,
            "min_non_plated_drill_nm": 500_000,
        }))
        .unwrap();
    // Read-only: revision and persisted bytes are untouched.
    assert_eq!(s.revision(), before_rev);
    assert_eq!(before_docs, encode_documents(s.snapshot().unwrap()).unwrap());
    // Exactly 1 ViaDrill finding (reused existing check, no duplicate) and 2 NPTH findings (0.4 mm and 0.2 mm).
    assert_eq!(report["counts"]["via_drill"], 1);
    assert_eq!(report["counts"]["non_plated_drill"], 2);
    let violations = report["violations"].as_array().unwrap();
    let via_finding = violations.iter().find(|v| v["kind"] == "via_drill").unwrap();
    assert_eq!(via_finding["items"], json!([via_id]));
    assert_eq!(via_finding["at"], json!({"x_nm": 18_000_000, "y_nm": 18_000_000}));
    let npth_1 = violations.iter().find(|v| v["items"] == json!([format!("{fp}:npth:1")])).unwrap();
    assert_eq!(npth_1["kind"], "non_plated_drill");
    assert_eq!(npth_1["at"], json!({"x_nm": 7_000_000, "y_nm": 8_000_000}));
    assert!(
        npth_1["message"].as_str().unwrap().contains("0.400 mm") && npth_1["message"].as_str().unwrap().contains("0.500 mm minimum"),
        "{}",
        npth_1["message"]
    );

    // Issue #1279: 0.2 mm NPTH < 0.3 mm min (0.4 mm NPTH passes!), 6 mm PTH > 5 mm max,
    // plated slot checked by width (0.5 mm) not length (1.5 mm), NPTH max 6 mm flags 8 mm NPTH.
    let authored = Rules {
        min_via_drill_nm: 150_000,
        min_plated_drill_nm: 300_000,
        max_plated_drill_nm: 5_000_000,
        min_plated_slot_width_nm: 500_000,
        max_plated_slot_width_nm: 1_000_000,
        min_non_plated_drill_nm: 300_000,
        max_non_plated_drill_nm: 6_000_000,
        ..Rules::default()
    };
    s.apply(SET_RULES, &set_rules_params(board, s.revision(), Some(authored))).unwrap();
    let report = view(&s).check_design(authored);
    // Pad 2 (0.3 mm == min) passes; Pad 1 (6.0 mm > 5.0 mm max) fails -> 1 PlatedDrill.
    assert_eq!(count(&report, Kind::PlatedDrill), 1, "{report:#?}");
    let pth = report.violations.iter().find(|v| v.kind == Kind::PlatedDrill).unwrap();
    assert_eq!(pth.items, vec![format!("{fp}:1")]);
    assert_eq!(pth.at, Point { x_nm: 2_000_000, y_nm: 3_000_000 });
    assert!(pth.message.contains("6.000 mm") && pth.message.contains("5.000 mm maximum"), "{}", pth.message);
    // Pad 3 slot (0.5 mm width == min, <= 1.0 mm max even though length is 1.5 mm) passes -> 0 PlatedSlotWidth.
    assert_eq!(count(&report, Kind::PlatedSlotWidth), 0, "{report:#?}");
    // NPTH 1 (0.4 mm inside 0.3..6 mm) passes; NPTH 2 (0.2 mm < 0.3 mm) and NPTH 3 (8 mm > 6 mm) fail -> 2 NonPlatedDrill.
    assert_eq!(count(&report, Kind::NonPlatedDrill), 2, "{report:#?}");
    let npth_low = report.violations.iter().find(|v| v.items == vec![format!("{fp}:npth:2")]).unwrap();
    assert_eq!(npth_low.kind, Kind::NonPlatedDrill);
    assert!(npth_low.message.contains("0.200 mm") && npth_low.message.contains("0.300 mm minimum"), "{}", npth_low.message);
    let npth_high = report.violations.iter().find(|v| v.items == vec![format!("{fp}:npth:3")]).unwrap();
    assert_eq!(npth_high.kind, Kind::NonPlatedDrill);
    assert!(npth_high.message.contains("8.000 mm") && npth_high.message.contains("6.000 mm maximum"), "{}", npth_high.message);
    // SMD pad 4 is never flagged.
    let smd_key = format!("{fp}:4");
    assert!(report.violations.iter().all(|v| !v.items.iter().any(|i| i == &smd_key)));

    // Plated slot below minimum (0.5 mm < 0.6 mm min).
    let slot_small = s.check_design(&json!({"board": board, "min_plated_slot_width_nm": 600_000})).unwrap();
    assert_eq!(slot_small["counts"]["plated_slot_width"], 1);
    let slot_v = slot_small["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "plated_slot_width").unwrap();
    assert_eq!(slot_v["items"], json!([format!("{fp}:3")]));
    assert!(
        slot_v["message"].as_str().unwrap().contains("0.500 mm") && slot_v["message"].as_str().unwrap().contains("0.600 mm minimum"),
        "{}",
        slot_v["message"]
    );

    // Exact boundary equality passes for every hole kind.
    let exact = Rules {
        min_via_drill_nm: 120_000,
        max_via_drill_nm: 120_000,
        preferred_via_drill_nm: 120_000,
        min_plated_drill_nm: 300_000,
        max_plated_drill_nm: 6_000_000,
        min_plated_slot_width_nm: 500_000,
        max_plated_slot_width_nm: 500_000,
        min_non_plated_drill_nm: 200_000,
        max_non_plated_drill_nm: 8_000_000,
        ..Rules::default()
    };
    s.apply(SET_RULES, &set_rules_params(board, s.revision(), Some(exact))).unwrap();
    let clean = view(&s).check_design(exact);
    for kind in [Kind::ViaDrill, Kind::PlatedDrill, Kind::PlatedSlotWidth, Kind::NonPlatedDrill] {
        assert_eq!(count(&clean, kind), 0, "boundary equality failed for {kind:?}: {clean:#?}");
    }

    // Reset board rules to defaults before testing slot max (0.5 mm > 0.4 mm max) + direct/CheckJob parity.
    s.apply(SET_RULES, &set_rules_params(board, s.revision(), None)).unwrap();
    let over_slot = s.check_design(&json!({"board": board, "max_plated_slot_width_nm": 400_000})).unwrap();
    assert_eq!(over_slot["counts"]["plated_slot_width"], 1);
    for budget in [1, 3, 256] {
        let mut job = s.design_check_job(&json!({"board": board, "max_plated_slot_width_nm": 400_000})).unwrap();
        while !job.step(budget) {}
        assert_eq!(json!(job.take_report().unwrap()), over_slot, "budget={budget}");
    }

    // Rotated 90° and back-mirrored footprint reports transformed board coordinates.
    s.apply(
        SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":fp,"x_nm":2_000_000,"y_nm":3_000_000,"rotation":90,"side":"back","expected_revision":s.revision()}),
    )
    .unwrap();
    let rotated = s.check_design(&json!({"board": board, "min_non_plated_drill_nm": 500_000})).unwrap();
    let expected_npth_pos = view(&s).footprints().next().unwrap().non_plated_holes[0].center;
    let rotated_npth = rotated["violations"].as_array().unwrap().iter().find(|v| v["items"] == json!([format!("{fp}:npth:1")])).unwrap();
    assert_eq!(rotated_npth["at"], json!(expected_npth_pos));

    // Unconfigured stackup board still checks PTH, plated slot, and NPTH drill sizes.
    let unconfigured = mixed_holes_board(false);
    let u_board = unconfigured.project().unwrap().board_target().unwrap().board;
    let u_report = unconfigured
        .check_design(&json!({
            "board": u_board,
            "max_plated_drill_nm": 5_000_000,
            "min_plated_slot_width_nm": 600_000,
            "min_non_plated_drill_nm": 500_000,
        }))
        .unwrap();
    assert_eq!(u_report["counts"]["plated_drill"], 1);
    assert_eq!(u_report["counts"]["plated_slot_width"], 1);
    assert_eq!(u_report["counts"]["non_plated_drill"], 2);
}

/// Net-class plated drill and plated slot width limits tighten per net without altering other
/// nets, and contradictory net-class plated drill limits report `NetClassConflict` on drilled pads.
#[test]
fn net_class_plated_drill_and_slot_limits_and_conflicts() {
    use crate::{
        net_classes,
        nets::{self, Anchor, AnchorKind, ClassTarget},
    };
    let mut s = mixed_holes_board(true);
    let board = s.project().unwrap().board_target().unwrap().board;
    let fp = view(&s).footprints().next().unwrap().id.clone();
    let pin = s.project().unwrap().symbols()[0].pins()[1]; // mapped to pad "2" (0.3 mm PTH)
    let p0 = s.project().unwrap().symbols()[0].pins()[0]; // mapped to pads "1", "3" (slot), "4" (SMD)
    s.apply(crate::net_labels::ADD, &json!({"name":"PWR","style":"global","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    s.apply(crate::net_labels::ADD, &json!({"name":"SHIELD","style":"global","x_nm":p0.x_nm,"y_nm":p0.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    let project = s.project().unwrap();
    let component = *project.components.keys().next().unwrap();
    let anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: Uuid::nil(),
        object: component,
        terminal: "2".into(),
    };
    s.apply(net_classes::CREATE, &json!({"name":"PowerDrills","rules":{"min_plated_drill_nm":500_000},"expected_revision":s.revision()})).unwrap();
    let high = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "PowerDrills").unwrap().id;
    s.apply(nets::SET_CLASSES, &json!({"target":ClassTarget::Derived{anchor:anchor.clone()},"classes":[high],"expected_revision":s.revision()}))
        .unwrap();
    let report = s.check_design(&json!({"board": board})).unwrap();
    // Pad 2 (0.3 mm) is on PWR -> flagged by net class 0.5 mm min; Pad 1 (6 mm) passes.
    assert_eq!(report["counts"]["plated_drill"], 1, "{report:#}");
    let finding = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "plated_drill").unwrap();
    assert_eq!(finding["items"], json!([format!("{fp}:2")]));
    assert!(
        finding["message"].as_str().unwrap().contains("0.300 mm") && finding["message"].as_str().unwrap().contains("0.500 mm minimum"),
        "{}",
        finding["message"]
    );

    // Add a second class capping max_plated_drill_nm at 0.4 mm -> conflict (min 0.5 > max 0.4) on Pad 2.
    s.apply(net_classes::CREATE, &json!({"name":"SmallDrills","rules":{"max_plated_drill_nm":400_000},"expected_revision":s.revision()})).unwrap();
    let low = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "SmallDrills").unwrap().id;
    s.apply(nets::SET_CLASSES, &json!({"target":ClassTarget::Derived{anchor},"classes":[high, low],"expected_revision":s.revision()})).unwrap();
    let conflict_report = s.check_design(&json!({"board": board})).unwrap();
    assert_eq!(conflict_report["counts"]["net_class_conflict"], 1, "{conflict_report:#}");
    let conflict = conflict_report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "net_class_conflict").unwrap();
    assert_eq!(conflict["items"], json!([format!("{fp}:2")]));

    // Plated slot width limit via net class on terminal "1" flags only pad "3" (plated slot), not pad "1" (PTH) or pad "4" (SMD).
    let slot_anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: s.project().unwrap().id,
        scope: s.project().unwrap().net_scope(),
        occurrence: Uuid::nil(),
        object: component,
        terminal: "1".into(),
    };
    s.apply(net_classes::CREATE, &json!({"name":"SlotLimits","rules":{"min_plated_slot_width_nm":600_000},"expected_revision":s.revision()}))
        .unwrap();
    let slot_class = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "SlotLimits").unwrap().id;
    s.apply(nets::SET_CLASSES, &json!({"target":ClassTarget::Derived{anchor:slot_anchor},"classes":[slot_class],"expected_revision":s.revision()}))
        .unwrap();
    let slot_report = s.check_design(&json!({"board": board})).unwrap();
    assert_eq!(slot_report["counts"]["plated_slot_width"], 1, "{slot_report:#}");
    let slot_finding = slot_report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "plated_slot_width").unwrap();
    assert_eq!(slot_finding["items"], json!([format!("{fp}:3")]));
}
