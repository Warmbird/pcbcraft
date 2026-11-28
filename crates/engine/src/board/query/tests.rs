use super::*;
use crate::{
    board::track::tests::{copper_layers, route, routed_fixture, view},
    persistence::encode_documents,
    schematic::Point,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Use the shared engine catalog with a current revision and main's native label handles.
fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Look up a chooser target only while constructing a shared-command fixture.
fn via_target(session: &Session, name: &str) -> Value {
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let net = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap();
    json!({"kind":"derived","anchor":net["anchor"]})
}

/// Build two routed layers with an accepted-net via, different-net via and unassigned via.
/// The inherited fixture has two accepted nets; the separate explicit intent supplies a third.
fn fixture() -> Session {
    let mut session = routed_fixture();
    edit(&mut session, crate::net_labels::ADD, json!({"name":"OTHER","style":"global","x_nm":-50_000_000,"y_nm":0}));
    for (name, x_nm) in [("ACCEPTED", -30_000_000), ("OTHER", -22_000_000)] {
        let target = via_target(&session, name);
        edit(&mut session, crate::ADD_VIA, json!({"at":{"x_nm":x_nm,"y_nm":-30_000_000},"target":target}));
    }
    edit(&mut session, crate::ADD_VIA, json!({"at":{"x_nm":-19_000_000,"y_nm":-30_000_000}}));
    let [front, back] = copper_layers(&session).try_into().unwrap();
    let at = |x_nm| Point { x_nm, y_nm: -30_000_000 };
    route(&mut session, front, &[at(-30_000_000), at(-27_000_000)]).unwrap();
    route(&mut session, back, &[at(-30_000_000), at(-32_000_000)]).unwrap();
    route(&mut session, front, &[at(-22_000_000), at(-24_000_000)]).unwrap();
    session
}

/// Circular copper must never be omitted from a successful query's rows or net projection.
#[test]
fn board_query_refuses_arcs_without_returning_partial_matches() {
    let mut session = fixture();
    let target = view(&session).target;
    let layer = copper_layers(&session)[0];
    assert!(!session.query_board_objects(target, "true").unwrap().objects().is_empty());
    edit(
        &mut session,
        super::super::arc::SET_ARCS,
        json!({"board":target.board,"arcs":[{
            "id":Uuid::from_u128(123),"layer":layer,"width_nm":200_000,
            "center":{"x_nm":0,"y_nm":0},"start":{"x_nm":1_000_000,"y_nm":0},
            "end":{"x_nm":0,"y_nm":1_000_000},"direction":"clockwise"
        }]}),
    );
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    for query in ["true", "kind = \"arc\"", "net = \"ACCEPTED\"", "inside(rect(0, 0, 2000000, 2000000))"] {
        let error = session.query_board_objects(target, query).unwrap_err();
        assert_eq!(error, Error::UnsupportedGeometry);
        assert_eq!(error.to_string(), super::super::arc::UNSUPPORTED);
    }
    assert_eq!(session.query_board_objects(target, "net_class = \"X\"").unwrap_err(), Error::UnsupportedPredicate { offset: 0 });
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
}

/// Create an authored label and return the endpoint token used by shared wiring commands.
fn label(session: &mut Session, name: &str, x_nm: i64) -> String {
    edit(session, crate::net_labels::ADD, json!({"name":name,"style":"global","x_nm":x_nm,"y_nm":0}));
    session.project().unwrap().net_labels().iter().find(|label| label.name == name).unwrap().object_id()
}

/// Place an assigned via away from other copper and route one segment through its center.
/// Return the two authored identities, independently of any name reported by board inspection.
fn assigned_copper(session: &mut Session, name: &str, x_nm: i64) -> BTreeSet<ObjectMatch> {
    let at = Point { x_nm, y_nm: -30_000_000 };
    let target = via_target(session, name);
    edit(session, crate::ADD_VIA, json!({"at":at,"target":target}));
    let layer = copper_layers(session)[0];
    route(session, layer, &[at, Point { x_nm: x_nm + 2_000_000, ..at }]).unwrap();
    let board = view(session);
    let track = board.tracks().iter().find(|track| track.start == at || track.end == at).unwrap();
    let via = board.vias().iter().find(|via| via.at == at).unwrap();
    BTreeSet::from([ObjectMatch { kind: ObjectKind::Track, id: track.id }, ObjectMatch { kind: ObjectKind::Via, id: via.id }])
}

/// Compare the complete match list with exact authored identities, including duplicate refusal.
fn assert_net(session: &Session, name: &str, expected: &BTreeSet<ObjectMatch>) {
    let result = session.query_board_objects(view(session).target, &format!("net = {}", json!(name))).unwrap();
    assert_eq!(result.objects().len(), expected.len());
    assert_eq!(&result.objects().iter().copied().collect::<BTreeSet<_>>(), expected);
}

/// Before acceptance, label-only intent shares its electrical row and remains selectable for classes.
#[test]
fn live_label_only_via_uses_its_electrical_row() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    assert!(session.project().unwrap().board.baseline.is_none());
    label(&mut session, "OTHER", -50_000_000);
    let expected = assigned_copper(&mut session, "OTHER", -30_000_000);
    assert_net(&session, "OTHER", &expected);
    let board = view(&session);
    let address = board.vias()[0].net_assignment.unwrap();
    let target = crate::nets::ClassTarget::Persistent { project: address.project, scope: address.scope, net: address.net };
    for object in expected {
        assert_eq!(board.net_class_target_for_copper(&object.id.to_string()).unwrap().as_ref(), Some(&target));
    }
}

