//! Surface paths on command-built boards, plus the geometric core on exact shapes.
use super::*;
use crate::{
    ADD_DRAWING, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR,
    board::{
        arc::{Direction, geometry::ArcGeometry},
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
        track::{
            ADD_TRACKS,
            tests::{copper_layers, route, view},
        },
        update::INITIALIZE_BASELINE,
    },
    creepage::{MEASURE_SURFACE_PATHS, SET_REQUIREMENT},
    net_classes,
    nets::{Anchor, AnchorKind, ClassTarget, SET_CLASSES},
    persistence::encode_documents,
};
use std::sync::Arc;

const MM: f64 = 1_000_000.0;

/// A horizontal track capsule between two x positions in millimetres at height `y` mm.
fn track(x0: f64, x1: f64, y: f64, width_mm: f64) -> Atom {
    Atom::segment((x0 * MM, y * MM), (x1 * MM, y * MM), width_mm * MM / 2.0)
}

/// A closed straight-edged surface from corners in millimetres.
fn surface(corners: &[(f64, f64)]) -> Surface {
    Surface::new(corners.iter().map(|&(x, y)| (x * MM, y * MM)).collect()).unwrap()
}

fn budget() -> Budget {
    Budget::new(STEP_BUDGET)
}

/// A rectangle with a 1 mm notch from its top edge between x = 11 and 12 mm, `depth` mm deep.
fn notched(depth: f64) -> Surface {
    surface(&[(0.0, 0.0), (11.0, 0.0), (11.0, depth), (12.0, depth), (12.0, 0.0), (40.0, 0.0), (40.0, 20.0), (0.0, 20.0)])
}

/// Two groups 3 mm apart on an open board are measured straight across.
#[test]
fn direct_gap_between_two_groups_is_the_copper_gap() {
    let board = surface(&[(0.0, 0.0), (40.0, 0.0), (40.0, 20.0), (0.0, 20.0)]);
    let mains = [track(2.0, 10.0, 10.0, 0.25), track(2.0, 2.0, 10.0, 1.0)];
    let selv = [track(13.25, 30.0, 10.0, 0.25)];
    let measured = measure(&board, &mains, &selv, &mut budget()).unwrap().unwrap();
    assert_eq!(measured.route, Route::Direct);
    assert!((measured.distance_nm - 3_000_000.0).abs() < 1e-6, "{measured:?}");
    let swapped = measure(&board, &selv, &mains, &mut budget()).unwrap().unwrap();
    assert_eq!(swapped, measured, "the order of the groups does not matter");
}

#[test]
fn segment_witnesses_cover_shallow_crossings_and_degenerate_cores() {
    let a = (0.25, 0.5);
    let b = (200_000_000.25, 0.5);
    let crossing = (100_000_000.25, 0.5);
    assert_eq!(closest_points(a, b, (0.25, 0.0), (200_000_000.25, 1.0)), (0.0, crossing, crossing));
    let point = (crossing.0, 3.75);
    assert_eq!(closest_points(a, b, point, point), (3.25, crossing, point));
    assert_eq!(closest_points(point, point, b, a), (3.25, point, crossing));
    assert_eq!(closest_points(point, point, crossing, crossing), (3.25, point, crossing));
    assert_eq!(closest_points(a, b, crossing, b).0, 0.0);
}

/// A notch from the top edge between the groups forces the path around its two corners.
#[test]
fn concave_board_edge_forces_a_detour_around_its_corners() {
    let mains = [track(2.0, 10.0, 10.0, 0.25)];
    let selv = [track(13.25, 30.0, 10.0, 0.25)];
    let measured = measure(&notched(12.0), &mains, &selv, &mut budget()).unwrap().unwrap();
    assert_eq!(measured.route, Route::AroundBoardEdge);
    let expected = 1_000_000f64.hypot(2_000_000.0) + 1_000_000.0 + 1_250_000f64.hypot(2_000_000.0) - 250_000.0;
    assert!((measured.distance_nm - expected).abs() < 1e-3, "{measured:?} vs {expected}");
    assert!(measured.distance_nm > 3_000_000.0);
    // A shallow notch that stops above the tracks leaves the straight path.
    let measured = measure(&notched(8.0), &mains, &selv, &mut budget()).unwrap().unwrap();
    assert_eq!(measured.route, Route::Direct);
    assert!((measured.distance_nm - 3_000_000.0).abs() < 1e-6);
}

/// Splitting the walls at the crossing cannot turn an exterior interval into board material.
#[test]
fn narrow_notch_blocks_vertex_crossings_and_short_segments() {
    let left = [track(2.0, 8.375, 5.0, 0.25)];
    let right = [track(11.625, 18.0, 5.0, 0.25)];
    for width in [50.0_f64, 150.0] {
        let x = 10.0 * MM;
        let y = 5.0 * MM;
        let expected = 1_625_000_f64.hypot(y) + width + (1_625_000.0 - width).hypot(y) - 250_000.0;
        for split in [false, true] {
            let mut points = vec![(0.0, 0.0), (x, 0.0)];
            if split {
                points.push((x, y));
            }
            points.extend([(x, 2.0 * y), (x + width, 2.0 * y)]);
            if split {
                points.push((x + width, y));
            }
            points.extend([(x + width, 0.0), (2.0 * x, 0.0), (2.0 * x, 4.0 * y), (0.0, 4.0 * y)]);
            let board = Surface::new(points).unwrap();
            for (a, b) in [(x, x + width), (x + width, x)] {
                assert!(!board.sees((a, y), (b, y), &mut budget()).unwrap());
                assert!(board.sees((a, 2.0 * y), (b, 2.0 * y), &mut budget()).unwrap());
                assert!(board.sees((a, 0.0), (a, 2.0 * y), &mut budget()).unwrap());
            }
            for (from, to) in [(&left, &right), (&right, &left)] {
                let measured = measure(&board, from, to, &mut budget()).unwrap().unwrap();
                assert_eq!(measured.route, Route::AroundBoardEdge);
                assert!((measured.distance_nm - expected).abs() < 1e-6, "{measured:?} vs {expected}");
                assert!(reported_nm(measured.distance_nm) > 10_000_000);
            }
        }
    }
}

/// The path bends at several reflex corners when one corner cannot see the other group.
#[test]
fn detour_chains_several_reflex_corners() {
    // A U-shaped board: the groups sit at the far ends of the two arms.
    let board = surface(&[(0.0, 0.0), (10.0, 0.0), (10.0, 20.0), (20.0, 20.0), (20.0, 0.0), (30.0, 0.0), (30.0, 30.0), (0.0, 30.0)]);
    let left = [Atom::segment((5.0 * MM, 2.0 * MM), (5.0 * MM, 2.0 * MM), 0.0)];
    let right = [Atom::segment((25.0 * MM, 2.0 * MM), (25.0 * MM, 2.0 * MM), 0.0)];
    let measured = measure(&board, &left, &right, &mut budget()).unwrap().unwrap();
    assert_eq!(measured.route, Route::AroundBoardEdge);
    let expected = 2.0 * (5.0 * MM).hypot(18.0 * MM) + 10.0 * MM;
    assert!((measured.distance_nm - expected).abs() < 1e-3, "{measured:?} vs {expected}");
}

/// An empty group has no path; overlapping copper is at distance zero.
#[test]
fn missing_and_touching_groups() {
    let board = surface(&[(0.0, 0.0), (40.0, 0.0), (40.0, 20.0), (0.0, 20.0)]);
    let mains = [track(2.0, 10.0, 10.0, 0.25)];
    assert_eq!(measure(&board, &mains, &[], &mut budget()).unwrap(), None);
    let touching = [track(10.0, 20.0, 10.0, 0.25)];
    assert_eq!(measure(&board, &mains, &touching, &mut budget()).unwrap().unwrap().distance_nm, 0.0);
}

/// Exceeding the step bound refuses the measurement instead of returning a partial distance.
#[test]
fn step_budget_refuses_instead_of_truncating() {
    let mains = [track(2.0, 10.0, 10.0, 0.25)];
    let selv = [track(13.25, 30.0, 10.0, 0.25)];
    let error = measure(&notched(12.0), &mains, &selv, &mut Budget::new(10)).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(_)), "{error:?}");
}

/// The first visible candidate of a full sort of every critical pair: the order the direct stage
/// keeps.
fn direct_by_full_sort(board: &Surface, group_a: &[Atom], group_b: &[Atom]) -> Option<f64> {
    let mut all = Vec::new();
    for first in group_a {
        for second in group_b {
            shape_candidates(first.shape, second.shape, |distance, from, to| {
                all.push((distance - first.radius - second.radius, from, to));
            });
        }
    }
    all.sort_by(|x, y| x.0.total_cmp(&y.0));
    all.into_iter().find(|&(gap, from, to)| gap <= 0.0 || board.sees(from, to, &mut budget()).unwrap()).map(|(gap, ..)| gap.max(0.0))
}

/// The direct stage holds at most `2 * DIRECT_BATCH` pairs at once, yet over several passes it
/// finds the same first visible pair as a full sort of every pair.
#[test]
fn direct_stage_streams_pairs_in_bounded_batches() {
    let board = notched(12.0);
    let point = |x: f64, y: f64| Atom::segment((x * MM, y * MM), (x * MM, y * MM), 0.0);
    let mut left: Vec<Atom> = (0..100).map(|i| point(10.0, 0.1 + 0.1 * f64::from(i))).collect();
    let right: Vec<Atom> = (0..100).map(|i| point(13.0, 0.1 + 0.1 * f64::from(i))).collect();
    assert!(left.len() * right.len() > 2 * DIRECT_BATCH);
    // Every straight segment between the groups crosses the notch.
    assert_eq!(direct(&board, &left, &right, &mut budget()).unwrap(), None);
    assert_eq!(direct_by_full_sort(&board, &left, &right), None);
    // One point below the notch sees the right group, behind thousands of nearer blocked pairs.
    left.push(point(10.0, 18.0));
    let found = direct(&board, &left, &right, &mut budget()).unwrap().unwrap();
    assert_eq!(found.route, Route::Direct);
    assert_eq!(Some(found.distance_nm), direct_by_full_sort(&board, &left, &right));
    assert!((found.distance_nm - (3.0 * MM).hypot(8.0 * MM)).abs() < 1e-3, "{found:?}");
    // The route around the notch's two corners is shorter still.
    let measured = measure(&board, &left, &right, &mut budget()).unwrap().unwrap();
    assert_eq!(measured.route, Route::AroundBoardEdge);
    let expected = 2.0 * MM.hypot(2.0 * MM) + MM;
    assert!((measured.distance_nm - expected).abs() < 1e-3, "{measured:?} vs {expected}");
}

/// Groups whose pair count alone exceeds the step budget are refused before any pair is built.
#[test]
fn oversized_groups_are_refused_before_pairing() {
    let board = surface(&[(0.0, 0.0), (40.0, 0.0), (40.0, 20.0), (0.0, 20.0)]);
    let many: Vec<Atom> = (0..15_000).map(|i| Atom::segment((f64::from(i), 0.0), (f64::from(i), 0.0), 0.0)).collect();
    assert!((many.len() as u64).pow(2) > STEP_BUDGET);
    let error = measure(&board, &many, &many, &mut budget()).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(_)), "{error:?}");
    let few = &many[..100];
    let error = measure(&board, few, few, &mut Budget::new(9_999)).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(_)), "every capsule pair is charged: {error:?}");
}

