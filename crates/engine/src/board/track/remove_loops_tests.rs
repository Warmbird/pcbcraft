#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `pcb.remove_loops` on boards built through the shared production commands.
use super::*;
use crate::persistence::encode_documents;

const MM: i64 = 1_000_000;

fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn board(session: &Session) -> Uuid {
    session.project().unwrap().board_target().unwrap().board
}

fn all_tracks(session: &Session) -> BTreeSet<Uuid> {
    tests::view(session).tracks().iter().map(|track| track.id).collect()
}

fn all_vias(session: &Session) -> BTreeSet<Uuid> {
    tests::view(session).vias().iter().map(|via| via.id).collect()
}

/// Which pads share an island, independent of island numbering and track identities.
fn pad_groups(session: &Session) -> BTreeSet<BTreeSet<(String, String)>> {
    let copper = tests::view(session).copper().unwrap();
    let mut groups: BTreeMap<usize, BTreeSet<(String, String)>> = BTreeMap::new();
    for (pad, island) in copper.pads {
        groups.entry(island).or_default().insert(pad);
    }
    groups.into_values().collect()
}

/// The pad centers on the fixture's ACCEPTED net, ordered by X coordinate.
fn accepted_pads(session: &Session) -> Vec<Point> {
    let mut pads: Vec<Point> = tests::view(session)
        .footprints()
        .flat_map(|footprint| footprint.pads.into_iter())
        .filter(|pad| pad.net.as_deref() == Some("ACCEPTED"))
        .map(|pad| pad.center)
        .collect();
    pads.sort_by_key(|pad| (pad.x_nm, pad.y_nm));
    pads
}

/// A path that leaves both pads vertically to `y_nm` and runs across there.
fn detour(from: Point, to: Point, y_nm: i64) -> Vec<Point> {
    vec![from, at(from.x_nm, y_nm), at(to.x_nm, y_nm), to]
}

/// Draw `points` on `layer` as plain copper (no loop removal) and return the new track IDs.
fn add(session: &mut Session, layer: Uuid, points: &[Point]) -> BTreeSet<Uuid> {
    let before = all_tracks(session);
    let params = json!({"board":board(session),"layer":layer,"width_nm":DEFAULT_WIDTH_NM,"points":points,"expected_revision":session.revision()});
    session.apply(ADD_TRACKS, &params).unwrap();
    all_tracks(session).difference(&before).copied().collect()
}

/// Run `pcb.remove_loops` with `extra` parameters and return its `loop_removal` report.
fn remove_loops(session: &mut Session, extra: Value) -> Value {
    let mut params = json!({"board":board(session),"expected_revision":session.revision()});
    if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
        params.extend(extra.clone());
    }
    let result = session.execute(REMOVE_LOOPS, &params).unwrap_or_else(|error| panic!("{REMOVE_LOOPS}: {error}"));
    assert_eq!(result["revision"], session.revision());
    result["loop_removal"].clone()
}

fn ids(value: &Value) -> BTreeSet<Uuid> {
    value.as_array().unwrap().iter().map(|id| id.as_str().unwrap().parse().unwrap()).collect()
}

fn loops(report: &Value) -> &Vec<Value> {
    report["loops"].as_array().unwrap_or_else(|| panic!("no loops in {report}"))
}

/// The removed chain's length, within a micrometre of `expected_nm`.
fn assert_length(found: &Value, expected_nm: i64) {
    let length = found["length_nm"].as_i64().unwrap();
    assert!((length - expected_nm).abs() <= 1_000, "length {length} nm, expected {expected_nm} nm");
}

/// The fixture with two parallel routes between the first two ACCEPTED pads: an upper one at
/// y = 10 mm (24 mm long) and a lower one at y = -4 mm (20 mm long).
fn parallel_routes() -> (Session, BTreeSet<Uuid>, BTreeSet<Uuid>) {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    let upper = add(&mut s, front, &detour(a, b, 10 * MM));
    let lower = add(&mut s, front, &detour(a, b, -4 * MM));
    assert_eq!((upper.len(), lower.len()), (3, 3));
    (s, upper, lower)
}