/// A pending name neither shadows the accepted net nor becomes a selector until a via uses it.
#[test]
fn unassigned_registry_names_do_not_shadow_accepted_nets() {
    let mut session = routed_fixture();
    let expected = assigned_copper(&mut session, "ACCEPTED", -30_000_000);
    let original = session.project().unwrap().net_labels().iter().find(|label| label.name == "ACCEPTED").unwrap();
    let rename = json!({"id":original.object_id(),"name":"RENAMED","style":"global","x_nm":original.at.x_nm,"y_nm":original.at.y_nm});
    edit(&mut session, crate::net_labels::SET, rename);
    label(&mut session, "ACCEPTED", -50_000_000);
    label(&mut session, "UNASSIGNED", -55_000_000);
    for name in ["ACCEPTED", "UNASSIGNED"] {
        let target = via_target(&session, name);
        edit(&mut session, crate::nets::PROMOTE, json!({"anchor":target["anchor"]}));
    }
    assert_net(&session, "ACCEPTED", &expected);
    for name in ["RENAMED", "UNASSIGNED"] {
        assert_eq!(
            session.query_board_objects(view(&session).target, &format!("net = {}", json!(name))).unwrap_err(),
            Error::UnknownValue { field: TextField::Net, value: name.into(), offset: 0 }
        );
    }
    let distinct = assigned_copper(&mut session, "ACCEPTED", -22_000_000);
    assert!(distinct.is_disjoint(&expected));
    assert_eq!(
        session.query_board_objects(view(&session).target, "net = \"ACCEPTED\"").unwrap_err(),
        Error::AmbiguousValue { field: TextField::Net, value: "ACCEPTED".into(), offset: 0 }
    );
}

/// A live explicit-only identity contributes all its authored names, not just its display name.
#[test]
fn explicit_only_via_on_accepted_board_resolves_secondary_alias() {
    let mut session = routed_fixture();
    let primary = label(&mut session, "EXPLICIT", -50_000_000);
    let alias = label(&mut session, "SECONDARY", -55_000_000);
    edit(&mut session, crate::DRAW_WIRE, json!({"from":{"net_label":primary},"to":{"net_label":alias},"bends":[]}));
    let expected = assigned_copper(&mut session, "EXPLICIT", -30_000_000);
    for name in ["EXPLICIT", "SECONDARY"] {
        assert_net(&session, name, &expected);
    }
}

