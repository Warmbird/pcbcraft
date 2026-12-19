//! Surface paths on command-built boards, plus the geometric core on exact shapes.
use super::*;
use crate::{
    ADD_DRAWING, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR,
    board::{
        arc::Direction,
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
        track::tests::{copper_layers, route, view},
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
    Atom { a: (x0 * MM, y * MM), b: (x1 * MM, y * MM), radius: width_mm * MM / 2.0 }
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

/// The path bends at several reflex corners when one corner cannot see the other group.
#[test]
fn detour_chains_several_reflex_corners() {
    // A U-shaped board: the groups sit at the far ends of the two arms.
    let board = surface(&[(0.0, 0.0), (10.0, 0.0), (10.0, 20.0), (20.0, 20.0), (20.0, 0.0), (30.0, 0.0), (30.0, 30.0), (0.0, 30.0)]);
    let left = [Atom { a: (5.0 * MM, 2.0 * MM), b: (5.0 * MM, 2.0 * MM), radius: 0.0 }];
    let right = [Atom { a: (25.0 * MM, 2.0 * MM), b: (25.0 * MM, 2.0 * MM), radius: 0.0 }];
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

/// The first visible pair of a full sort of every capsule pair: the order the direct stage keeps.
fn direct_by_full_sort(board: &Surface, group_a: &[Atom], group_b: &[Atom]) -> Option<f64> {
    let mut all = Vec::new();
    for first in group_a {
        for second in group_b {
            let (distance, from, to) = closest_points(first.a, first.b, second.a, second.b);
            all.push((distance - first.radius - second.radius, from, to));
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
    let point = |x: f64, y: f64| Atom { a: (x * MM, y * MM), b: (x * MM, y * MM), radius: 0.0 };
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
    let many: Vec<Atom> = (0..15_000).map(|i| Atom { a: (f64::from(i), 0.0), b: (f64::from(i), 0.0), radius: 0.0 }).collect();
    assert!((many.len() as u64).pow(2) > STEP_BUDGET);
    let error = measure(&board, &many, &many, &mut budget()).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(_)), "{error:?}");
    let few = &many[..100];
    let error = measure(&board, few, few, &mut Budget::new(9_999)).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(_)), "every capsule pair is charged: {error:?}");
}

/// Reported distances round down, so a path a fraction of a nanometre under the requirement
/// still reads below it.
#[test]
fn reported_distances_round_down() {
    assert_eq!(reported_nm(3_999_999.6), 3_999_999);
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

/// Curved copper is covered by its chord capsules, with the full half width to spare.
#[test]
fn circular_copper_chords_cover_the_arc() {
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
    assert!(atoms.len() > 1);
    for step in 0..=90 {
        let angle = f64::from(step).to_radians();
        let on_arc = (5_000_000.0 * angle.cos(), 5_000_000.0 * angle.sin());
        let gap = atoms.iter().map(|atom| point_segment_distance(on_arc, atom.a, atom.b) - atom.radius).fold(f64::INFINITY, f64::min);
        assert!(gap <= -125_000.0, "the centreline at {step} degrees is covered with its half width: {gap}");
    }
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

fn fixture() -> Fixture {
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