/// A simple loop loses its longer side in one edit; every pad keeps its connection, and a
/// second run finds nothing and changes nothing.
#[test]
fn a_simple_loop_loses_its_longer_side_and_a_second_run_finds_none() {
    let (mut s, upper, lower) = parallel_routes();
    let groups = pad_groups(&s);
    let revision = s.revision();

    let report = remove_loops(&mut s, json!({}));
    assert_eq!(s.revision(), revision + 1, "one edit");
    assert_eq!(report["changed"], true);
    assert_eq!(report["dry_run"], false);
    assert!(report.get("added_tracks").is_none() && report.get("added_vias").is_none(), "{report}");
    assert_eq!(ids(&report["removed_tracks"]), upper);
    let found = loops(&report);
    assert_eq!(found.len(), 1, "{report}");
    assert_eq!(found[0]["net"], "ACCEPTED");
    assert_eq!(ids(&found[0]["tracks"]), upper);
    assert_eq!(found[0]["vias"], json!([]));
    assert_eq!(found[0]["arcs"], json!([]));
    assert_length(&found[0], 24 * MM);
    assert_eq!(all_tracks(&s), lower);
    assert_eq!(pad_groups(&s), groups, "no pad loses its connection");

    let again = remove_loops(&mut s, json!({}));
    assert_eq!(s.revision(), revision + 1, "nothing left to remove");
    assert_eq!(again["changed"], false);
    assert_eq!(again["loops"], json!([]));
    assert_eq!(again["removed_tracks"], json!([]));
    assert_eq!(all_tracks(&s), lower);
}

/// Three routes between two pads make two nested loops: the longest chain goes first, then the
/// longer side of the loop that remains.
#[test]
fn nested_loops_are_all_removed() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    let (p1, p2) = (at(a.x_nm, 6 * MM), at(b.x_nm, 6 * MM));
    let middle = add(&mut s, front, &[a, p1, p2, b]);
    let lower = add(&mut s, front, &detour(a, b, -4 * MM));
    let outer = add(&mut s, front, &[p1, at(p1.x_nm, 10 * MM), at(p2.x_nm, 10 * MM), p2]);
    let groups = pad_groups(&s);

    let report = remove_loops(&mut s, json!({}));
    let found = loops(&report);
    assert_eq!(found.len(), 2, "{report}");
    let removed: BTreeSet<BTreeSet<Uuid>> = found.iter().map(|found| ids(&found["tracks"])).collect();
    assert_eq!(removed, BTreeSet::from([lower.clone(), outer]));
    for found in found {
        let expected = if ids(&found["tracks"]) == lower { 20 * MM } else { 16 * MM };
        assert_length(found, expected);
    }
    assert_eq!(all_tracks(&s), middle, "one route remains");
    assert_eq!(pad_groups(&s), groups);
    assert_eq!(loops(&remove_loops(&mut s, json!({}))).len(), 0, "the result has no loops");
}

/// A loop through vias loses the vias with its tracks.
#[test]
fn a_loop_through_vias_removes_its_vias() {
    let mut s = tests::routed_fixture();
    let layers = tests::copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    s.apply(
        ADD_TRACKS,
        &json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, 10 * MM),
            "layer_changes": [{"at": 1, "layer": back}, {"at": 2, "layer": front}],
            "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
            "via_drill_nm": DEFAULT_VIA_DRILL_NM,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let (upper, vias) = (all_tracks(&s), all_vias(&s));
    assert_eq!((upper.len(), vias.len()), (3, 2));
    let lower = add(&mut s, front, &detour(a, b, -4 * MM));
    let groups = pad_groups(&s);

    let report = remove_loops(&mut s, json!({}));
    let found = loops(&report);
    assert_eq!(found.len(), 1, "{report}");
    assert_eq!(ids(&found[0]["tracks"]), upper);
    assert_eq!(ids(&found[0]["vias"]), vias);
    assert_eq!(ids(&report["removed_vias"]), vias);
    assert_eq!(all_tracks(&s), lower);
    assert!(all_vias(&s).is_empty());
    assert_eq!(pad_groups(&s), groups);
}

/// A pad sitting on a track of the loop keeps that track, so the loop stays and nothing changes:
/// removing either side would cut the pad off. The track is reported in `kept_locked`.
#[test]
fn a_loop_with_a_pad_on_it_is_kept() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    // A ring from pad a whose right side runs straight across pad b.
    add(&mut s, front, &[a, at(a.x_nm, 6 * MM), at(b.x_nm, 6 * MM), at(b.x_nm, -4 * MM)]);
    add(&mut s, front, &[at(b.x_nm, -4 * MM), at(a.x_nm, -4 * MM), a]);
    let across: BTreeSet<Uuid> = tests::view(&s)
        .tracks()
        .iter()
        .filter(|track| track.start.x_nm == b.x_nm && track.end.x_nm == b.x_nm)
        .filter(|track| track.start.y_nm.min(track.end.y_nm) < b.y_nm && b.y_nm < track.start.y_nm.max(track.end.y_nm))
        .map(|track| track.id)
        .collect();
    assert_eq!(across.len(), 1, "one track runs across pad b");
    let tracks = all_tracks(&s);
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();

    let report = remove_loops(&mut s, json!({}));
    assert_eq!(report["changed"], false, "{report}");
    assert_eq!(report["loops"], json!([]));
    assert!(across.is_subset(&ids(&report["kept_locked"])), "{report}");
    assert_eq!(s.revision(), revision, "nothing to publish");
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(all_tracks(&s), tracks);
}