/// Compare stable IDs with a hand filter of inspected track layers and via nets. Also check
/// authored coordinates so that an accidentally empty or mislabeled inspection cannot pass.
#[test]
fn query_by_net_and_layer_matches_hand_filtered_board() {
    let session = fixture();
    let board = view(&session);
    let inspection = session.inspect();
    let data = &inspection["project"]["boards"][0];
    let track_nets = board.copper_nets().unwrap();
    for layer_id in copper_layers(&session) {
        let name = board.layers().into_iter().find(|layer| layer.id == layer_id).unwrap().name;
        let text = format!("net = \"ACCEPTED\" and layer = {}", json!(name));
        let read = session.query_board_objects(board.target, &text).unwrap();
        let mut expected = BTreeSet::new();
        for track in data["tracks"].as_array().unwrap() {
            let id: Uuid = serde_json::from_value(track["id"].clone()).unwrap();
            if track["layer"] == json!(layer_id) && track_nets.get(&id).is_some_and(|name| name == "ACCEPTED") {
                expected.insert(ObjectMatch { kind: ObjectKind::Track, id });
            }
        }
        for via in data["vias"].as_array().unwrap() {
            if via["net"] == "ACCEPTED" {
                expected.insert(ObjectMatch { kind: ObjectKind::Via, id: serde_json::from_value(via["id"].clone()).unwrap() });
            }
        }
        let track = board.tracks().iter().find(|track| track.layer == layer_id && track.start.x_nm == -30_000_000).unwrap();
        let via = board.vias().iter().find(|via| via.at.x_nm == -30_000_000).unwrap();
        assert_eq!(
            expected,
            BTreeSet::from([ObjectMatch { kind: ObjectKind::Track, id: track.id }, ObjectMatch { kind: ObjectKind::Via, id: via.id }])
        );
        assert_eq!((read.board(), read.revision()), (board.target, session.revision()));
        assert_eq!(read.objects().len(), expected.len());
        assert_eq!(read.objects().iter().copied().collect::<BTreeSet<_>>(), expected);
    }
    assert!(session.query_board_objects(board.target, "kind = \"arc\"").unwrap().objects().is_empty());
}

/// At this baseline no command creates native arcs. Probe the same bound filter with positive
/// and negative synthetic arc rows, without writing a fake arc into a board document.
#[test]
fn synthetic_arc_projection_matches_hand_filter() {
    let session = fixture();
    let board = view(&session);
    let layers = copper_layers(&session);
    let name = board.layers().into_iter().find(|layer| layer.id == layers[0]).unwrap().name;
    let text = format!("(kind = \"track\" or kind = \"arc\" or kind = \"via\") and layer = {} and not net != \"ACCEPTED\"", json!(name));
    let parsed = query::parse(&text).unwrap();
    let (nets, intent) = net_catalog(board);
    let accepted = nets.resolve(TextField::Net, "ACCEPTED", 0).unwrap();
    let other = nets.resolve(TextField::Net, "OTHER", 0).unwrap();
    let mut context = Context { board, layers: Catalog::default(), nets: Some((nets, intent)), has_area: false };
    context.layers.insert(name, layers[0]);
    let filter = context.bind(&parsed.expression).unwrap();
    let samples = [
        (ObjectKind::Track, 1, &layers[..1], Some(accepted)),
        (ObjectKind::Arc, 2, &layers[..1], Some(accepted)),
        (ObjectKind::Arc, 3, &layers[1..], Some(accepted)),
        (ObjectKind::Arc, 4, &layers[..1], Some(other)),
        (ObjectKind::Via, 5, layers.as_slice(), Some(accepted)),
        (ObjectKind::Via, 6, layers.as_slice(), None),
    ];
    let actual = matching(
        &filter,
        samples.into_iter().map(|(kind, id, layers, net)| Row { object: ObjectMatch { kind, id: Uuid::from_u128(id) }, layers, net, contour: None }),
    );
    let expected: Vec<_> = samples
        .into_iter()
        .filter(|(_, _, on, net)| on.contains(&layers[0]) && *net == Some(accepted))
        .map(|(kind, id, _, _)| ObjectMatch { kind, id: Uuid::from_u128(id) })
        .collect();
    assert_eq!(actual, expected);
    assert!(actual.contains(&ObjectMatch { kind: ObjectKind::Arc, id: Uuid::from_u128(2) }));
}