/// Reported distances absorb floating-point roundoff within `CONTACT_TOLERANCE_NM` at integer
/// nanometre boundaries and round down otherwise, so genuine shortfalls still read below the limit.
#[test]
fn reported_distances_round_down() {
    assert_eq!(reported_nm(3_999_999.6), 3_999_999);
    assert_eq!(reported_nm(4_000_000.0 - 1e-4), 3_999_999);
    assert_eq!(reported_nm(4_000_000.0 - 5e-7), 4_000_000);
    assert_eq!(reported_nm(3_000_000.0), 3_000_000);
    assert_eq!(reported_nm(0.0), 0);
}

#[test]
fn millimetres_are_exact_and_trimmed() {
    assert_eq!(millimetres(3_000_000), "3 mm");
    assert_eq!(millimetres(4_000_000), "4 mm");
    assert_eq!(millimetres(2_500_000), "2.5 mm");
    assert_eq!(millimetres(5_339_381), "5.339381 mm");
}

/// Circular copper is kept as an exact arc primitive and measured without chord shortfall,
/// both directly and around a concave board edge.
#[test]
fn circular_copper_arc_is_measured_exactly() {
    let arc = ArcGeometry::from_stroke(
        Point { x_nm: 0, y_nm: 0 },
        Point { x_nm: 5_000_000, y_nm: 0 },
        Point { x_nm: 0, y_nm: 5_000_000 },
        Direction::Clockwise,
        250_000,
    )
    .unwrap();
    let mut atoms = Vec::new();
    contour_atoms(&Contour::from_arc(arc), &mut atoms).unwrap();
    assert_eq!(atoms.len(), 1);
    for step in 0..=90 {
        let angle = f64::from(step).to_radians();
        let on_arc = (5_000_000.0 * angle.cos(), 5_000_000.0 * angle.sin());
        let gap = norm(sub(on_arc, atoms[0].nearest_point(on_arc))) - atoms[0].radius;
        assert!((gap + 125_000.0).abs() <= 1e-6, "exact arc at {step} degrees: {gap}");
    }

    // Direct gap from a straight track to the middle of a circular arc is exact.
    let board = surface(&[(-2.0, -2.0), (20.0, -2.0), (20.0, 20.0), (-2.0, 20.0)]);
    let arc_b = ArcGeometry::from_stroke(
        Point { x_nm: 14_250_000, y_nm: 5_000_000 },
        Point { x_nm: 14_250_000, y_nm: 10_000_000 },
        Point { x_nm: 14_250_000, y_nm: 0 },
        Direction::Clockwise,
        250_000,
    )
    .unwrap();
    let mut arc_atoms = Vec::new();
    contour_atoms(&Contour::from_arc(arc_b), &mut arc_atoms).unwrap();
    let probe = [track(1.0, 5.0, 5.0, 0.25)];
    let direct_measured = measure(&board, &probe, &arc_atoms, &mut budget()).unwrap().unwrap();
    assert_eq!(direct_measured.route, Route::Direct);
    assert_eq!(reported_nm(direct_measured.distance_nm), 4_000_000);

    // Concave notch forces a detour around the reflex corners using exact arc-to-corner legs.
    let detour_board = surface(&[(0.0, 0.0), (7.0, 0.0), (7.0, 8.0), (8.0, 8.0), (8.0, 0.0), (20.0, 0.0), (20.0, 15.0), (0.0, 15.0)]);
    let detour = measure(&detour_board, &probe, &arc_atoms, &mut budget()).unwrap().unwrap();
    assert_eq!(detour.route, Route::AroundBoardEdge);
    let left_leg = (2.0 * MM).hypot(3.0 * MM) - 125_000.0;
    let right_leg = (6_250_000f64).hypot(3_000_000.0) - 5_000_000.0 - 125_000.0;
    let expected = left_leg + MM + right_leg;
    assert!((detour.distance_nm - expected).abs() <= 1e-3, "{detour:?} vs {expected}");
}

/// Every authored fixture edit uses the ordinary revision-checked command boundary.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Capture the newly created class.
fn class(session: &mut Session, name: &str) -> Uuid {
    let before: BTreeSet<_> = session.project().unwrap().net_classes().definitions.iter().map(|class| class.id).collect();
    apply(session, net_classes::CREATE, json!({"name":name,"rules":{}}));
    session.project().unwrap().net_classes().definitions.iter().find(|class| !before.contains(&class.id)).unwrap().id
}

/// Classify the net of one component terminal.
fn assign(session: &mut Session, index: usize, terminal: &str, classes: &[Uuid]) {
    let project = session.project().unwrap();
    let component = *project.components.keys().nth(index).unwrap();
    let anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: Uuid::nil(),
        object: component,
        terminal: terminal.into(),
    };
    apply(session, SET_CLASSES, json!({"target":ClassTarget::Derived{anchor},"classes":classes}));
}

/// The pad centre of one component terminal.
fn pad(session: &Session, index: usize, terminal: &str) -> Point {
    let project = session.project().unwrap();
    let component = *project.components.keys().nth(index).unwrap();
    let terminal = project.component_terminal(component, terminal).unwrap();
    project.board.pad_position(project.pad_for_terminal(terminal).unwrap()).unwrap()
}

fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Two classified groups: R1/R2 pin 1 (Mains) on the left and R3/R4 pin 1 (SELV) on the right,
/// with a basic insulation requirement between them. A front track leaves each group so the
/// copper of the two track ends is exactly 3 mm apart at height `y`, centred on `x`.
struct Fixture {
    session: Session,
    mains: Uuid,
    selv: Uuid,
    x: i64,
    y: i64,
}

fn classified_pair(positions: [Point; 4]) -> (Session, Uuid, Uuid) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..4 {
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":index * 10_000_000,"y_nm":0}));
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = basic_components("resistor-0402").unwrap();
    for ((_, component), position) in symbols.iter().zip(positions) {
        apply(
            &mut session,
            ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        let placement = json!({"component":format!("component-{component}"),"x_nm":position.x_nm,"y_nm":position.y_nm});
        apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, placement);
    }
    for (from, to) in [(0, 1), (2, 3)] {
        apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[from].0,"terminal":"1"},"to":{"symbol":symbols[to].0,"terminal":"1"}}));
    }
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));
    let mains = class(&mut session, "Mains");
    let selv = class(&mut session, "SELV");
    assign(&mut session, 0, "1", &[mains]);
    assign(&mut session, 2, "1", &[selv]);
    apply(&mut session, SET_REQUIREMENT, json!({"class_a":mains,"class_b":selv,"requirement":{"insulation":"basic"}}));
    (session, mains, selv)
}

fn fixture() -> Fixture {
    let (mut session, mains, selv) = classified_pair([0, 4_000_000, 30_000_000, 34_000_000].map(|x| at(x, 2_000_000)));
    let (left, right) = (pad(&session, 0, "1"), pad(&session, 2, "1"));
    assert!(left.x_nm + 15_000_000 < right.x_nm, "{left:?} {right:?}");
    let front = copper_layers(&session)[0];
    let y = left.y_nm.max(right.y_nm) + 3_000_000;
    let x = (left.x_nm + right.x_nm) / 2 / 1_000 * 1_000;
    let width = crate::board::track::DEFAULT_WIDTH_NM;
    let reach = (3_000_000 + width) / 2;
    route(&mut session, front, &[left, at(left.x_nm, y), at(x - reach, y)]).unwrap();
    route(&mut session, front, &[right, at(right.x_nm, y), at(x + (3_000_000 + width) - reach, y)]).unwrap();
    assert!(view(&session).tracks().iter().all(|track| track.width_nm == width));
    Fixture { session, mains, selv, x, y }
}