/// Locked copper is never removed: the loop loses its other side instead.
#[test]
fn locked_copper_is_kept_and_the_other_side_goes() {
    let (mut s, upper, lower) = parallel_routes();
    let locked = *upper.iter().next().unwrap();
    s.apply(SET_COPPER_LOCKED, &json!({"board":board(&s),"tracks":[locked],"locked":true,"expected_revision":s.revision()})).unwrap();

    let report = remove_loops(&mut s, json!({}));
    let found = loops(&report);
    assert_eq!(found.len(), 1, "{report}");
    assert_eq!(ids(&found[0]["tracks"]), lower);
    assert_eq!(all_tracks(&s), upper, "the locked side stays whole");
}

/// A dry run reports exactly what the edit removes and changes nothing; the edit is one undo
/// step whose Undo and Redo restore the exact bytes.
#[test]
fn dry_run_changes_nothing_and_undo_redo_restore_exact_bytes() {
    let (mut s, upper, _) = parallel_routes();
    let snapshot = s.snapshot().unwrap();
    let before = encode_documents(snapshot.clone()).unwrap();
    let revision = s.revision();
    let can_undo = s.inspect()["can_undo"].clone();

    let preview = remove_loops(&mut s, json!({"dry_run":true}));
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["changed"], true);
    assert_eq!(ids(&preview["removed_tracks"]), upper);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect()["can_undo"], can_undo);

    let applied = remove_loops(&mut s, json!({}));
    assert_eq!(applied["loops"], preview["loops"], "the preview reports the same loops");
    assert_eq!(applied["removed_tracks"], preview["removed_tracks"]);
    assert_eq!(s.revision(), revision + 1);
    let after = encode_documents(s.snapshot().unwrap()).unwrap();

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before, "one undo step restores the loop");
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// `expected_revision` is required and must be current, `nets` must name at least one net and
/// unknown parameters are refused. Refusals leave the board as it was.
#[test]
fn stale_or_missing_revision_and_bad_parameters_are_refused_unchanged() {
    let (mut s, _, _) = parallel_routes();
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let board = board(&s);
    for params in [
        json!({"board":board,"expected_revision":revision - 1}),
        json!({"board":board}),
        json!({"board":board,"expected_revision":revision,"nets":[]}),
        json!({"board":board,"expected_revision":revision,"remove_vias":false}),
    ] {
        assert!(s.execute(REMOVE_LOOPS, &params).is_err(), "{params}");
        assert!(s.apply(REMOVE_LOOPS, &params).is_err(), "{params}");
        assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()), "{params}");
        assert_eq!(s.revision(), revision);
    }
}

/// `nets` limits the sweep: another net's loops stay, the named net's go.
#[test]
fn nets_limit_the_sweep() {
    use crate::nets::{ClassTarget, State};
    let (mut s, upper, lower) = parallel_routes();
    let (membership, _, accepted) = crate::board::power::tests::command::drop_command::net_pads(&s);
    let project = s.project().unwrap();
    let view = tests::view(&s);
    let other = project
        .net_registry
        .records
        .iter()
        .filter(|record| matches!(record.state, State::Active {}))
        .map(|record| json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":record.id}))
        .find(|target| {
            let parsed = ClassTarget::parse(target).unwrap();
            matches!(crate::board::power::resolve_net_membership(project, view, &parsed), Ok((resolved, _)) if resolved != membership)
        })
        .expect("the fixture has a second net");
    let revision = s.revision();

    let report = remove_loops(&mut s, json!({"nets":[other]}));
    assert_eq!(report["loops"], json!([]), "{report}");
    assert_eq!(s.revision(), revision);
    assert_eq!(all_tracks(&s), &upper | &lower);

    let report = remove_loops(&mut s, json!({"nets":[accepted]}));
    assert_eq!(loops(&report).len(), 1, "{report}");
    assert_eq!(all_tracks(&s), lower);
}

/// A board without tracks has no loops: the reply is an empty report and nothing changes.
#[test]
fn a_board_without_tracks_reports_no_loops() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    let revision = s.revision();
    let report = remove_loops(&mut s, json!({}));
    assert_eq!(report["loops"], json!([]), "{report}");
    assert_eq!(report["changed"], false);
    assert_eq!(s.revision(), revision);
}

/// Routing with `remove_loops` keeps its own report: the added copper, and no `loops` list.
#[test]
fn routing_with_loop_removal_reports_added_copper_not_loops() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    add(&mut s, front, &detour(a, b, -4 * MM));
    let params = json!({
        "board": board(&s),
        "layer": front,
        "width_nm": DEFAULT_WIDTH_NM,
        "points": detour(a, b, 6 * MM),
        "remove_loops": true,
        "expected_revision": s.revision(),
    });
    let report = s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"].clone();
    assert!(report.get("loops").is_none(), "{report}");
    assert_eq!(report["added_tracks"].as_array().unwrap().len(), 3);
}