/// An exact, unambiguous name may be repeated for the same identity, but collisions refuse.
#[test]
fn repeated_aliases_never_glue_distinct_memberships() {
    let mut catalog = Catalog::default();
    catalog.insert("Local".into(), 1);
    catalog.insert("Local".into(), 1);
    assert_eq!(catalog.resolve(TextField::Net, "Local", 0), Ok(1));
    catalog.insert("Local".into(), 2);
    catalog.insert("Local".into(), 1);
    assert_eq!(catalog.resolve(TextField::Net, "Local", 7), Err(Error::AmbiguousValue { field: TextField::Net, value: "Local".into(), offset: 7 }));
}

/// Invalid requests return no partial result even in an unvisited boolean branch.
#[test]
fn unknown_targets_names_and_unsupported_predicates_are_refused() {
    let session = fixture();
    let target = view(&session).target;
    for bad in [BoardTarget { board: Uuid::nil(), ..target }, BoardTarget { project: Uuid::nil(), ..target }] {
        assert!(matches!(session.query_board_objects(bad, "true"), Err(Error::UnknownBoard)));
    }
    assert!(matches!(Session::default().query_board_objects(target, "true"), Err(Error::UnknownBoard)));
    for (prefix, field, bad) in
        [("true or ", TextField::Net, "accepted"), ("false and ", TextField::Layer, "Nonesuch"), ("", TextField::Kind, "triangle")]
    {
        let selector = match field {
            TextField::Net => "net",
            TextField::Layer => "layer",
            _ => "kind",
        };
        let query = format!("{prefix}{selector} = \"{bad}\"");
        assert_eq!(session.query_board_objects(target, &query).unwrap_err(), Error::UnknownValue { field, value: bad.into(), offset: prefix.len() });
    }
    for unsupported in
        ["net_class = \"Signal\"", "part_reference = \"R1\"", "part_group = \"Analog\"", "footprint = \"0402\"", "property(\"width_nm\") > 5"]
    {
        assert_eq!(session.query_board_objects(target, &format!("true or {unsupported}")).unwrap_err(), Error::UnsupportedPredicate { offset: 8 });
    }
    let expression = "net = \"電源\" and )";
    let Error::Syntax(error) = session.query_board_objects(target, expression).unwrap_err() else { panic!("expected syntax diagnostic") };
    assert_eq!(error.offset, expression.find(')').unwrap());
}

/// Accept the parser's inclusive limits and refuse the next input before evaluating the board.
#[test]
fn engine_entry_keeps_the_parser_bounds() {
    let session = fixture();
    let target = view(&session).target;
    let bytes = format!("true{}", " ".repeat(query::MAX_QUERY_BYTES - 4));
    let depth = format!("{}true", "!".repeat(query::MAX_QUERY_DEPTH));
    let tokens = format!("!true{}", " or true".repeat((query::MAX_QUERY_TOKENS - 2) / 2));
    for (good, bad) in [(&bytes, format!("{bytes} ")), (&depth, format!("!{depth}")), (&tokens, format!("!{tokens}"))] {
        assert!(session.query_board_objects(target, good).is_ok());
        assert!(matches!(
            session.query_board_objects(target, &bad),
            Err(Error::Syntax(ParseError { kind: query::ParseErrorKind::LimitExceeded, .. }))
        ));
    }
}