/// A rectangular outline, optionally with a 1 mm wide notch from the top edge reaching 2 mm
/// past the tracks, between their ends.
fn outline(fixture: &mut Fixture, notch: bool) {
    let layer = view(&fixture.session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let (x, bottom) = (fixture.x, fixture.y + 2_000_000);
    let mut points = vec![at(-10_000_000, -10_000_000)];
    if notch {
        points.extend([at(x - 500_000, -10_000_000), at(x - 500_000, bottom), at(x + 500_000, bottom), at(x + 500_000, -10_000_000)]);
    }
    points.extend([at(45_000_000, -10_000_000), at(45_000_000, 20_000_000), at(-10_000_000, 20_000_000)]);
    apply(&mut fixture.session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":points}));
}

fn measure_command(session: &mut Session, params: Value) -> Result<Value, CommandError> {
    session.execute(MEASURE_SURFACE_PATHS, &params).map(|reply| reply["surface_paths"].clone())
}

/// Two groups with a 4 mm required creepage and 3 mm of copper gap give one finding of 3 of
/// 4 mm on the front; the back face has no copper of either group. Nothing changes.
#[test]
fn direct_gap_below_the_required_creepage_is_one_finding() {
    let mut f = fixture();
    outline(&mut f, false);
    let before_revision = f.session.revision();
    let before = encode_documents(f.session.snapshot().unwrap()).unwrap();
    let snapshot = f.session.snapshot().unwrap();
    let limits = json!([{"class_a":f.selv,"class_b":f.mains,"required_creepage_nm":4_000_000}]);
    let report = measure_command(&mut f.session, json!({"limits":limits})).unwrap();
    assert_eq!(f.session.revision(), before_revision);
    assert!(Arc::ptr_eq(&snapshot, &f.session.snapshot().unwrap()), "a measurement publishes nothing");
    assert_eq!(encode_documents(f.session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(report["verification"], "distance_finding_not_compliance_verdict");
    assert_eq!(report["cut_outs_ignored"], 0);
    let pairs = report["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 1);
    let faces = pairs[0]["faces"].as_array().unwrap();
    assert_eq!(faces.len(), 2);
    let front = copper_layers(&f.session)[0];
    assert_eq!(faces[0]["layer"], json!(front));
    assert_eq!(faces[0]["state"], "measured");
    assert_eq!(faces[0]["distance_nm"], 3_000_000);
    assert_eq!(faces[0]["route"], "direct");
    assert_eq!(faces[0]["below_required_creepage"], true);
    assert_eq!(faces[1]["state"], "no_copper", "0402 pads and the tracks are front copper only");
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["distance_nm"], 3_000_000);
    assert_eq!(findings[0]["required_creepage_nm"], 4_000_000);
    assert!(findings[0]["message"].as_str().unwrap().contains("surface path 3 mm of 4 mm required creepage"), "{}", findings[0]);

    // Equal to the requirement is not below it; without a requirement only the distance is given.
    let at_limit =
        measure_command(&mut f.session, json!({"limits":[{"class_a":f.mains,"class_b":f.selv,"required_creepage_nm":3_000_000}]})).unwrap();
    assert!(at_limit["findings"].as_array().unwrap().is_empty());
    let plain = measure_command(&mut f.session, json!({"class_a":f.mains,"class_b":f.selv,"layer":front})).unwrap();
    assert!(plain["findings"].as_array().unwrap().is_empty());
    assert_eq!(plain["pairs"][0]["faces"].as_array().unwrap().len(), 1);
    assert_eq!(plain["pairs"][0]["faces"][0]["distance_nm"], 3_000_000);

    // The desktop reads the same project measurement.
    assert_eq!(f.session.project().unwrap().measure_surface_paths(&json!({"limits":limits})).unwrap(), report);
}

/// A one-nanometre taper over 200 mm must not disappear when the track directions change.
#[test]
fn nearly_parallel_tracks_report_the_shorter_gap_in_either_direction() {
    for (reverse_a, reverse_b) in [(false, false), (false, true), (true, false), (true, true)] {
        let positions = [at(-10_000_000, -5_000_000), at(-14_000_000, -5_000_000), at(-10_000_000, 10_000_000), at(-14_000_000, 10_000_000)];
        let (mut session, mains, selv) = classified_pair(positions);
        let front = copper_layers(&session)[0];
        let mut a = [pad(&session, 0, "1"), at(0, 0), at(200_000_000, 0)];
        let mut b = [pad(&session, 2, "1"), at(0, 4_250_000), at(200_000_000, 4_249_999)];
        if reverse_a {
            a.reverse();
        }
        if reverse_b {
            b.reverse();
        }
        route(&mut session, front, &a).unwrap();
        route(&mut session, front, &b).unwrap();
        let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let points = [at(-20_000_000, -10_000_000), at(210_000_000, -10_000_000), at(210_000_000, 20_000_000), at(-20_000_000, 20_000_000)];
        apply(&mut session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":points}));
        let limits = json!([{"class_a":mains,"class_b":selv,"required_creepage_nm":4_000_000}]);
        let report = measure_command(&mut session, json!({"layer":front,"limits":limits})).unwrap();
        let face = &report["pairs"][0]["faces"][0];
        assert_eq!(face["route"], "direct", "{report}");
        assert_eq!(face["distance_nm"], 3_999_999, "{report}");
        assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{report}");
        assert_eq!(report["findings"][0]["distance_nm"], 3_999_999);
        assert_eq!(report["findings"][0]["required_creepage_nm"], 4_000_000);
    }
}

/// A 270-degree sector encloses both groups. No copper clipping is needed to trigger the cap.
#[test]
fn outline_arcs_meet_the_reported_tolerance_or_refuse_measurement() {
    for radius in [80_000_000, 800_000_000] {
        let mut f = fixture();
        let layer = view(&f.session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let points = [at(radius, 0), at(0, -radius), at(0, 0)];
        let arcs = json!([{"edge":0,"center":at(0, 0),"direction":"clockwise"}]);
        apply(&mut f.session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":points,"arcs":arcs}));
        let result = measure_command(&mut f.session, json!({}));
        if radius == 800_000_000 {
            let error = result.unwrap_err();
            assert!(matches!(error, CommandError::Unavailable(ref message) if message.contains("4096") && message.contains("100 nm")), "{error:?}");
            continue;
        }
        let report = result.unwrap();
        assert_eq!(report["pairs"][0]["faces"][0]["distance_nm"], 3_000_000);
        let tolerance = report["outline_tolerance_nm"].as_f64().unwrap();
        assert_eq!(tolerance, 100.0);
        let (boards, _) = surfaces(view(&f.session), &mut budget()).unwrap();
        let center = (0.0, 0.0);
        for (a, b) in boards[0].edges().filter(|&(a, b)| a != center && b != center) {
            // Radial extrema on the rounded chord occur at the nearest point and a far end.
            assert!(point_segment_distance(center, a, b) >= radius as f64 - tolerance);
            assert!(norm(a).max(norm(b)) <= radius as f64 + tolerance);
        }
    }
}

/// A notch in the board edge between the groups makes the surface path go around it.
#[test]
fn concave_board_edge_lengthens_the_measured_path() {
    let mut f = fixture();
    outline(&mut f, true);
    let limits = json!([{"class_a":f.mains,"class_b":f.selv,"required_creepage_nm":4_000_000}]);
    let report = measure_command(&mut f.session, json!({"limits":limits})).unwrap();
    let face = &report["pairs"][0]["faces"][0];
    assert_eq!(face["route"], "around_board_edge");
    let width = crate::board::track::DEFAULT_WIDTH_NM;
    let reach = (3_000_000 + width) / 2;
    let first = ((reach - 500_000) as f64).hypot(2_000_000.0);
    let second = ((3_000_000 + width - reach - 500_000) as f64).hypot(2_000_000.0);
    let expected = first + 1_000_000.0 + second - width as f64;
    let distance = face["distance_nm"].as_i64().unwrap();
    assert!((distance as f64 - expected).abs() <= 1.0, "{distance} vs {expected}");
    assert!(distance > 4_000_000);
    assert!(report["findings"].as_array().unwrap().is_empty(), "the detour is longer than the requirement");
    assert_eq!(f.session.project().unwrap().measure_surface_paths(&json!({"limits":limits})).unwrap(), report);
}

#[test]
fn split_and_unsplit_notch_walls_give_the_same_detour_without_a_finding() {
    for split in [false, true] {
        let mut f = fixture();
        let layer = view(&f.session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let (x, y) = (f.x, f.y);
        let mut points = vec![at(-10_000_000, -10_000_000), at(x, -10_000_000)];
        if split {
            points.push(at(x, y));
        }
        points.extend([at(x, y + 5_000_000), at(x + 150, y + 5_000_000)]);
        if split {
            points.push(at(x + 150, y));
        }
        points.extend([at(x + 150, -10_000_000), at(45_000_000, -10_000_000), at(45_000_000, 20_000_000), at(-10_000_000, 20_000_000)]);
        apply(&mut f.session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":points}));
        let expected = 1_625_000_f64.hypot(5_000_000.0) + 150.0 + 1_624_850_f64.hypot(5_000_000.0) - 250_000.0;
        for (a, b) in [(f.mains, f.selv), (f.selv, f.mains)] {
            let limits = json!([{"class_a":a,"class_b":b,"required_creepage_nm":4_000_000}]);
            let report = measure_command(&mut f.session, json!({"class_a":a,"class_b":b,"limits":limits})).unwrap();
            let face = &report["pairs"][0]["faces"][0];
            assert_eq!(face["route"], "around_board_edge", "{report}");
            assert_eq!(face["distance_nm"], reported_nm(expected), "{report}");
            assert_eq!(report["findings"], json!([]));
        }
    }
}

/// The left wall bows 80 nm away from the return. Its single, tolerance-compliant
/// chord would touch the return tip or cross both its sides, closing the notch.
#[test]
fn curved_notch_stays_open_when_the_first_chord_meets_the_return() {
    for (tip, reverse) in [(0, false), (0, true), (-40, false), (-40, true)] {
        let mut f = fixture();
        let layer = view(&f.session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let (x, y) = (f.x, f.y);
        let p = |dx, dy| at(x + dx, y + dy);
        let mut points = [
            p(-20_000_000, -10_000_000),
            p(0, -10_000_000),
            p(0, -100_000),
            p(0, 100_000),
            p(0, 5_000_000),
            p(150, 5_000_000),
            p(150, 100_000),
            p(tip, 0),
            p(150, -100_000),
            p(150, -10_000_000),
            p(25_000_000, -10_000_000),
            p(25_000_000, 12_000_000),
            p(-20_000_000, 12_000_000),
        ];
        let (edge, direction) = if reverse {
            points.reverse();
            (points.len() - 4, "clockwise")
        } else {
            (2, "counterclockwise")
        };
        let arcs = json!([{"edge":edge,"center":p(62_500_000, 0),"direction":direction}]);
        apply(&mut f.session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":points,"arcs":arcs}));

        // The first pass alone costs 13 subdivisions + 78 pairs; a retry must also pay.
        assert!(matches!(surfaces(view(&f.session), &mut Budget::new(92)), Err(CommandError::CapExceeded(_))));
        let (boards, _) = surfaces(view(&f.session), &mut budget()).unwrap();
        let (left, right) = (xy(p(-1_625_000, 0)), xy(p(1_625_000, 0)));
        for (from, to) in [(left, right), (right, left)] {
            assert!(!boards[0].sees(from, to, &mut budget()).unwrap());
        }
        let expected = 1_625_000_f64.hypot(5_000_000.0) + 150.0 + 1_624_850_f64.hypot(5_000_000.0) - 250_000.0;
        for (a, b) in [(f.mains, f.selv), (f.selv, f.mains)] {
            let limits = json!([{"class_a":a,"class_b":b,"required_creepage_nm":4_000_000}]);
            let report = measure_command(&mut f.session, json!({"class_a":a,"class_b":b,"limits":limits})).unwrap();
            let face = &report["pairs"][0]["faces"][0];
            assert_eq!(face["route"], "around_board_edge", "{report}");
            assert_eq!(face["distance_nm"], reported_nm(expected), "{report}");
            assert!(face["distance_nm"].as_i64().unwrap() > 10_000_000);
            assert_eq!(report["findings"], json!([]));
        }
    }
}

#[test]
fn presence_on_the_face_is_determined_after_clipping_to_board_pieces() {
    let (mut session, mains, selv) = classified_pair([2, 6, 30, 34].map(|x| at(x * 1_000_000, 5_000_000)));
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let limits = json!([{"class_a":mains,"class_b":selv,"required_creepage_nm":4_000_000}]);
    for (x, state) in [(0, "no_copper"), (28_000_000, "no_surface_path")] {
        let points = [at(x, 0), at(x + 10_000_000, 0), at(x + 10_000_000, 10_000_000), at(x, 10_000_000)];
        apply(&mut session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":points}));
        let report = measure_command(&mut session, json!({"limits":limits})).unwrap();
        let face = &report["pairs"][0]["faces"][0];
        assert!(face["copper_a"].as_u64().unwrap() > 0 && face["copper_b"].as_u64().unwrap() > 0);
        assert_eq!(face["state"], state, "{report}");
        assert!(face["distance_nm"].is_null() && face["route"].is_null());
        assert_eq!(face["below_required_creepage"], false);
        assert_eq!(report["findings"], json!([]));
    }
}

#[test]
fn surface_limits_accept_the_full_positive_clearance_floor_range() {
    let mut f = fixture();
    outline(&mut f, false);
    let schema = limits_schema();
    assert_eq!(schema["items"]["properties"]["required_creepage_nm"]["maximum"], i64::MAX);
    for required in [1, 1_200_000_000, i64::MAX] {
        let limits = json!([{"class_a":f.mains,"class_b":f.selv,"required_creepage_nm":required}]);
        let report = measure_command(&mut f.session, json!({"limits":limits})).unwrap();
        assert_eq!(report["pairs"][0]["required_creepage_nm"], required);
        if required > 3_000_000 {
            assert_eq!(report["findings"].as_array().unwrap().len(), 1);
            assert_eq!(report["findings"][0]["required_creepage_nm"], required);
            assert_eq!(report["findings"][0]["distance_nm"], 3_000_000);
        } else {
            assert_eq!(report["findings"], json!([]));
        }
    }
    for invalid in [json!(-1), json!(0), json!(i64::MAX as u64 + 1)] {
        let limits = json!([{"class_a":f.mains,"class_b":f.selv,"required_creepage_nm":invalid}]);
        assert!(validate_limits(&limits).is_err());
        assert!(f.session.project().unwrap().measure_surface_paths(&json!({"limits":limits})).is_err());
    }
}

/// Requests name a declared pair and an outer layer, and need a closed outline.
#[test]
fn refusals_name_the_missing_input() {
    let mut f = fixture();
    let error = measure_command(&mut f.session, json!({})).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(ref message) if message.contains("closed Board Outline")), "{error:?}");
    outline(&mut f, false);
    let other = class(&mut f.session, "Other");
    let (mains, selv) = (f.mains, f.selv);
    let error = measure_command(&mut f.session, json!({"class_a":mains,"class_b":other})).unwrap_err();
    assert!(matches!(error, CommandError::NotFound(_)), "{error:?}");
    let error = measure_command(&mut f.session, json!({"class_a":mains})).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
    let error = measure_command(&mut f.session, json!({"limits":[{"class_a":mains,"class_b":other,"required_creepage_nm":1}]})).unwrap_err();
    assert!(matches!(error, CommandError::NotFound(_)), "{error:?}");
    let error = measure_command(&mut f.session, json!({"limits":[{"class_a":mains,"class_b":selv,"required_creepage_nm":0}]})).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
    let error = measure_command(&mut f.session, json!({"layer":Uuid::from_u128(0x5eed)})).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
}

/// Square copper pad contour centred at `(cx, cy)` mm with side `side_mm`.
fn square_pad_item(cx_mm: f64, cy_mm: f64, side_mm: f64) -> Arc<CopperItem> {
    let half = (side_mm * MM / 2.0).round() as i64;
    let (cx, cy) = ((cx_mm * MM).round() as i64, (cy_mm * MM).round() as i64);
    Arc::new(CopperItem::Contour(Contour::quadrilateral([
        at(cx - half, cy - half),
        at(cx + half, cy - half),
        at(cx + half, cy + half),
        at(cx - half, cy + half),
    ])))
}

/// Round-ended track contour between `(x0, y0)` and `(x1, y1)` mm with width `width_mm`.
fn track_item(x0_mm: f64, y0_mm: f64, x1_mm: f64, y1_mm: f64, width_mm: f64) -> Arc<CopperItem> {
    let start = at((x0_mm * MM).round() as i64, (y0_mm * MM).round() as i64);
    let end = at((x1_mm * MM).round() as i64, (y1_mm * MM).round() as i64);
    Arc::new(CopperItem::Contour(Contour::segment(start, end, (width_mm * MM).round() as i64).unwrap()))
}

/// A 1 mm square pad centred inside a 5 mm square pad on a rectangular board is at distance zero,
/// not the 2 mm separation between their outer boundaries.
#[test]
fn nested_square_pads_report_zero_distance() {
    let board = surface(&[(0.0, 0.0), (20.0, 0.0), (20.0, 20.0), (0.0, 20.0)]);
    let mut board_region = None;
    let outer = [square_pad_item(10.0, 10.0, 5.0)];
    let inner = [square_pad_item(10.0, 10.0, 1.0)];
    let clipped_outer = clip_to_surface(&board, &mut board_region, &outer, &mut budget()).unwrap();
    let clipped_inner = clip_to_surface(&board, &mut board_region, &inner, &mut budget()).unwrap();
    let measured = measure_clipped(&board, &clipped_outer, &clipped_inner, &mut budget()).unwrap().unwrap();
    assert_eq!(measured.route, Route::Direct);
    assert_eq!(measured.distance_nm, 0.0);
    let swapped = measure_clipped(&board, &clipped_inner, &clipped_outer, &mut budget()).unwrap().unwrap();
    assert_eq!(swapped, measured);
}

/// Filled regions detect containment in solid copper while respecting interior voids.
#[test]
fn filled_region_containment_and_voids() {
    let board = surface(&[(0.0, 0.0), (20.0, 0.0), (20.0, 20.0), (0.0, 20.0)]);
    let mut board_region = None;
    let outer_pts = [[5_000_000, 5_000_000], [15_000_000, 5_000_000], [15_000_000, 15_000_000], [5_000_000, 15_000_000]];
    let hole_pts = [[8_000_000, 8_000_000], [12_000_000, 8_000_000], [12_000_000, 12_000_000], [8_000_000, 12_000_000]];
    let outer_square = Regions::polygon(&outer_pts).unwrap();
    let hole_square = Regions::polygon(&hole_pts).unwrap();
    let poured = [Arc::new(CopperItem::Region(outer_square.boolean(&hole_square, Operation::Difference).unwrap()))];
    let clipped_pour = clip_to_surface(&board, &mut board_region, &poured, &mut budget()).unwrap();

    // Pad completely inside the solid copper of the filled region -> distance 0.
    let in_copper = [square_pad_item(6.5, 6.5, 1.0)];
    let clipped_in_copper = clip_to_surface(&board, &mut board_region, &in_copper, &mut budget()).unwrap();
    let overlap = measure_clipped(&board, &clipped_pour, &clipped_in_copper, &mut budget()).unwrap().unwrap();
    assert_eq!(overlap.route, Route::Direct);
    assert_eq!(overlap.distance_nm, 0.0);

    // Pad centred inside the 4 mm void -> positive 1.5 mm gap to the void boundary.
    let in_void = [square_pad_item(10.0, 10.0, 1.0)];
    let clipped_in_void = clip_to_surface(&board, &mut board_region, &in_void, &mut budget()).unwrap();
    let cleared = measure_clipped(&board, &clipped_pour, &clipped_in_void, &mut budget()).unwrap().unwrap();
    assert_eq!(cleared.route, Route::Direct);
    assert!((cleared.distance_nm - 1_500_000.0).abs() <= 2.0, "{cleared:?}");
}

/// Tracks crossing the outline with neither endpoint inside, and tracks whose width expansion
/// crosses the outline, are clipped to the outer surface and measured accurately.
#[test]
fn crossing_track_and_expansion_are_clipped_to_board_surface() {
    let board = surface(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]);
    let mut board_region = None;

    // Track from (-1, 5) to (11, 5) mm (width 0.2 mm) has neither endpoint inside [0, 10]^2,
    // yet crosses the board 0.8 mm away from the (3, 6)-(7, 6) mm track.
    let crossing = [track_item(-1.0, 5.0, 11.0, 5.0, 0.2)];
    let interior = [track_item(3.0, 6.0, 7.0, 6.0, 0.2)];
    let clipped_a = clip_to_surface(&board, &mut board_region, &crossing, &mut budget()).unwrap();
    let clipped_b = clip_to_surface(&board, &mut board_region, &interior, &mut budget()).unwrap();
    let measured = measure_clipped(&board, &clipped_a, &clipped_b, &mut budget()).unwrap().unwrap();
    assert_eq!(measured.route, Route::Direct);
    assert!((measured.distance_nm - 800_000.0).abs() <= 2.0, "{measured:?}");

    // Track at y = -0.05 mm (width 0.2 mm) has its centreline outside the board, but its
    // expansion reaches y = +0.05 mm inside the board: 0.85 mm from a 0.2 mm track at y = 1.0 mm.
    let edge_grazing = [track_item(2.0, -0.05, 8.0, -0.05, 0.2)];
    let inside = [track_item(2.0, 1.0, 8.0, 1.0, 0.2)];
    let clipped_edge = clip_to_surface(&board, &mut board_region, &edge_grazing, &mut budget()).unwrap();
    let clipped_inside = clip_to_surface(&board, &mut board_region, &inside, &mut budget()).unwrap();
    let measured = measure_clipped(&board, &clipped_edge, &clipped_inside, &mut budget()).unwrap().unwrap();
    assert_eq!(measured.route, Route::Direct);
    assert!((measured.distance_nm - 850_000.0).abs() <= 2.0, "{measured:?}");
}

/// Copper extending outside the board cannot supply a shortcut or false contact.
#[test]
fn off_board_portions_cannot_supply_a_shortcut() {
    // Two circular copper pads overlapping off-board at x = -0.08 mm (radius 0.1 mm, centres 0.15 mm
    // apart) have disjoint on-board slivers at x >= 0: y in [4.94, 5.06] and [5.09, 5.21] -> 0.03 mm.
    let board = surface(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]);
    let mut board_region = None;
    let pad_a = [track_item(-0.08, 5.0, -0.08, 5.0, 0.2)];
    let pad_b = [track_item(-0.08, 5.15, -0.08, 5.15, 0.2)];
    let clipped_a = clip_to_surface(&board, &mut board_region, &pad_a, &mut budget()).unwrap();
    let clipped_b = clip_to_surface(&board, &mut board_region, &pad_b, &mut budget()).unwrap();
    let measured = measure_clipped(&board, &clipped_a, &clipped_b, &mut budget()).unwrap().unwrap();
    assert_eq!(measured.route, Route::Direct);
    assert!((measured.distance_nm - 30_000.0).abs() <= 2.0, "{measured:?}");

    // A track protruding from the left arm into a notch is clipped at x = 11 mm so the off-board
    // stub cannot shorten the detour around the notch corners.
    let notch_board = notched(12.0);
    let mut notch_region = None;
    let stub = [track_item(5.0, 5.0, 11.8, 5.0, 0.2)];
    let right = [track_item(13.0, 5.0, 20.0, 5.0, 0.2)];
    let clipped_stub = clip_to_surface(&notch_board, &mut notch_region, &stub, &mut budget()).unwrap();
    let clipped_right = clip_to_surface(&notch_board, &mut notch_region, &right, &mut budget()).unwrap();
    let detour = measure_clipped(&notch_board, &clipped_stub, &clipped_right, &mut budget()).unwrap().unwrap();
    assert_eq!(detour.route, Route::AroundBoardEdge);
    // Clipped left edge stops at x = 11, y = 5.1 (distance 6.9 mm vertically to (11, 12)),
    // then 1 mm across to (12, 12), then hypot(1, 7) - 0.1 mm to the right track at (13, 5).
    let expected = 6_900_000.0 + 1_000_000.0 + (1_000_000f64).hypot(7_000_000.0) - 100_000.0;
    assert!((detour.distance_nm - expected).abs() <= 200.0, "{detour:?} vs {expected}");
}

/// Command-level regression: a 0.2 mm track crossing a 10 mm square board with neither endpoint
/// inside is measured at 0.8 mm from an interior 0.2 mm track and reports a 1 mm limit violation.
#[test]
fn command_crossing_track_with_outside_endpoints_reports_gap_and_finding() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..4 {
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":index * 10_000_000,"y_nm":0}));
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = basic_components("resistor-0402").unwrap();
    // Place Mains resistors outside the [0, 10] mm board; place SELV resistors near y = 8 mm inside it.
    let positions = [(-5_000_000, 5_000_000), (-8_000_000, 5_000_000), (3_000_000, 8_000_000), (7_000_000, 8_000_000)];
    for (index, (_, component)) in symbols.iter().enumerate() {
        apply(
            &mut session,
            ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(
            &mut session,
            PLACE_ASSIGNED_FOOTPRINT,
            json!({"component":format!("component-{component}"),"x_nm":positions[index].0,"y_nm":positions[index].1}),
        );
    }
    for (from, to) in [(0, 1), (2, 3)] {
        apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[from].0,"terminal":"1"},"to":{"symbol":symbols[to].0,"terminal":"1"}}));
    }
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));
    let mains = class(&mut session, "Mains");
    let selv = class(&mut session, "SELV");
    assign(&mut session, 0, "1", &[mains]);
    assign(&mut session, 2, "1", &[selv]);
    apply(&mut session, SET_REQUIREMENT, json!({"class_a":mains,"class_b":selv,"requirement":{"insulation":"basic"}}));

    let front = copper_layers(&session)[0];
    let mains_pad = pad(&session, 0, "1");
    let selv_pad = pad(&session, 2, "1");
    // Mains track crosses [0, 10] mm from (-1, 5) to (11, 5) mm with neither endpoint inside the board.
    apply(
        &mut session,
        ADD_TRACKS,
        json!({"layer":front,"width_nm":200_000,"points":[mains_pad, at(-1_000_000, 5_000_000), at(11_000_000, 5_000_000)]}),
    );
    // SELV track runs from (3, 6) to (7, 6) mm, 0.8 mm away from the Mains track on the board.
    apply(
        &mut session,
        ADD_TRACKS,
        json!({"layer":front,"width_nm":200_000,"points":[selv_pad, at(3_000_000, 6_000_000), at(7_000_000, 6_000_000)]}),
    );
    let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({"layer":outline_layer,"closed":true,"points":[at(0, 0), at(10_000_000, 0), at(10_000_000, 10_000_000), at(0, 10_000_000)]}),
    );

    let limits = json!([{"class_a":mains,"class_b":selv,"required_creepage_nm":1_000_000}]);
    let report = measure_command(&mut session, json!({"limits":limits,"layer":front})).unwrap();
    let face = &report["pairs"][0]["faces"][0];
    assert_eq!(face["state"], "measured", "{report}");
    assert_eq!(face["distance_nm"], 800_000, "{report}");
    assert_eq!(face["below_required_creepage"], true);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert!(findings[0]["message"].as_str().unwrap().contains("surface path 0.8 mm of 1 mm required creepage"), "{report}");
}

/// Command-level regression: a smaller pad strictly inside a larger pad of the other class reports
/// distance 0 and triggers a below-limit finding.
#[test]
fn command_nested_pads_report_zero_and_finding() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..4 {
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":index * 10_000_000,"y_nm":0}));
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let large = basic_components("resistor-1206").unwrap();
    let small = basic_components("resistor-0402").unwrap();
    let large_p1 = large.pads.iter().find(|p| p.number == "1").unwrap();
    let small_p1 = small.pads.iter().find(|p| p.number == "1").unwrap();
    assert!(small_p1.width_nm < large_p1.width_nm && small_p1.height_nm < large_p1.height_nm);
    // Place R3 so its pad 1 sits at the exact centre of R1 pad 1 (strictly contained, no boundary crossing).
    let r3_pos = (10_000_000 + large_p1.center.x_nm - small_p1.center.x_nm, 10_000_000 + large_p1.center.y_nm - small_p1.center.y_nm);
    for (index, def, pos) in
        [(0, &large, (10_000_000, 10_000_000)), (1, &large, (20_000_000, 10_000_000)), (2, &small, r3_pos), (3, &small, (25_000_000, 10_000_000))]
    {
        let component = symbols[index].1;
        apply(
            &mut session,
            ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":def.library,"definition":def.id,
            "definition_revision":def.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":format!("component-{component}"),"x_nm":pos.0,"y_nm":pos.1}));
    }
    for (from, to) in [(0, 1), (2, 3)] {
        apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[from].0,"terminal":"1"},"to":{"symbol":symbols[to].0,"terminal":"1"}}));
    }
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));
    assert_eq!(pad(&session, 2, "1"), pad(&session, 0, "1"));

    let mains = class(&mut session, "Mains");
    let selv = class(&mut session, "SELV");
    assign(&mut session, 0, "1", &[mains]);
    assign(&mut session, 2, "1", &[selv]);
    apply(&mut session, SET_REQUIREMENT, json!({"class_a":mains,"class_b":selv,"requirement":{"insulation":"basic"}}));
    let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({"layer":outline_layer,"closed":true,"points":[at(0, 0), at(30_000_000, 0), at(30_000_000, 20_000_000), at(0, 20_000_000)]}),
    );
    let front = copper_layers(&session)[0];
    let limits = json!([{"class_a":mains,"class_b":selv,"required_creepage_nm":1_000_000}]);
    let report = measure_command(&mut session, json!({"limits":limits,"layer":front})).unwrap();
    let face = &report["pairs"][0]["faces"][0];
    assert_eq!(face["state"], "measured", "{report}");
    assert_eq!(face["distance_nm"], 0, "{report}");
    assert_eq!(face["below_required_creepage"], true);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert!(findings[0]["message"].as_str().unwrap().contains("surface path 0 mm of 1 mm required creepage"), "{report}");
}