/// The shared-command via grid distinguishes containment, closed tangency and corner false
/// positives from an overlapping broad-phase box. Compare exact stored UUIDs from grid points.
#[test]
fn rectangle_queries_match_literal_grid_sets() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    for x in 0..5 {
        for y in 0..5 {
            edit(
                &mut session,
                crate::ADD_VIA,
                json!({"at":{"x_nm":x*1_000_000,"y_nm":y*1_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}),
            );
        }
    }
    let board = view(&session);
    let grid: BTreeMap<_, _> = board.vias().iter().map(|via| ((via.at.x_nm / 1_000_000, via.at.y_nm / 1_000_000), via.id)).collect();
    assert_eq!(grid.len(), 25);
    let actual = |text: &str| {
        let result = session.query_board_objects(board.target, text).unwrap();
        assert!(result.objects().iter().all(|row| row.kind == ObjectKind::Via));
        let ids = result.objects().iter().map(|row| row.id).collect::<BTreeSet<_>>();
        assert_eq!(result.objects().len(), ids.len());
        ids
    };
    let ids = |points: &[(i64, i64)]| points.iter().map(|at| grid[at]).collect::<BTreeSet<_>>();
    let area = "rect(300000, 300000, 2300000, 2300000)";
    assert_eq!(actual(&format!("inside({area})")), ids(&[(1, 1), (1, 2), (2, 1), (2, 2)]));
    assert_eq!(actual(&format!("kind = \"via\" and touching({area})")), ids(&[(0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (2, 0), (2, 1), (2, 2)]));
    assert_eq!(actual(&format!("touching({area}) and not inside({area})")), ids(&[(0, 1), (0, 2), (1, 0), (2, 0)]));
    assert!(!actual(&format!("touching({area})")).contains(&grid[&(0, 0)]));
}

/// Use full track capsules: a crossing with both ends outside, an inside edge tangent,
/// an outside edge tangent, and a track that misses by half a nanometer.
#[test]
fn rectangle_queries_use_track_width_and_closed_contact() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let layer = copper_layers(&session)[0];
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let paths = [
        ([p(-1_000_000, 1_000_000), p(3_000_000, 1_000_000)], 250_000),
        ([p(125_000, 1_750_000), p(1_250_000, 1_750_000)], 250_000),
        ([p(2_125_000, 250_000), p(2_125_000, 650_000)], 250_000),
        ([p(2_125_001, 1_400_000), p(2_125_001, 1_500_000)], 250_001),
    ];
    for (points, width_nm) in paths {
        edit(&mut session, crate::ADD_TRACKS, json!({"layer":layer,"points":points,"width_nm":width_nm}));
    }
    let board = view(&session);
    assert_eq!(board.tracks().len(), paths.len());
    let [crossing, contained, tangent, _miss] = paths.map(|([start, end], width)| {
        let track = board.tracks().iter().find(|track| track.start == start && track.end == end).unwrap();
        assert_eq!(track.width_nm, width);
        ObjectMatch { kind: ObjectKind::Track, id: track.id }
    });
    let rect = "rect(0, 0, 2000000, 2000000)";
    for (text, mut expected) in [
        (format!("inside({rect})"), vec![contained]),
        (format!("touching({rect})"), vec![crossing, contained, tangent]),
        (format!("kind = \"track\" and touching({rect}) and not inside({rect})"), vec![crossing, tangent]),
    ] {
        expected.sort_unstable();
        assert_eq!(session.query_board_objects(board.target, &text).unwrap().objects(), expected, "{text}");
    }
}