/// Command-level regression: a pour of one class cleared by 4 mm `clearance_to` round the other
/// class's round-ended track gives no finding at a 4 mm limit and one finding at a limit just
/// above the true gap.
#[test]
fn command_pour_cleared_to_limit_gives_no_false_finding() {
    use crate::board::{fill::REFILL_ZONES, zones::ADD_ZONE};

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..4 {
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":index * 10_000_000,"y_nm":0}));
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = basic_components("resistor-0402").unwrap();
    let x_nm = [0, 4_000_000, 30_000_000, 34_000_000];
    for (index, (_, component)) in symbols.iter().enumerate() {
        apply(
            &mut session,
            ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":format!("component-{component}"),"x_nm":x_nm[index],"y_nm":2_000_000}));
    }
    for (from, to) in [(0, 1), (2, 3)] {
        apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[from].0,"terminal":"1"},"to":{"symbol":symbols[to].0,"terminal":"1"}}));
    }
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));

    let mains = class(&mut session, "Mains");
    let selv = class(&mut session, "SELV");
    apply(&mut session, net_classes::UPDATE, json!({"class":selv,"name":"SELV","rules":{},"clearance_to":{(mains.to_string()):4_000_000}}));
    assign(&mut session, 0, "1", &[mains]);
    assign(&mut session, 2, "1", &[selv]);
    apply(&mut session, SET_REQUIREMENT, json!({"class_a":mains,"class_b":selv,"requirement":{"insulation":"basic"}}));

    let front = copper_layers(&session)[0];
    let mains_pad = pad(&session, 0, "1");
    route(&mut session, front, &[mains_pad, at(mains_pad.x_nm, 10_000_000), at(10_000_000, 10_000_000)]).unwrap();

    let project = session.project().unwrap();
    let selv_component = *project.components.keys().nth(2).unwrap();
    let selv_anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: Uuid::nil(),
        object: selv_component,
        terminal: "1".into(),
    };
    let zone_points = vec![at(-5_000_000, -5_000_000), at(38_000_000, -5_000_000), at(38_000_000, 18_000_000), at(-5_000_000, 18_000_000)];
    apply(&mut session, ADD_ZONE, json!({"layer":front,"points":zone_points,"target":ClassTarget::Derived{anchor:selv_anchor}}));

    let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({"layer":outline_layer,"closed":true,"points":[at(-10_000_000, -10_000_000), at(45_000_000, -10_000_000), at(45_000_000, 22_000_000), at(-10_000_000, 22_000_000)]}),
    );
    session.execute(REFILL_ZONES, &json!({})).unwrap();

    let at_limit =
        measure_command(&mut session, json!({"layer":front,"limits":[{"class_a":mains,"class_b":selv,"required_creepage_nm":4_000_000}]})).unwrap();
    assert_eq!(at_limit["copper_tolerance_nm"], 0.0);
    let face = &at_limit["pairs"][0]["faces"][0];
    assert_eq!(face["state"], "measured", "{at_limit}");
    let distance = face["distance_nm"].as_i64().unwrap();
    assert!((4_000_000..=4_000_100).contains(&distance), "expected ~4 mm pour clearance, got {distance}: {at_limit}");
    assert_eq!(face["below_required_creepage"], false, "{at_limit}");
    assert!(at_limit["findings"].as_array().unwrap().is_empty(), "{at_limit}");

    let above_gap =
        measure_command(&mut session, json!({"layer":front,"limits":[{"class_a":mains,"class_b":selv,"required_creepage_nm":distance + 1}]}))
            .unwrap();
    assert_eq!(above_gap["pairs"][0]["faces"][0]["below_required_creepage"], true, "{above_gap}");
    assert_eq!(above_gap["findings"].as_array().unwrap().len(), 1, "{above_gap}");
}