/// A diagonal track grazes the origin corner with a 3-4-5 radius. One-nanometer
/// horizontal translations to either side distinguish the exact tangent from a miss or overlap.
#[test]
fn diagonal_track_corner_contact_is_exact() {
    for (shift, touching) in [(-1, false), (0, true), (1, true)] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
        let layer = copper_layers(&session)[0];
        let points = [Point { x_nm: -15_590_952 + shift, y_nm: 11_536_964 }, Point { x_nm: 15_321_228 + shift, y_nm: -11_647_171 }];
        edit(&mut session, crate::ADD_TRACKS, json!({"layer":layer,"points":points,"width_nm":250_000}));
        let board = view(&session);
        assert_eq!(board.tracks().len(), 1);
        let authored = ObjectMatch { kind: ObjectKind::Track, id: board.tracks()[0].id };
        let expected: &[_] = if touching { std::slice::from_ref(&authored) } else { &[] };
        let result = session.query_board_objects(board.target, "touching(rect(0,0,2000000,2000000))").unwrap();
        assert_eq!(result.objects(), expected, "horizontal shift {shift} nm");
    }
}

/// Real engine rows page in kind/UUID order and a board edit revokes continuation.
#[test]
fn board_matches_page_and_refuse_after_shared_edit() {
    let mut session = fixture();
    let target = view(&session).target;
    let result = session.query_board_objects(target, "true").unwrap();
    let first = result.page(&session, 2, None).unwrap();
    let second = result.page(&session, 2, first.next.as_ref()).unwrap();
    let third = result.page(&session, 2, second.next.as_ref()).unwrap();
    assert_eq!((first.total_count, second.total_count, third.total_count), (6, 6, 6));
    assert!(third.next.is_none());
    let actual = [first.rows, second.rows, third.rows].concat();
    assert_eq!(actual, result.objects());
    assert!(actual.windows(2).all(|pair| pair[0] < pair[1]));
    let again = session.query_board_objects(target, "true").unwrap();
    assert_eq!(again.page(&session, 2, None).unwrap().rows, first.rows);
    assert_eq!(again.page(&session, 2, first.next.as_ref()).unwrap_err(), query::paging::Error::ForeignCursor);
    let revision = session.revision();
    session.apply(crate::ADD_VIA, &json!({"at":{"x_nm":-15_000_000,"y_nm":-30_000_000},"expected_revision":revision})).unwrap();
    assert_eq!(result.page(&session, 2, first.next.as_ref()).unwrap_err(), query::paging::Error::StaleRevision);
}

/// Build 6,144 copper rows through short routes with layer changes, compare each page
/// to the authored IDs and revoke continuation with an edit. A rectangle selects only the first route.
#[test]
fn full_board_copper_pages_match_authored_rows_and_refuse_after_edit() {
    const TRACK_ROWS: usize = 4_096;
    const VIA_ROWS: usize = 2_048;

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let layers = copper_layers(&session);
    let segments = 128;
    let mut remaining_vias = VIA_ROWS;
    for (row, start) in (0..TRACK_ROWS).step_by(segments).enumerate() {
        let count = segments.min(TRACK_ROWS - start);
        let points: Vec<_> = (0..=count).map(|column| Point { x_nm: column as i64 * 1_000_000, y_nm: row as i64 * 2_000_000 }).collect();
        let changes: Vec<_> =
            (2..=count).step_by(2).take(remaining_vias).enumerate().map(|(index, at)| json!({"at":at,"layer":layers[(index + 1) % 2]})).collect();
        remaining_vias -= changes.len();
        edit(
            &mut session,
            crate::ADD_TRACKS,
            json!({"layer":layers[0],"points":points,"width_nm":250_000,"layer_changes":changes,"via_diameter_nm":600_000,"via_drill_nm":300_000}),
        );
    }
    let board = view(&session);
    assert_eq!((board.tracks().len(), board.vias().len()), (TRACK_ROWS, VIA_ROWS));
    let mut tracks: Vec<_> = board.tracks().iter().map(|track| track.id).collect();
    let mut vias: Vec<_> = board.vias().iter().map(|via| via.id).collect();
    tracks.sort_unstable();
    vias.sort_unstable();
    let deleted_via = vias[0];
    let expected: Vec<_> = tracks
        .into_iter()
        .map(|id| ObjectMatch { kind: ObjectKind::Track, id })
        .chain(vias.into_iter().map(|id| ObjectMatch { kind: ObjectKind::Via, id }))
        .collect();
    let result = session.query_board_objects(board.target, "true").unwrap();
    let first = result.page(&session, 2_500, None).unwrap();
    let second = result.page(&session, 2_500, first.next.as_ref()).unwrap();
    let third = result.page(&session, 2_500, second.next.as_ref()).unwrap();
    assert_eq!([first.total_count, second.total_count, third.total_count], [6_144; 3]);
    assert_eq!([first.rows.len(), second.rows.len(), third.rows.len()], [2_500, 2_500, 1_144]);
    assert!(third.next.is_none());
    assert_eq!(result.objects(), expected);
    assert_eq!([first.rows, second.rows, third.rows].concat(), expected);
    let mut first_route: Vec<_> = board
        .tracks()
        .iter()
        .filter(|track| track.start.y_nm == 0)
        .map(|track| ObjectMatch { kind: ObjectKind::Track, id: track.id })
        .chain(board.vias().iter().filter(|via| via.at.y_nm == 0).map(|via| ObjectMatch { kind: ObjectKind::Via, id: via.id }))
        .collect();
    first_route.sort_unstable();
    assert_eq!(first_route.len(), 192);
    let rect = "rect(-500000, -500000, 128500000, 500000)";
    for relation in ["inside", "touching"] {
        let area = session.query_board_objects(board.target, &format!("{relation}({rect})")).unwrap();
        assert_eq!(area.objects(), first_route, "{relation}");
    }
    edit(&mut session, crate::DELETE_TRACKS, json!({"vias":[deleted_via]}));
    assert_eq!(result.page(&session, 2_500, first.next.as_ref()).unwrap_err(), query::paging::Error::StaleRevision);
}

/// A read or refusal cannot alter identity, revision, encoded documents or existing redo.
#[test]
fn query_keeps_history_and_snapshot_read_only() {
    let mut session = fixture();
    let after_edit = encode_documents(session.snapshot().unwrap()).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let target = view(&session).target;
    let before = session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let revision = session.revision();
    let result = session.query_board_objects(target, "net != \"ACCEPTED\" and kind = \"via\"").unwrap();
    assert_eq!(result.objects().len(), 2, "different-net and unassigned vias match the complement");
    let area = session.query_board_objects(target, "kind = \"via\" and inside(rect(-34000000, -31000000, -18000000, -29000000))").unwrap();
    assert_eq!(area.objects().len(), 3);
    let malformed = "true or touching(rect(0, 0, 0, 1))";
    assert!(matches!(
        session.query_board_objects(target, malformed),
        Err(Error::Syntax(ParseError { kind: query::ParseErrorKind::InvalidArea, offset, .. })) if offset == malformed.find("(0").unwrap()
    ));
    assert_eq!(
        session.query_board_objects(target, "net = \"missing\"").unwrap_err(),
        Error::UnknownValue { field: TextField::Net, value: "missing".into(), offset: 0 }
    );
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(session.revision(), revision);
    assert!(result.is_current(&session));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), after_edit);
    assert!(!result.is_current(&session));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    assert!(!result.is_current(&session));
    let mut left = Session::default();
    let mut right = Session::default();
    left.open_snapshot(before.clone());
    right.open_snapshot(before.clone());
    let result = left.query_board_objects(target, "true").unwrap();
    assert_eq!(left.revision(), right.revision());
    assert!(result.is_current(&left));
    assert!(!result.is_current(&right));
    left.open_snapshot(before);
    assert!(!result.is_current(&left));
}