/// Command-level regression: an arc track placed exactly at its 4 mm creepage limit gives no
/// finding at 4 mm and one finding at 4,000,001 nm.
#[test]
fn command_arc_track_at_exact_limit_gives_no_false_finding() {
    use crate::board::arc::{ArcTrack, SET_ARCS};

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..4 {
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":index * 10_000_000,"y_nm":0}));
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = basic_components("resistor-0402").unwrap();
    let x_nm = [0, 4_000_000, 30_000_000, 34_000_000];
    for (index, (_, component)) in symbols.iter().enumerate() {
        apply(
            &mut session,
            ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":format!("component-{component}"),"x_nm":x_nm[index],"y_nm":2_000_000}));
    }
    for (from, to) in [(0, 1), (2, 3)] {
        apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[from].0,"terminal":"1"},"to":{"symbol":symbols[to].0,"terminal":"1"}}));
    }
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));

    let mains = class(&mut session, "Mains");
    let selv = class(&mut session, "SELV");
    assign(&mut session, 0, "1", &[mains]);
    assign(&mut session, 2, "1", &[selv]);
    apply(&mut session, SET_REQUIREMENT, json!({"class_a":mains,"class_b":selv,"requirement":{"insulation":"basic"}}));

    let front = copper_layers(&session)[0];
    let mains_pad = pad(&session, 0, "1");
    let selv_pad = pad(&session, 2, "1");
    // Mains track ends at (10, 10) mm, half-width 0.125 mm.
    route(&mut session, front, &[mains_pad, at(mains_pad.x_nm, 10_000_000), at(10_000_000, 10_000_000)]).unwrap();
    // SELV track connects R3 pad 1 to the start of the semicircle arc at (19.25, 15) mm.
    route(&mut session, front, &[selv_pad, at(selv_pad.x_nm, 15_000_000), at(19_250_000, 15_000_000)]).unwrap();
    // Semicircle arc centred at (19.25, 10) mm, radius 5 mm, width 0.25 mm: its midpoint at
    // (14.25, 10) mm is 4.25 mm centre-to-centre from (10, 10) mm -> exact 4.000000 mm gap.
    let board = view(&session).target.board;
    let arc = ArcTrack {
        id: Uuid::from_u128(0xA4C1),
        layer: front,
        width_nm: crate::board::track::DEFAULT_WIDTH_NM,
        center: at(19_250_000, 10_000_000),
        start: at(19_250_000, 15_000_000),
        end: at(19_250_000, 5_000_000),
        direction: Direction::Clockwise,
    };
    apply(&mut session, SET_ARCS, json!({"board":board,"arcs":[arc]}));

    let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({"layer":outline_layer,"closed":true,"points":[at(-10_000_000, -10_000_000), at(45_000_000, -10_000_000), at(45_000_000, 22_000_000), at(-10_000_000, 22_000_000)]}),
    );

    let at_limit =
        measure_command(&mut session, json!({"layer":front,"limits":[{"class_a":mains,"class_b":selv,"required_creepage_nm":4_000_000}]})).unwrap();
    let face = &at_limit["pairs"][0]["faces"][0];
    assert_eq!(face["state"], "measured", "{at_limit}");
    assert_eq!(face["distance_nm"], 4_000_000, "{at_limit}");
    assert_eq!(face["below_required_creepage"], false, "{at_limit}");
    assert!(at_limit["findings"].as_array().unwrap().is_empty(), "{at_limit}");

    let above_limit =
        measure_command(&mut session, json!({"layer":front,"limits":[{"class_a":mains,"class_b":selv,"required_creepage_nm":4_000_001}]})).unwrap();
    assert_eq!(above_limit["pairs"][0]["faces"][0]["below_required_creepage"], true, "{above_limit}");
    assert_eq!(above_limit["findings"].as_array().unwrap().len(), 1, "{above_limit}");
}

/// When a board notch hides an arc's nearest point while another locally shortest point on the
/// same arc is visible, both direct and corner-leg searches find the shorter visible path.
#[test]
fn arc_with_blocked_nearest_end_finds_visible_far_end_direct_and_corner() {
    // Semicircle arc track, centre (0, 0), radius 5 mm, from (0, 5) through (-5, 0) to (0, -5),
    // width 0.25 mm.
    let arc = ArcGeometry::from_stroke(
        Point { x_nm: 0, y_nm: 0 },
        Point { x_nm: 0, y_nm: 5_000_000 },
        Point { x_nm: 0, y_nm: -5_000_000 },
        Direction::Clockwise,
        250_000,
    )
    .unwrap();
    let mut arc_atoms = Vec::new();
    contour_atoms(&Contour::from_arc(arc), &mut arc_atoms).unwrap();
    assert_eq!(arc_atoms.len(), 1);

    // Case 1: notch x in [1, 2], y in [0, 10] hides the near end (0, 5) from track (3, 1)-(4, 1),
    // while the straight path to the far end (0, -5) is clear: hypot(3, 6) - 0.25 = 6.458203932 mm.
    let board = surface(&[(-10.0, -10.0), (20.0, -10.0), (20.0, 10.0), (2.0, 10.0), (2.0, 0.0), (1.0, 0.0), (1.0, 10.0), (-10.0, 10.0)]);
    let trk = [track(3.0, 4.0, 1.0, 0.25)];
    let expected_direct = (3.0 * MM).hypot(6.0 * MM) - 250_000.0;
    let direct_res = measure(&board, &trk, &arc_atoms, &mut budget()).unwrap().unwrap();
    assert_eq!(direct_res.route, Route::Direct);
    assert!((direct_res.distance_nm - expected_direct).abs() < 1e-3, "{direct_res:?} vs {expected_direct}");
    assert_eq!(reported_nm(direct_res.distance_nm), 6_458_203);
    assert_eq!(measure(&board, &arc_atoms, &trk, &mut budget()).unwrap().unwrap(), direct_res);

    // Control without the notch: straight across to the near end (0, 5) is 4.75 mm.
    let open_board = surface(&[(-10.0, -10.0), (20.0, -10.0), (20.0, 10.0), (-10.0, 10.0)]);
    let open_res = measure(&open_board, &trk, &arc_atoms, &mut budget()).unwrap().unwrap();
    assert_eq!(open_res.route, Route::Direct);
    assert_eq!(reported_nm(open_res.distance_nm), 4_750_000);

    // Case 2: a second notch x in [3, 4] from y = -10 up to y = 1 hides track (10, 1)-(12, 1),
    // forcing turns at (4, 1) and (3, 1); from (3, 1) the near arc end is blocked and the far end
    // is visible: (6 - 0.125) + 1 + (hypot(3, 6) - 0.125) = 13.458203932 mm.
    let two_pts = [
        (-10.0, -10.0),
        (3.0, -10.0),
        (3.0, 1.0),
        (4.0, 1.0),
        (4.0, -10.0),
        (20.0, -10.0),
        (20.0, 10.0),
        (2.0, 10.0),
        (2.0, 0.0),
        (1.0, 0.0),
        (1.0, 10.0),
        (-10.0, 10.0),
    ];
    let two = surface(&two_pts);
    let far_trk = [track(10.0, 12.0, 1.0, 0.25)];
    let expected_corner = 7.0 * MM + (3.0 * MM).hypot(6.0 * MM) - 250_000.0;
    let corner_res = measure(&two, &far_trk, &arc_atoms, &mut budget()).unwrap().unwrap();
    assert_eq!(corner_res.route, Route::AroundBoardEdge);
    assert!((corner_res.distance_nm - expected_corner).abs() < 1e-3, "{corner_res:?} vs {expected_corner}");
    assert_eq!(reported_nm(corner_res.distance_nm), 13_458_203);
    assert_eq!(measure(&two, &arc_atoms, &far_trk, &mut budget()).unwrap().unwrap(), corner_res);

    // Arc-to-arc: a second arc (centre (7, 2), radius 5 mm, from (7, -3) clockwise through (12, 2)
    // to (3, 5)) has its strictly nearest end (3, 5) blocked at 2.75 mm by the notch while its
    // far end (7, -3) sees (0, -5) directly at hypot(7, 2) - 0.25 = 7.030109 mm (shorter than the
    // 10.948 mm detour around the notch).
    let arc_right = ArcGeometry::from_stroke(
        Point { x_nm: 7_000_000, y_nm: 2_000_000 },
        Point { x_nm: 7_000_000, y_nm: -3_000_000 },
        Point { x_nm: 3_000_000, y_nm: 5_000_000 },
        Direction::Clockwise,
        250_000,
    )
    .unwrap();
    let mut right_atoms = Vec::new();
    contour_atoms(&Contour::from_arc(arc_right), &mut right_atoms).unwrap();
    let expected_arc_arc = (7.0 * MM).hypot(2.0 * MM) - 250_000.0;
    let arc_arc_res = measure(&board, &arc_atoms, &right_atoms, &mut budget()).unwrap().unwrap();
    assert_eq!(arc_arc_res.route, Route::Direct);
    assert!((arc_arc_res.distance_nm - expected_arc_arc).abs() < 1e-3, "{arc_arc_res:?} vs {expected_arc_arc}");
    assert_eq!(reported_nm(arc_arc_res.distance_nm), 7_030_109);
}

/// Command-level regression: when a board notch hides an arc track's nearest end while its far
/// end is directly visible below the 7 mm limit (6.458203 mm), the command reports the direct
/// distance and emits the below-limit finding identically over MCP and desktop.
#[test]
fn command_arc_with_blocked_nearest_end_reports_below_limit_finding() {
    use crate::board::arc::{ArcTrack, SET_ARCS};

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..4 {
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm":index * 10_000_000,"y_nm":0}));
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = basic_components("resistor-0402").unwrap();
    let positions = [(-6_000_000, 5_000_000), (-8_000_000, 5_000_000), (10_000_000, 1_000_000), (14_000_000, 1_000_000)];
    for (index, (_, component)) in symbols.iter().enumerate() {
        apply(
            &mut session,
            ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(
            &mut session,
            PLACE_ASSIGNED_FOOTPRINT,
            json!({"component":format!("component-{component}"),"x_nm":positions[index].0,"y_nm":positions[index].1}),
        );
    }
    for (from, to) in [(0, 1), (2, 3)] {
        apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[from].0,"terminal":"1"},"to":{"symbol":symbols[to].0,"terminal":"1"}}));
    }
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));

    let mains = class(&mut session, "Mains");
    let selv = class(&mut session, "SELV");
    assign(&mut session, 0, "1", &[mains]);
    assign(&mut session, 2, "1", &[selv]);
    apply(&mut session, SET_REQUIREMENT, json!({"class_a":mains,"class_b":selv,"requirement":{"insulation":"basic"}}));

    let front = copper_layers(&session)[0];
    let mains_pad = pad(&session, 0, "1");
    let selv_pad = pad(&session, 2, "1");
    // Mains track connects to the near end (0, 5) of the semicircle arc behind the notch.
    route(&mut session, front, &[mains_pad, at(0, 5_000_000)]).unwrap();
    // SELV track runs to (3, 1) on the right side of the notch.
    route(&mut session, front, &[selv_pad, at(3_000_000, 1_000_000)]).unwrap();
    let board = view(&session).target.board;
    let arc = ArcTrack {
        id: Uuid::from_u128(0xA4C2),
        layer: front,
        width_nm: crate::board::track::DEFAULT_WIDTH_NM,
        center: at(0, 0),
        start: at(0, 5_000_000),
        end: at(0, -5_000_000),
        direction: Direction::Clockwise,
    };
    apply(&mut session, SET_ARCS, json!({"board":board,"arcs":[arc]}));

    let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({
            "layer": outline_layer,
            "closed": true,
            "points": [
                at(-10_000_000, -10_000_000),
                at(20_000_000, -10_000_000),
                at(20_000_000, 10_000_000),
                at(2_000_000, 10_000_000),
                at(2_000_000, 0),
                at(1_000_000, 0),
                at(1_000_000, 10_000_000),
                at(-10_000_000, 10_000_000),
            ],
        }),
    );

    let limits = json!([{"class_a":mains,"class_b":selv,"required_creepage_nm":7_000_000}]);
    let report = measure_command(&mut session, json!({"layer":front,"limits":limits})).unwrap();
    let face = &report["pairs"][0]["faces"][0];
    assert_eq!(face["state"], "measured", "{report}");
    assert_eq!(face["route"], "direct", "{report}");
    assert_eq!(face["distance_nm"], 6_458_203, "{report}");
    assert_eq!(face["below_required_creepage"], true, "{report}");
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert!(findings[0]["message"].as_str().unwrap().contains("surface path 6.458203 mm of 7 mm required creepage"), "{report}");
    assert_eq!(session.project().unwrap().measure_surface_paths(&json!({"layer":front,"limits":limits})).unwrap(), report);
}