/// Net rows come from authored copper only. The fixture's zone joins a pad island holding a
/// retired-net via with a separate island whose via is assigned to the zone's net. Reading the
/// completed fill would make that island unresolved, dropping its via from `net =` after the
/// fill; authored islands keep the same rows on the same snapshot and revision.
#[test]
fn net_rows_are_identical_before_and_after_a_fill_completes() {
    use crate::board::zones::{ADD_ZONE, Connection, Options};
    let mut session = routed_fixture();
    super::super::drc::tests::outline(&mut session);
    let (from, to, net, pad) = {
        let board = view(&session);
        let line = board.ratsnest().unwrap().lines[0].clone();
        let find = |end: &crate::board::ratsnest::Endpoint| {
            let footprint = board.footprints().find(|footprint| footprint.id == end.footprint).unwrap();
            footprint.pads.into_iter().find(|pad| pad.number == end.pad.number.as_str()).unwrap()
        };
        let (near, far) = (find(&line.from), find(&line.to));
        (near.center, far.center, near.net.unwrap(), format!("{}:{}", line.from.footprint, line.from.pad.number.as_str()))
    };
    let target = view(&session).net_class_target_for_copper(&pad).unwrap().unwrap();
    let layer = copper_layers(&session)[0];
    let points = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let params = json!({"layer":layer,"target":target,"points":points,"options":options,"expected_revision":session.revision()});
    session.apply(ADD_ZONE, &params).unwrap();
    // A via on the zone's net at the far pad: its own island, reached from `from` only through fill.
    let assigned = via_target(&session, &net);
    edit(&mut session, crate::ADD_VIA, json!({"at":to,"target":assigned}));
    let joined = view(&session).vias().iter().find(|via| via.at == to).unwrap().id;
    // A via whose net is retired, then moved onto the near pad, makes that island unresolved.
    let free = Point { x_nm: -30_000_000, y_nm: -30_000_000 };
    let gnd = label(&mut session, "GND", -50_000_000);
    let retired_target = via_target(&session, "GND");
    edit(&mut session, crate::ADD_VIA, json!({"at":free,"target":retired_target}));
    let retired = view(&session).vias().iter().find(|via| via.at == free).unwrap().id;
    edit(&mut session, crate::net_labels::DELETE, json!({"id":gnd}));
    assert_eq!(view(&session).inspect_vias().iter().find(|row| row["id"] == json!(retired)).unwrap()["net_state"], "retired");
    let move_params = json!({"vias":[retired],"dx_nm":from.x_nm - free.x_nm,"dy_nm":from.y_nm - free.y_nm});
    edit(&mut session, crate::board::track::MOVE_TRACKS, move_params);

    let board = view(&session).target;
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let mut texts = vec!["true".to_owned()];
    for name in registry["nets"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()) {
        texts.push(format!("net = {}", json!(name)));
        texts.push(format!("net != {}", json!(name)));
    }
    let rows = |session: &Session| -> Vec<Result<BTreeSet<ObjectMatch>, Error>> {
        texts.iter().map(|text| session.query_board_objects(board, text).map(|read| read.objects().iter().copied().collect())).collect()
    };
    let on_net = |session: &Session| -> BTreeSet<ObjectMatch> {
        session.query_board_objects(board, &format!("net = {}", json!(net))).unwrap().objects().iter().copied().collect()
    };
    let via = |id| ObjectMatch { kind: ObjectKind::Via, id };
    let revision = session.revision();
    let unfilled = view(&session).ratsnest().unwrap().lines.len();
    assert!(view(&session).filled_zones().is_none());
    let before = rows(&session);
    assert!(on_net(&session).contains(&via(joined)));
    assert!(!on_net(&session).contains(&via(retired)));

    let mut job = session.prepare_zone_fill(board, false).unwrap();
    assert!(job.step(1));
    let fill = job.take_result().unwrap().unwrap();
    assert!(view(&session).filled_zones().unwrap().is_ok());
    assert!(view(&session).ratsnest().unwrap().lines.len() < unfilled, "the fill joins copper");
    assert_eq!(fill.copper.vias[&joined], fill.copper.vias[&retired], "the fill joins both via islands");
    assert_eq!(session.revision(), revision);
    assert!(on_net(&session).contains(&via(joined)));
    assert_eq!(rows(&session), before);
}