/// Disjoint outer contours near an inward-bowing curved edge stay separate outer surfaces:
/// Piece 0's arc bows left to x = -80 nm (single chord on x = 0 within 98 nm sagitta) while
/// Piece 1's tip at x = -40 or 0 nm makes its sides cross or touch the chord. Both groups 3 mm apart on
/// Piece 1 yield a 3 mm of 4 mm finding (`cut_outs_ignored: 0`); groups split across Piece 0 and
/// Piece 1 (with copper reaching 20 nm inside its tip) yield `no_surface_path` with zero findings rather
/// than clipping into Piece 0's unrefined chord.
#[test]
fn curved_disjoint_outer_pieces_keep_nesting_and_prevent_chord_bridging() {
    let add_pieces = |session: &mut Session, reverse: bool, tip: i64| {
        let layer = view(session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let mut piece0 =
            [at(-20_000_000, -10_000_000), at(0, -10_000_000), at(0, -100_000), at(0, 100_000), at(0, 10_000_000), at(-20_000_000, 10_000_000)];
        let (edge, direction) = if reverse {
            piece0.reverse();
            (piece0.len() - 4, "clockwise")
        } else {
            (2, "counterclockwise")
        };
        let arcs = json!([{"edge":edge,"center":at(62_500_000, 0),"direction":direction}]);
        let mut piece1 = [at(tip, 0), at(100_000, -100_000), at(25_000_000, -10_000_000), at(25_000_000, 10_000_000), at(100_000, 100_000)];
        if reverse {
            piece1[1..].reverse();
        }
        apply(session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":piece0,"arcs":arcs}));
        apply(session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":piece1}));
    };

    for (tip, reverse) in [(-40, false), (-40, true), (0, false), (0, true)] {
        // Case 1: both groups 3 mm apart on Piece 1 against a 4 mm required creepage limit.
        let (mut session, mains, selv) =
            classified_pair([at(15_000_000, -3_000_000), at(20_000_000, -3_000_000), at(15_000_000, 3_000_000), at(20_000_000, 3_000_000)]);
        let front = copper_layers(&session)[0];
        let mains_pad = pad(&session, 0, "1");
        let selv_pad = pad(&session, 2, "1");
        route(&mut session, front, &[mains_pad, at(12_000_000, mains_pad.y_nm), at(12_000_000, -1_625_000)]).unwrap();
        route(&mut session, front, &[selv_pad, at(12_000_000, selv_pad.y_nm), at(12_000_000, 1_625_000)]).unwrap();
        add_pieces(&mut session, reverse, tip);

        let (boards, cut_outs) = surfaces(view(&session), &mut budget()).unwrap();
        assert_eq!(boards.len(), 2);
        assert_eq!(cut_outs, 0);
        let left = boards.iter().find(|board| board.bounds[0] < -1_000_000.0).unwrap();
        assert!(!left.contains((-20.0, 0.0), &mut budget()).unwrap());
        assert!(!left.contains((-40.0, 0.0), &mut budget()).unwrap());
        // Tight budget covers nesting + first pass (11 subdivisions) but not the cross-contour retry.
        assert!(matches!(surfaces(view(&session), &mut Budget::new(95)), Err(CommandError::CapExceeded(_))));

        let limits = json!([{"class_a":mains,"class_b":selv,"required_creepage_nm":4_000_000}]);
        let report = measure_command(&mut session, json!({"layer":front,"limits":limits})).unwrap();
        assert_eq!(report["cut_outs_ignored"], 0, "{report}");
        let face = &report["pairs"][0]["faces"][0];
        assert_eq!(face["state"], "measured", "{report}");
        assert_eq!(face["route"], "direct", "{report}");
        assert_eq!(face["distance_nm"], 3_000_000, "{report}");
        assert_eq!(face["below_required_creepage"], true, "{report}");
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1, "{report}");
        assert!(findings[0]["message"].as_str().unwrap().contains("surface path 3 mm of 4 mm required creepage"), "{report}");
        assert_eq!(session.project().unwrap().measure_surface_paths(&json!({"layer":front,"limits":limits})).unwrap(), report);

        // Case 2: Mains on Piece 0, SELV on Piece 1. The round cap reaches x = -20 nm
        // in the crossing case, past the initial chord but 60 nm clear of the refined arc.
        let (mut session, mains, selv) = classified_pair([at(-10_000_000, 0), at(-14_000_000, 0), at(15_000_000, 0), at(20_000_000, 0)]);
        let front = copper_layers(&session)[0];
        let selv_pad = pad(&session, 2, "1");
        route(&mut session, front, &[selv_pad, at(5_000_000, 0), at(tip + 125_020, 0)]).unwrap();
        add_pieces(&mut session, reverse, tip);

        let limits = json!([{"class_a":mains,"class_b":selv,"required_creepage_nm":4_000_000}]);
        let report = measure_command(&mut session, json!({"layer":front,"limits":limits})).unwrap();
        assert_eq!(report["cut_outs_ignored"], 0, "{report}");
        let face = &report["pairs"][0]["faces"][0];
        assert_eq!(face["state"], "no_surface_path", "{report}");
        assert!(face["distance_nm"].is_null() && face["route"].is_null(), "{report}");
        assert_eq!(face["below_required_creepage"], false, "{report}");
        assert_eq!(report["findings"], json!([]), "{report}");
        assert_eq!(session.project().unwrap().measure_surface_paths(&json!({"layer":front,"limits":limits})).unwrap(), report);
    }
}

/// An outer contour whose arc bows right to x = +80 nm (single chord on x = 0) encloses an inner
/// cut-out whose vertex 0 sits at (+40 nm, 0). True-arc nesting classifies the inner contour as
/// an ignored cut-out (`cut_outs_ignored: 1`) instead of promoting it to an outer board surface.
#[test]
fn curved_outer_contour_classifies_cutout_inside_arc_sagitta_as_inner() {
    for reverse in [false, true] {
        let (mut session, mains, selv) =
            classified_pair([at(-15_000_000, -3_000_000), at(-18_000_000, -3_000_000), at(-15_000_000, 3_000_000), at(-18_000_000, 3_000_000)]);
        let front = copper_layers(&session)[0];
        let mains_pad = pad(&session, 0, "1");
        let selv_pad = pad(&session, 2, "1");
        route(&mut session, front, &[mains_pad, at(-16_500_000, mains_pad.y_nm), at(-16_500_000, -1_625_000)]).unwrap();
        route(&mut session, front, &[selv_pad, at(-16_500_000, selv_pad.y_nm), at(-16_500_000, 1_625_000)]).unwrap();

        let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let mut outer =
            [at(-20_000_000, -10_000_000), at(0, -10_000_000), at(0, -100_000), at(0, 100_000), at(0, 10_000_000), at(-20_000_000, 10_000_000)];
        let (edge, direction) = if reverse {
            outer.reverse();
            (outer.len() - 4, "counterclockwise")
        } else {
            (2, "clockwise")
        };
        let arcs = json!([{"edge":edge,"center":at(-62_500_000, 0),"direction":direction}]);
        let mut cutout = [at(40, 0), at(-1_000_000, -1_000_000), at(-5_000_000, -1_000_000), at(-5_000_000, 1_000_000), at(-1_000_000, 1_000_000)];
        if reverse {
            cutout[1..].reverse();
        }
        apply(&mut session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":outer,"arcs":arcs}));
        apply(&mut session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":cutout}));

        let (boards, cut_outs) = surfaces(view(&session), &mut budget()).unwrap();
        assert_eq!(boards.len(), 1);
        assert_eq!(cut_outs, 1);

        let limits = json!([{"class_a":mains,"class_b":selv,"required_creepage_nm":4_000_000}]);
        let report = measure_command(&mut session, json!({"layer":front,"limits":limits})).unwrap();
        assert_eq!(report["cut_outs_ignored"], 1, "{report}");
        let face = &report["pairs"][0]["faces"][0];
        assert_eq!(face["state"], "measured", "{report}");
        assert_eq!(face["route"], "direct", "{report}");
        assert_eq!(face["distance_nm"], 3_000_000, "{report}");
        assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{report}");
        assert_eq!(session.project().unwrap().measure_surface_paths(&json!({"layer":front,"limits":limits})).unwrap(), report);
    }
}

/// Products of absolute coordinates at this offset round away the small piece's entire area.
#[test]
fn tiny_outer_piece_keeps_its_area_far_from_the_origin() {
    let start = 900_000_000.0;
    let end = start + 5.0;
    let piece = Surface::new(vec![(start, start), (end, start), (end, end), (start, end)]).unwrap();
    assert!(piece.contains((start + 2.0, start + 2.0), &mut budget()).unwrap());
    assert!(piece.reflex.is_empty());
}

/// A tiny disjoint outer piece lying wholly inside the circular segment between another piece's
/// inward-bowing arc (at x = -80 nm) and its initial chord (at x = 0) has no chord crossing on
/// pass 1, yet cross-contour refinement detects the flattened enclosure and refines the arc so
/// the two flattened outer surfaces stay disjoint.
#[test]
fn disjoint_outer_piece_wholly_inside_chord_sagitta_refines_arc() {
    let (mut session, mains, selv) = classified_pair([at(-10_000_000, 0), at(-14_000_000, 0), at(10_000_000, 0), at(14_000_000, 0)]);
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let piece0 = [at(-20_000_000, -10_000_000), at(0, -10_000_000), at(0, -100_000), at(0, 100_000), at(0, 10_000_000), at(-20_000_000, 10_000_000)];
    let arcs = json!([{"edge":2,"center":at(62_500_000, 0),"direction":"counterclockwise"}]);
    let sliver = [at(-60, 0), at(-10, -20), at(-10, 20)];
    apply(&mut session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":piece0,"arcs":arcs}));
    apply(&mut session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":sliver}));

    let (boards, cut_outs) = surfaces(view(&session), &mut budget()).unwrap();
    assert_eq!(boards.len(), 2);
    assert_eq!(cut_outs, 0);
    let left = boards.iter().find(|board| board.bounds[0] < -1_000_000.0).unwrap();
    assert!(!left.contains((-60.0, 0.0), &mut budget()).unwrap());
    let report = measure_command(&mut session, json!({"class_a":mains,"class_b":selv})).unwrap();
    assert_eq!(report["cut_outs_ignored"], 0, "{report}");
}

/// Facing outward-bowing and inward-bowing arcs on two disjoint outer pieces (chords 50 nm
/// apart, true arcs 50 nm apart) refine the inward-bowing piece's chord so it cannot enter
/// the other piece's true interior and falsely bridge copper across the air gap.
#[test]
fn facing_curved_disjoint_pieces_refine_chord_crossing_true_arc() {
    let (mut session, mains, selv) = classified_pair([at(-10_000_000, 0), at(-14_000_000, 0), at(15_000_000, 0), at(20_000_000, 0)]);
    let front = copper_layers(&session)[0];
    let mains_pad = pad(&session, 0, "1");
    // Mains track stays strictly inside Piece 0's true outward arc (x = +80 nm), reaching x = +65 nm.
    route(&mut session, front, &[mains_pad, at(mains_pad.x_nm, -2_000_000), at(-5_000_000, -2_000_000), at(-5_000_000, 0), at(-124_935, 0)]).unwrap();
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    // Piece 0: outward-bowing arc from (0, -100_000) to (0, 100_000) peaking at x = +80 nm (chord at x = 0).
    let piece0 = [at(-20_000_000, -10_000_000), at(0, -10_000_000), at(0, -100_000), at(0, 100_000), at(0, 10_000_000), at(-20_000_000, 10_000_000)];
    let arcs0 = json!([{"edge":2,"center":at(-62_500_000, 0),"direction":"clockwise"}]);
    // Piece 1: inward-bowing arc from (50, 100_000) to (50, -100_000) bowing right to x = +130 nm (chord at x = +50 nm).
    let piece1 =
        [at(50, 10_000_000), at(50, 100_000), at(50, -100_000), at(50, -10_000_000), at(25_000_000, -10_000_000), at(25_000_000, 10_000_000)];
    let arcs1 = json!([{"edge":1,"center":at(-62_499_950, 0),"direction":"counterclockwise"}]);
    apply(&mut session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":piece0,"arcs":arcs0}));
    apply(&mut session, ADD_DRAWING, json!({"layer":layer,"closed":true,"points":piece1,"arcs":arcs1}));

    let (boards, cut_outs) = surfaces(view(&session), &mut budget()).unwrap();
    assert_eq!(boards.len(), 2);
    assert_eq!(cut_outs, 0);
    let right = boards.iter().find(|board| board.bounds[2] > 1_000_000.0).unwrap();
    assert!(!right.contains((65.0, 0.0), &mut budget()).unwrap());
    let limits = json!([{"class_a":mains,"class_b":selv,"required_creepage_nm":4_000_000}]);
    let report = measure_command(&mut session, json!({"layer":front,"limits":limits})).unwrap();
    assert_eq!(report["cut_outs_ignored"], 0, "{report}");
    assert_eq!(report["pairs"][0]["faces"][0]["state"], "no_surface_path", "{report}");
    assert_eq!(report["findings"], json!([]), "{report}");
}

/// Facing outward-bowing and inward-bowing arcs on a single closed outer contour (forming a
/// 50 nm concave notch whose chords at x = 0 and x = +50 nm do not meet) refine the inward-bowing
/// arc whose chord crosses the other true arc of its own contour. On-board Mains copper reaching
/// x = +65 nm cannot clip across the air gap into the opposite lobe, so both windings measure an
/// `around_board_edge` detour over 10 mm with zero findings at 4 mm, and a tight budget covering
/// pass 1 plus the same-contour arc scan refuses the retry.
#[test]
fn facing_curved_single_contour_notch_refines_chord_crossing_true_arc() {
    for reverse in [false, true] {
        let (mut session, mains, selv) = classified_pair([at(-10_000_000, 0), at(-14_000_000, 0), at(15_000_000, 0), at(20_000_000, 0)]);
        let front = copper_layers(&session)[0];
        let mains_pad = pad(&session, 0, "1");
        let selv_pad = pad(&session, 2, "1");
        // Mains cap reaches x = +65 nm (15 nm inside true left arc at x = +80 nm); SELV cap reaches x = +3 mm.
        route(&mut session, front, &[mains_pad, at(mains_pad.x_nm, -2_000_000), at(-5_000_000, -2_000_000), at(-5_000_000, 0), at(-124_935, 0)])
            .unwrap();
        route(&mut session, front, &[selv_pad, at(selv_pad.x_nm, -2_000_000), at(5_000_000, -2_000_000), at(5_000_000, 0), at(3_125_000, 0)])
            .unwrap();

        let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let mut points = [
            at(-20_000_000, -10_000_000),
            at(0, -10_000_000),
            at(0, -100_000),
            at(0, 100_000),
            at(0, 5_000_000),
            at(50, 5_000_000),
            at(50, 100_000),
            at(50, -100_000),
            at(50, -10_000_000),
            at(25_000_000, -10_000_000),
            at(25_000_000, 12_000_000),
            at(-20_000_000, 12_000_000),
        ];
        let arcs = if reverse {
            points.reverse();
            json!([
                {"edge": points.len() - 4, "center": at(-62_500_000, 0), "direction": "counterclockwise"},
                {"edge": points.len() - 8, "center": at(-62_499_950, 0), "direction": "clockwise"},
            ])
        } else {
            json!([
                {"edge": 2, "center": at(-62_500_000, 0), "direction": "clockwise"},
                {"edge": 6, "center": at(-62_499_950, 0), "direction": "counterclockwise"},
            ])
        };
        apply(&mut session, ADD_DRAWING, json!({"layer": layer, "closed": true, "points": points, "arcs": arcs}));

        // Tight budget covers outer_contours (1) + pass 1 subdivisions/pairs (78) + same-contour
        // arc scan (12 + 24) = 115, but not the refinement retry.
        assert!(matches!(surfaces(view(&session), &mut Budget::new(115)), Err(CommandError::CapExceeded(_))));

        let (boards, cut_outs) = surfaces(view(&session), &mut budget()).unwrap();
        assert_eq!(boards.len(), 1);
        assert_eq!(cut_outs, 0);
        assert!(!boards[0].contains((65.0, 0.0), &mut budget()).unwrap());
        assert!(!boards[0].sees((-124_935.0, 0.0), (3_000_000.0, 0.0), &mut budget()).unwrap());

        let limits = json!([{"class_a": mains, "class_b": selv, "required_creepage_nm": 4_000_000}]);
        let report = measure_command(&mut session, json!({"layer": front, "limits": limits})).unwrap();
        assert_eq!(report["cut_outs_ignored"], 0, "{report}");
        let face = &report["pairs"][0]["faces"][0];
        assert_eq!(face["state"], "measured", "{report}");
        assert_eq!(face["route"], "around_board_edge", "{report}");
        assert!(face["distance_nm"].as_i64().unwrap() > 10_000_000, "{report}");
        assert_eq!(face["below_required_creepage"], false, "{report}");
        assert_eq!(report["findings"], json!([]), "{report}");
        assert_eq!(session.project().unwrap().measure_surface_paths(&json!({"layer": front, "limits": limits})).unwrap(), report);
    }
}

/// A verified net-tie bridge carries no independent electrical net, but inherits spacing classes
/// from its member nets. Its copper participates once per matching requested class on its own
/// outer face only, giving the exact 3 mm of 4 mm finding on the bridge face while leaving the
/// opposite face at the 4.2 mm pad-to-track gap with zero findings.
#[test]
fn verified_net_tie_bridge_is_measured_on_its_face_only() {
    use crate::board::{
        definition::{CopperBinding, PadShape, USER_ARTWORK_FORMAT},
        pad_groups::Group,
        track::ADD_VIA,
        user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
    };
    use crate::library_graphics::{Fill, Geometry, Graphic};

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    for index in 0..4 {
        apply(&mut session, PLACE_RESISTOR, json!({"x_nm": index * 10_000_000, "y_nm": 0}));
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let tie_def = basic_components("resistor-0603").unwrap();
    let other_def = basic_components("resistor-0402").unwrap();
    let placements = [at(0, 0), at(-15_000_000, -10_000_000), at(15_000_000, 10_000_000), at(20_000_000, 10_000_000)];
    for (index, ((_, component), position)) in symbols.iter().zip(placements).enumerate() {
        let def = if index == 0 { &tie_def } else { &other_def };
        apply(
            &mut session,
            ASSIGN_FOOTPRINT,
            json!({
                "component": format!("component-{component}"),
                "library": def.library,
                "definition": def.id,
                "definition_revision": def.revision,
                "mapping": {"1": "1", "2": "2"},
            }),
        );
        let placement = json!({"component": format!("component-{component}"), "x_nm": position.x_nm, "y_nm": position.y_nm});
        apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, placement);
    }
    // Two distinct member nets on the net-tie footprint (R1.1-R2.1 and R1.2-R2.2) plus one SELV net.
    for (from, to, pin) in [(0, 1, "1"), (0, 1, "2"), (2, 3, "1")] {
        let link = json!({"from": {"symbol": symbols[from].0, "terminal": pin}, "to": {"symbol": symbols[to].0, "terminal": pin}});
        apply(&mut session, CONNECT_PINS, link);
    }
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2, "resolve_existing_footprints": true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));

    let mains = class(&mut session, "Mains");
    let selv = class(&mut session, "SELV");
    let aux = class(&mut session, "Aux");
    assign(&mut session, 0, "1", &[mains]);
    assign(&mut session, 0, "2", &[mains, aux]);
    assign(&mut session, 2, "1", &[selv]);
    apply(&mut session, SET_REQUIREMENT, json!({"class_a": mains, "class_b": selv, "requirement": {"insulation": "basic"}}));

    // Customize only R1's resistor-0603 definition: two 0.6 mm square through-hole pads at (+/-1, 0) mm
    // and a solid net-tie bridge x = [-0.9, 0.9], y = [-1.5, 1.5] mm on its mounting (front) face.
    let mut project = session.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let tie_key = board.footprints().iter().find(|footprint| footprint.definition == "resistor-0603").unwrap().key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&tie_key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.to_owned();
    for (pad, x_nm) in definition.pads.iter_mut().zip([-1_000_000, 1_000_000]) {
        pad.center = at(x_nm, 0);
        pad.width_nm = 600_000;
        pad.height_nm = 600_000;
        pad.shape = PadShape::Rectangle;
        pad.corner_radius_nm = 0;
        pad.copper = CopperBinding::AllCopper;
        pad.drill_nm = Some(300_000);
    }
    definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "bridge".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: at(-900_000, -1_500_000), max: at(900_000, 1_500_000) },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    session.open_snapshot(project);

    let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let rect = [at(-25_000_000, -20_000_000), at(30_000_000, -20_000_000), at(30_000_000, 20_000_000), at(-25_000_000, 20_000_000)];
    apply(&mut session, ADD_DRAWING, json!({"layer": outline_layer, "closed": true, "points": rect}));

    let [front, back] = [copper_layers(&session)[0], copper_layers(&session)[1]];
    let selv_pad = pad(&session, 2, "1");
    // DEFAULT_WIDTH_NM = 250_000 (half-width 125_000), so centerline at y = 4.625 mm puts closest
    // edge at y = 4.5 mm: 3.0 mm from the bridge (y = 1.5 mm) and 4.2 mm from the pads (y = 0.3 mm).
    route(&mut session, front, &[selv_pad, at(selv_pad.x_nm, 4_625_000), at(-2_000_000, 4_625_000)]).unwrap();
    let via_at = at(selv_pad.x_nm, 8_000_000);
    apply(&mut session, ADD_VIA, json!({"at": via_at}));
    route(&mut session, back, &[via_at, at(selv_pad.x_nm, 4_625_000), at(-2_000_000, 4_625_000)]).unwrap();

    // Confirm the bridge has no electrical net of its own and stays on front copper only.
    let geometry = BoardGeometry::try_with_arcs(view(&session)).unwrap();
    let context = NetRules::new(view(&session), view(&session).effective_rules()).unwrap().unwrap().capture(view(&session), &geometry).unwrap();
    let bridge = (0..geometry.items.len()).find(|&index| geometry.is_tie_bridge(index)).unwrap();
    assert!(geometry.items[bridge].intended_nets.is_empty());
    assert!(context.object(bridge).is_none());
    assert_eq!(geometry.items[bridge].layers, vec![front]);

    let params = json!({"limits": [{"class_a": mains, "class_b": selv, "required_creepage_nm": 4_000_000}]});
    let before_revision = session.revision();
    let before_snapshot = session.snapshot().unwrap();
    let before_bytes = encode_documents(Arc::clone(&before_snapshot)).unwrap();
    let report = measure_command(&mut session, params.clone()).unwrap();
    assert_eq!(session.revision(), before_revision);
    assert!(Arc::ptr_eq(&before_snapshot, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);

    let mains_key = if report["pairs"][0]["class_a"] == json!(mains) { "copper_a" } else { "copper_b" };
    let faces = report["pairs"][0]["faces"].as_array().unwrap();
    assert_eq!(faces.len(), 2);
    assert_eq!(faces[0]["layer"], json!(front));
    assert_eq!(faces[0]["state"], "measured");
    assert_eq!(faces[0]["route"], "direct");
    assert_eq!(faces[0]["distance_nm"], 3_000_000, "{report}");
    assert_eq!(faces[0]["below_required_creepage"], true, "{report}");
    // 2 R1 pads + 2 R2 pads + 1 deduplicated bridge (not 2 despite both member nets in Mains).
    assert_eq!(faces[0][mains_key], 5, "{report}");

    assert_eq!(faces[1]["layer"], json!(back));
    assert_eq!(faces[1]["state"], "measured");
    assert_eq!(faces[1]["route"], "direct");
    assert_eq!(faces[1]["distance_nm"], 4_200_000, "front bridge must not leak to back: {report}");
    assert_eq!(faces[1]["below_required_creepage"], false, "{report}");
    // Only R1's 2 through-hole pads sit on back copper.
    assert_eq!(faces[1][mains_key], 2, "{report}");

    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert_eq!(findings[0]["layer"], json!(front));
    assert_eq!(findings[0]["distance_nm"], 3_000_000);
    assert_eq!(findings[0]["required_creepage_nm"], 4_000_000);
    assert!(findings[0]["message"].as_str().unwrap().contains("surface path 3 mm of 4 mm required creepage"), "{report}");
    assert_eq!(session.project().unwrap().measure_surface_paths(&params).unwrap(), report);

    // Move the bridge to the opposite (back) face: now back has the 3 mm finding and front has 4.2 mm.
    let mut project = session.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let definition = Arc::make_mut(board.definitions.get_mut(&tie_key).unwrap());
    let Artwork::Shape { layer: LayerRef::Copper { side, .. }, .. } = definition.layer_artwork.last_mut().unwrap() else {
        panic!("expected net-tie bridge artwork");
    };
    *side = LocalSide::Opposite;
    session.open_snapshot(project);

    let flipped = measure_command(&mut session, params.clone()).unwrap();
    let flipped_faces = flipped["pairs"][0]["faces"].as_array().unwrap();
    assert_eq!(flipped_faces[0]["distance_nm"], 4_200_000, "{flipped}");
    assert_eq!(flipped_faces[0]["below_required_creepage"], false, "{flipped}");
    assert_eq!(flipped_faces[0][mains_key], 4, "{flipped}");
    assert_eq!(flipped_faces[1]["distance_nm"], 3_000_000, "{flipped}");
    assert_eq!(flipped_faces[1]["below_required_creepage"], true, "{flipped}");
    assert_eq!(flipped_faces[1][mains_key], 3, "{flipped}");
    let flipped_findings = flipped["findings"].as_array().unwrap();
    assert_eq!(flipped_findings.len(), 1, "{flipped}");
    assert_eq!(flipped_findings[0]["layer"], json!(back));
    assert_eq!(flipped_findings[0]["distance_nm"], 3_000_000);
    assert_eq!(session.project().unwrap().measure_surface_paths(&params).unwrap(), flipped);
}
