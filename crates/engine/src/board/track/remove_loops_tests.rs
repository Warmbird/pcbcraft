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
    // These regression fixtures deliberately choose the surviving paths from discovery.
    let search = session.execute(REMOVE_LOOPS, &params).unwrap();
    let rows = loops(&search["loop_removal"]);
    if rows.is_empty() {
        return search["loop_removal"].clone();
    }
    let mut keep = BTreeSet::new();
    for row in rows {
        keep.extend(ids(&row["retained"]["tracks"]));
        keep.extend(ids(&row["retained"]["arcs"]));
    }
    params["keep_tracks"] = json!(keep);
    let preview = session.execute(REMOVE_LOOPS, &params).unwrap();
    if params["dry_run"] == true {
        return preview["loop_removal"].clone();
    }
    let selections: Vec<_> = loops(&preview["loop_removal"]).iter().map(|row| &row["selection"]).collect();
    assert!(selections.iter().all(|id| id.is_string()), "{preview}");
    params["selected"] = json!(selections);
    let result = session.execute(REMOVE_LOOPS, &params).unwrap_or_else(|error| panic!("{REMOVE_LOOPS}: {error}: {preview}"));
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

#[test]
fn parallel_current_paths_require_a_reviewed_choice() {
    let (mut s, upper, lower) = parallel_routes();
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let mut params = json!({"expected_revision":revision,"dry_run":false});
    let search = s.execute(REMOVE_LOOPS, &params).unwrap();
    let row = &search["loop_removal"]["loops"][0];
    assert!(row["selection"].is_null());
    assert!(row["exclusion"].as_str().unwrap().contains("ambiguous"));
    assert_eq!(ids(&row["retained"]["tracks"]), lower);
    assert_length(&row["retained"], 20 * MM);
    params["keep_tracks"] = json!(upper);
    let preview = s.execute(REMOVE_LOOPS, &params).unwrap();
    let row = &preview["loop_removal"]["loops"][0];
    assert_eq!(ids(&row["tracks"]), lower);
    assert_eq!(ids(&row["retained"]["tracks"]), upper);
    let id = &row["selection"];
    for invalid in [
        json!({"keep_tracks":lower,"selected":[id]}),
        json!({"keep_tracks":upper,"selected":[id,Uuid::from_u128(1)]}),
        json!({"keep_tracks":upper,"selected":[id],"dry_run":true}),
        json!({"selected":[id]}),
    ] {
        let mut bad = invalid;
        bad["expected_revision"] = json!(revision);
        assert!(s.execute(REMOVE_LOOPS, &bad).is_err());
    }
    let mut canceled = s.prepare_copper_edit(REMOVE_LOOPS, &json!({"expected_revision":revision,"keep_tracks":upper,"selected":[id]})).unwrap();
    canceled.step(1);
    drop(canceled);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    params["selected"] = json!([id]);
    s.execute(REMOVE_LOOPS, &params).unwrap();
    assert_eq!(all_tracks(&s), upper);
    assert!(s.execute(REMOVE_LOOPS, &params).is_err());
}

#[test]
fn reviewed_subset_preserves_an_unselected_parallel_path() {
    let (mut s, front) = blank_two_layer_board();
    let (a, b) = (at(0, 0), at(10 * MM, 0));
    let left = add(&mut s, front, &[at(-5 * MM, 0), a]);
    let right = add(&mut s, front, &[b, at(15 * MM, 0)]);
    let upper = add(&mut s, front, &detour(a, b, 10 * MM));
    let lower = add(&mut s, front, &detour(a, b, -4 * MM));
    let middle = add(&mut s, front, &[a, b]);
    let revision = s.revision();
    let mut params = json!({"expected_revision":revision,"keep_tracks":middle});
    let preview = s.execute(REMOVE_LOOPS, &params).unwrap();
    let rows = loops(&preview["loop_removal"]);
    assert_eq!(rows.len(), 2, "{preview}");
    let chosen = rows.iter().find(|row| ids(&row["tracks"]) == upper).unwrap();
    params["selected"] = json!([chosen["selection"]]);
    let applied = s.execute(REMOVE_LOOPS, &params).unwrap();
    assert_eq!(loops(&applied["loop_removal"]).len(), 1);
    assert_eq!(all_tracks(&s), &(&middle | &lower) | &(&left | &right));
    assert_eq!(s.revision(), revision + 1);
    let again = s.execute(REMOVE_LOOPS, &json!({"expected_revision":s.revision(),"keep_tracks":middle})).unwrap();
    assert_eq!(ids(&loops(&again["loop_removal"])[0]["tracks"]), lower);
}

#[test]
fn keeping_the_front_path_cannot_remove_a_back_pour_connection() {
    let (mut s, front, a, b, _, _) = super::loop_tests::pour_fed_remote_pad_board(None);
    let back = tests::view(&s).tracks().iter().find(|track| track.layer != front).unwrap().id;
    let keep = add(&mut s, front, &detour(a, b, -4 * MM));
    let before = s.snapshot().unwrap();
    let preview = s.execute(REMOVE_LOOPS, &json!({"expected_revision":s.revision(),"keep_tracks":keep})).unwrap();
    assert_eq!(preview["loop_removal"]["exclusions"][back.to_string()], "pour connection", "{preview}");
    assert!(loops(&preview["loop_removal"]).is_empty());
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

#[test]
fn isolated_ring_has_no_selectable_side() {
    let (mut s, front) = blank_two_layer_board();
    let (a, b) = (at(0, 0), at(10 * MM, 0));
    let upper = add(&mut s, front, &detour(a, b, 10 * MM));
    let lower = add(&mut s, front, &detour(a, b, -4 * MM));
    let preview = s.execute(REMOVE_LOOPS, &json!({"expected_revision":s.revision(),"keep_tracks":lower})).unwrap();
    assert!(loops(&preview["loop_removal"]).is_empty(), "{preview}");
    assert_eq!(all_tracks(&s), &upper | &lower);
}

#[test]
fn wider_path_is_not_selectable() {
    let (mut s, upper, lower) = parallel_routes();
    let mut project = s.project().unwrap().clone();
    for track in &mut std::sync::Arc::make_mut(&mut project.board).tracks {
        if upper.contains(&track.id) {
            track.width_nm *= 2;
        }
    }
    s.open_snapshot(std::sync::Arc::new(project));
    let preview = s.execute(REMOVE_LOOPS, &json!({"expected_revision":s.revision(),"keep_tracks":lower})).unwrap();
    let row = &loops(&preview["loop_removal"])[0];
    assert_eq!(row["exclusion"], "wider than retained path");
    assert!(row["selection"].is_null());
    assert_eq!(all_tracks(&s), &upper | &lower);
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
    let mut marked = Session::default();
    marked.open_snapshot(s.snapshot().unwrap());
    let via = *vias.first().unwrap();
    marked.apply(crate::SET_TEST_POINT,&json!({"board":board(&marked),"target":{"kind":"via","via":via},"purpose":"assembly","sides":"top","expected_revision":marked.revision()})).unwrap();
    let protected = marked.execute(REMOVE_LOOPS, &json!({"expected_revision":marked.revision(),"keep_tracks":lower})).unwrap();
    assert_eq!(protected["loop_removal"]["exclusions"][via.to_string()], "test point", "{protected}");
    assert!(loops(&protected["loop_removal"]).is_empty());
    assert_eq!(all_vias(&marked), vias);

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

/// Locked copper is never removed: the loop loses its other side instead, and the protected IDs
/// stay listed in `kept_locked` even when the opposite side is peeled.
#[test]
fn locked_copper_is_kept_and_the_other_side_goes() {
    let (mut s, upper, lower) = parallel_routes();
    let locked = *upper.iter().next().unwrap();
    s.apply(SET_COPPER_LOCKED, &json!({"board":board(&s),"tracks":[locked],"locked":true,"expected_revision":s.revision()})).unwrap();

    let report = remove_loops(&mut s, json!({}));
    let found = loops(&report);
    assert_eq!(found.len(), 1, "{report}");
    assert_eq!(ids(&found[0]["tracks"]), lower);
    assert_eq!(ids(&report["kept_locked"]), BTreeSet::from([locked]), "{report}");
    assert_eq!(all_tracks(&s), upper, "the locked side stays whole");

    let again = remove_loops(&mut s, json!({}));
    assert_eq!(again["changed"], false, "{again}");
    assert_eq!(again["loops"], json!([]));
    assert_eq!(again["kept_locked"], json!([]));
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

fn blank_two_layer_board() -> (Session, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    let front = tests::copper_layers(&s)[0];
    (s, front)
}

fn all_arcs(session: &Session) -> BTreeSet<Uuid> {
    tests::view(session).arc_tracks().iter().map(|arc| arc.id).collect()
}

#[test]
fn combined_span_removals_explain_the_local_net_veto_for_the_whole_island() {
    use crate::board::local_nets::{LocalNets, Row};

    let (mut s, front) = blank_two_layer_board();
    let (a, m, b, c) = (at(0, 0), at(10 * MM, 0), at(20 * MM, 0), at(30 * MM, 0));
    add(&mut s, front, &[at(-2 * MM, 0), a]);
    add(&mut s, front, &[c, at(32 * MM, 0)]);
    let base = *add(&mut s, front, &[a, b]).first().unwrap();
    let other = *add(&mut s, front, &[b, c]).first().unwrap();
    let mut keep = add(&mut s, front, &detour(a, m, 5 * MM));
    keep.extend(add(&mut s, front, &detour(m, b, -5 * MM)));
    keep.extend(add(&mut s, front, &detour(b, c, 5 * MM)));

    // Each half of A-B alone could be removed, but together they erase the only assignment.
    let mut project = s.project().unwrap().clone();
    let board_data = std::sync::Arc::make_mut(&mut project.board);
    board_data.local_nets = std::sync::Arc::new(
        LocalNets::from_rows(vec![Row::Net { id: 1, name: "LOCAL_ONLY".into() }, Row::Copper { object: base, net: 1 }], board_data).unwrap(),
    );
    s.open_snapshot(std::sync::Arc::new(project));
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let history = s.inspect();
    let preview = s.execute(REMOVE_LOOPS, &json!({"expected_revision":revision,"keep_tracks":keep})).unwrap();
    let report = &preview["loop_removal"];
    assert_eq!(report["changed"], false, "{report}");
    assert!(loops(report).is_empty(), "{report}");
    assert!(ids(&report["kept_locked"]).contains(&base), "{report}");
    for id in [base, other] {
        assert_eq!(report["exclusions"][id.to_string()], "combined removals would erase a local net assignment", "{report}");
    }
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect()["can_undo"], history["can_undo"]);
    assert_eq!(s.inspect()["can_redo"], history["can_redo"]);
}

#[test]
fn conflicting_island_is_excluded_even_when_one_net_matches() {
    use crate::board::local_nets::{LocalNets, Row};

    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let (_, _, accepted) = crate::board::power::tests::command::drop_command::net_pads(&s);
    let y = 40 * MM;
    let (left, a, b, right) = (at(-2 * MM, y), at(0, y), at(10 * MM, y), at(12 * MM, y));
    add(&mut s, front, &[left, a]);
    add(&mut s, front, &[b, right]);
    let lower = add(&mut s, front, &detour(a, b, y - 4 * MM));
    let upper = add(&mut s, front, &detour(a, b, y + 6 * MM));
    s.apply(ADD_VIA, &json!({"board":board(&s),"at":left,"expected_revision":s.revision()})).unwrap();
    let via_a = *all_vias(&s).first().unwrap();
    s.apply(ADD_VIA, &json!({"board":board(&s),"at":right,"expected_revision":s.revision()})).unwrap();
    let via_b = *all_vias(&s).iter().find(|&&id| id != via_a).unwrap();
    s.apply(crate::SET_VIA_NET, &json!({"vias":[via_a],"target":accepted,"expected_revision":s.revision()})).unwrap();

    // Simulate a loaded short: local B would still survive on the right via after deleting the upper path.
    let mut project = s.project().unwrap().clone();
    let board_data = std::sync::Arc::make_mut(&mut project.board);
    let mut rows = vec![Row::Net { id: 1, name: "LOCAL_B".into() }, Row::Copper { object: via_b, net: 1 }];
    rows.extend(upper.iter().map(|&object| Row::Copper { object, net: 1 }));
    board_data.local_nets = std::sync::Arc::new(LocalNets::from_rows(rows, board_data).unwrap());
    s.open_snapshot(std::sync::Arc::new(project));
    let revision = s.revision();
    let history = s.inspect();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    for mut params in [json!({"nets":[accepted]}), json!({})] {
        params["expected_revision"] = json!(revision);
        params["keep_tracks"] = json!(lower);
        let preview = s.execute(REMOVE_LOOPS, &params).unwrap();
        let report = &preview["loop_removal"];
        assert_eq!(report["changed"], false, "{report}");
        assert!(loops(report).is_empty(), "{report}");
        for id in upper.iter().chain(&lower).chain([&via_a, &via_b]) {
            assert_eq!(report["exclusions"][id.to_string()], "conflicting net assignments on island", "{report}");
        }
        params["selected"] = json!([Uuid::from_u128(1)]);
        assert!(s.execute(REMOVE_LOOPS, &params).is_err());
        assert_eq!(s.revision(), revision);
        assert_eq!(s.inspect()["can_undo"], history["can_undo"]);
        assert_eq!(s.inspect()["can_redo"], history["can_redo"]);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// A padless branched loop whose only net ownership comes from an explicitly assigned via uses
/// canonical explicit-address precedence for both `nets` filtering and the reported `net` name.
#[test]
fn via_only_explicit_net_ownership_controls_scope_and_reported_net() {
    use crate::board::local_nets::{LocalNets, Row};
    use crate::nets::{ClassTarget, NetAddress, State};

    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let (membership, _, accepted) = crate::board::power::tests::command::drop_command::net_pads(&s);
    let other = {
        let project = s.project().unwrap();
        let view = tests::view(&s);
        project
            .net_registry
            .records
            .iter()
            .filter(|record| matches!(record.state, State::Active {}))
            .map(|record| json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":record.id}))
            .find(|target| {
                let parsed = ClassTarget::parse(target).unwrap();
                matches!(crate::board::power::resolve_net_membership(project, view, &parsed), Ok((resolved, _)) if resolved != membership)
            })
            .expect("the fixture has a second net")
    };

    // Padless branched loop far from all pads, anchored only by a via on the left spur.
    let y = 40 * MM;
    let spurs_left = add(&mut s, front, &[at(-2 * MM, y), at(0, y)]);
    let spurs_right = add(&mut s, front, &[at(10 * MM, y), at(12 * MM, y)]);
    let lower = add(&mut s, front, &[at(0, y), at(0, y - 4 * MM), at(10 * MM, y - 4 * MM), at(10 * MM, y)]);
    let upper = add(&mut s, front, &[at(0, y), at(0, y + 6 * MM), at(10 * MM, y + 6 * MM), at(10 * MM, y)]);
    s.apply(ADD_VIA, &json!({"board":board(&s),"at":at(-2 * MM, y),"expected_revision":s.revision()})).unwrap();
    let via = *all_vias(&s).iter().next().unwrap();
    s.apply(crate::SET_VIA_NET, &json!({"vias":[via],"target":accepted,"expected_revision":s.revision()})).unwrap();

    // Attach a shadowed local-net row to the same via; explicit net_assignment must win.
    {
        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        board_data.local_nets = std::sync::Arc::new(
            LocalNets::from_rows(vec![Row::Net { id: 1, name: "SHADOW_LOCAL".into() }, Row::Copper { object: via, net: 1 }], board_data).unwrap(),
        );
        s.open_snapshot(std::sync::Arc::new(project));
    }

    let before_tracks = all_tracks(&s);
    let revision = s.revision();

    // Excluded when filtering for another net.
    let excluded = remove_loops(&mut s, json!({"nets":[other]}));
    assert_eq!(excluded["changed"], false, "{excluded}");
    assert_eq!(excluded["loops"], json!([]));
    assert_eq!(s.revision(), revision);
    assert_eq!(all_tracks(&s), before_tracks);

    // Selected when filtering for the via's explicit net (preview leaves state unchanged).
    let selected = remove_loops(&mut s, json!({"nets":[accepted],"dry_run":true}));
    assert_eq!(selected["changed"], true, "{selected}");
    assert_eq!(selected["dry_run"], true);
    let found = loops(&selected);
    assert_eq!(found.len(), 1, "{selected}");
    assert_eq!(found[0]["net"], "ACCEPTED");
    assert_eq!(ids(&found[0]["tracks"]), upper);
    assert_length(&found[0], 22 * MM);
    assert_eq!(s.revision(), revision);

    // Unrestricted sweep removes the loop and reports the explicit net name, never null or shadowed local.
    let unrestricted = remove_loops(&mut s, json!({}));
    assert_eq!(unrestricted["changed"], true, "{unrestricted}");
    let found = loops(&unrestricted);
    assert_eq!(found.len(), 1, "{unrestricted}");
    assert_eq!(found[0]["net"], "ACCEPTED");
    assert_eq!(ids(&found[0]["tracks"]), upper);
    assert_length(&found[0], 22 * MM);
    assert_eq!(s.revision(), revision + 1);
    let kept: BTreeSet<Uuid> = spurs_left.into_iter().chain(spurs_right).chain(lower).collect();
    assert_eq!(all_tracks(&s), kept);
    assert!(all_vias(&s).contains(&via));
    assert_eq!(remove_loops(&mut s, json!({}))["changed"], false);

    // An inactive explicit via address shadows any local row and blocks even unrestricted review.
    let (mut s_unresolved, front) = blank_two_layer_board();
    add(&mut s_unresolved, front, &[at(-2 * MM, 0), at(0, 0)]);
    add(&mut s_unresolved, front, &[at(10 * MM, 0), at(12 * MM, 0)]);
    add(&mut s_unresolved, front, &[at(0, 0), at(0, -4 * MM), at(10 * MM, -4 * MM), at(10 * MM, 0)]);
    let upper = add(&mut s_unresolved, front, &[at(0, 0), at(0, 6 * MM), at(10 * MM, 6 * MM), at(10 * MM, 0)]);
    s_unresolved.apply(ADD_VIA, &json!({"board":board(&s_unresolved),"at":at(-2 * MM, 0),"expected_revision":s_unresolved.revision()})).unwrap();
    let via = *all_vias(&s_unresolved).iter().next().unwrap();
    {
        let mut project = s_unresolved.project().unwrap().clone();
        let missing = NetAddress { project: project.id, scope: project.net_scope(), net: Uuid::from_u128(0x9876) };
        assert_eq!(project.via_net_state(missing), "missing");
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        board_data.vias.iter_mut().find(|v| v.id == via).unwrap().net_assignment = Some(missing);
        board_data.local_nets = std::sync::Arc::new(
            LocalNets::from_rows(vec![Row::Net { id: 1, name: "SHADOW_LOCAL".into() }, Row::Copper { object: via, net: 1 }], board_data).unwrap(),
        );
        s_unresolved.open_snapshot(std::sync::Arc::new(project));
    }
    let report = remove_loops(&mut s_unresolved, json!({}));
    assert!(loops(&report).is_empty(), "{report}");
    for id in upper {
        assert_eq!(report["exclusions"][id.to_string()], "unresolved via net on island", "{report}");
    }
}

/// Removing a collapsed straight or circular corner stub includes its centerline length once in
/// its owning loop's reported `length_nm`, matching the reported segment IDs.
#[test]
fn removed_corner_stub_length_is_included_in_loop_report() {
    // 1) Straight corner stub (adapted from loop_tests with locked alternate path already present).
    {
        let (mut s, front) = blank_two_layer_board();
        let step = DEFAULT_WIDTH_NM / 4;
        let leg1 = *add(&mut s, front, &[at(0, 0), at(20 * MM - step, 0)]).iter().next().unwrap();
        let stub = *add(&mut s, front, &[at(20 * MM - step, 0), at(20 * MM, step)]).iter().next().unwrap();
        let leg2 = *add(&mut s, front, &[at(20 * MM, step), at(20 * MM, 20 * MM)]).iter().next().unwrap();
        let alt = add(&mut s, front, &[at(4 * MM, 0), at(4 * MM, 16 * MM), at(20 * MM, 16 * MM)]);
        let alt_vec: Vec<Uuid> = alt.iter().copied().collect();
        s.apply(SET_COPPER_LOCKED, &json!({"board":board(&s),"tracks":alt_vec,"locked":true,"expected_revision":s.revision()})).unwrap();

        let report = remove_loops(&mut s, json!({}));
        assert_eq!(report["changed"], true, "{report}");
        let found = loops(&report);
        assert_eq!(found.len(), 1, "{report}");
        assert_eq!(ids(&found[0]["tracks"]), BTreeSet::from([leg1, stub, leg2]));
        let spans = found[0]["track_spans"].as_array().expect("track_spans array");
        assert!(
            spans.iter().any(|span| {
                span["track"].as_str() == Some(&stub.to_string())
                    && span["start"] == json!(at(20 * MM - step, 0))
                    && span["end"] == json!(at(20 * MM, step))
            }),
            "removed straight corner stub must appear in track_spans: {found:?}"
        );
        assert_eq!(found[0]["arcs"], json!([]));
        let stub_len = (step as f64).hypot(step as f64).round() as i64;
        let expected_len = 2 * (16 * MM - step) + stub_len;
        let reported_len = found[0]["length_nm"].as_i64().unwrap();
        assert!((reported_len - expected_len).abs() <= 2, "reported {reported_len} nm, expected {expected_len} nm (stub alone is {stub_len} nm)");
        assert_eq!(remove_loops(&mut s, json!({}))["changed"], false);
    }

    // 2) Circular corner stub rounded at radius = DEFAULT_WIDTH_NM / 2.
    {
        let (mut s, front) = blank_two_layer_board();
        let radius = DEFAULT_WIDTH_NM / 2;
        let straight = add(&mut s, front, &[at(0, 0), at(20 * MM, 0), at(20 * MM, 20 * MM)]);
        let straight_vec: Vec<Uuid> = straight.iter().copied().collect();
        s.apply(
            crate::board::round_corners::ROUND_CORNERS,
            &json!({"board":board(&s),"tracks":straight_vec,"radius_nm":radius,"expected_revision":s.revision()}),
        )
        .unwrap();
        let legs = all_tracks(&s);
        let arcs = all_arcs(&s);
        assert_eq!((legs.len(), arcs.len()), (2, 1));
        let alt = add(&mut s, front, &[at(4 * MM, 0), at(4 * MM, 16 * MM), at(20 * MM, 16 * MM)]);
        let alt_vec: Vec<Uuid> = alt.iter().copied().collect();
        s.apply(SET_COPPER_LOCKED, &json!({"board":board(&s),"tracks":alt_vec,"locked":true,"expected_revision":s.revision()})).unwrap();

        let report = remove_loops(&mut s, json!({}));
        assert_eq!(report["changed"], true, "{report}");
        let found = loops(&report);
        assert_eq!(found.len(), 1, "{report}");
        assert_eq!(ids(&found[0]["tracks"]), legs);
        assert_eq!(ids(&found[0]["arcs"]), arcs);
        let arc_len = (std::f64::consts::FRAC_PI_2 * radius as f64).round() as i64;
        let expected_len = 2 * (16 * MM - radius) + arc_len;
        let reported_len = found[0]["length_nm"].as_i64().unwrap();
        assert!((reported_len - expected_len).abs() <= 10, "reported {reported_len} nm, expected {expected_len} nm (arc alone is {arc_len} nm)");
        assert_eq!(remove_loops(&mut s, json!({}))["changed"], false);
    }
}

/// Two loops that peel separate spans at opposite ends of one shared horizontal track (leaving a
/// surviving middle span) each attribute only their own collapsed corner stub and its length,
/// even when the shared horizontal track has the smallest UUID and sits first in both corner
/// adjacency lists, regardless of peel order.
#[test]
fn shared_track_corner_stubs_are_attributed_to_their_own_loops() {
    let step = DEFAULT_WIDTH_NM / 4;
    let stub_len = (step as f64).hypot(step as f64).round() as i64;

    for reversed in [false, true] {
        let (mut s, front) = blank_two_layer_board();
        let mut project = s.project().unwrap().clone();
        let tracks = &mut std::sync::Arc::make_mut(&mut project.board).tracks;

        let mk = |id: u128, start: Point, end: Point, locked: bool| Track {
            id: Uuid::from_u128(id),
            layer: front,
            width_nm: DEFAULT_WIDTH_NM,
            start,
            end,
            locked,
        };

        let shared_horiz = Uuid::from_u128(1);
        let (left_y, right_y) = if reversed { (16 * MM, 14 * MM) } else { (14 * MM, 16 * MM) };
        let (left_base, right_base): (u128, u128) = if reversed { (20, 10) } else { (10, 20) };

        let (h_start, h_end) = if reversed { (at(40 * MM - step, 0), at(step, 0)) } else { (at(step, 0), at(40 * MM - step, 0)) };
        tracks.push(mk(1, h_start, h_end, false));

        // Left corner: horizontal span (step..16mm) + stub + vertical span (step..left_y), bypassed by locked detour.
        let left_stub = Uuid::from_u128(left_base + 1);
        let left_leg = Uuid::from_u128(left_base + 2);
        let left_alt_1 = Uuid::from_u128(left_base + 3);
        let left_alt_2 = Uuid::from_u128(left_base + 4);
        tracks.push(mk(left_base + 1, at(step, 0), at(0, step), false));
        tracks.push(mk(left_base + 2, at(0, step), at(0, 20 * MM), false));
        tracks.push(mk(left_base + 3, at(16 * MM, 0), at(16 * MM, left_y), true));
        tracks.push(mk(left_base + 4, at(16 * MM, left_y), at(0, left_y), true));

        // Right corner: horizontal span (24mm..40mm-step) + stub + vertical span (step..right_y), bypassed by locked detour.
        let right_stub = Uuid::from_u128(right_base + 1);
        let right_leg = Uuid::from_u128(right_base + 2);
        let right_alt_1 = Uuid::from_u128(right_base + 3);
        let right_alt_2 = Uuid::from_u128(right_base + 4);
        tracks.push(mk(right_base + 1, at(40 * MM - step, 0), at(40 * MM, step), false));
        tracks.push(mk(right_base + 2, at(40 * MM, step), at(40 * MM, 20 * MM), false));
        tracks.push(mk(right_base + 3, at(24 * MM, 0), at(24 * MM, right_y), true));
        tracks.push(mk(right_base + 4, at(24 * MM, right_y), at(40 * MM, right_y), true));

        tracks.sort_by_key(|track| track.id);
        s.open_snapshot(std::sync::Arc::new(project));

        let report = remove_loops(&mut s, json!({}));
        assert_eq!(report["changed"], true, "reversed={reversed}: {report}");
        let found = loops(&report);
        assert_eq!(found.len(), 2, "reversed={reversed}: {report}");

        let left_loop = found.iter().find(|entry| ids(&entry["tracks"]).contains(&left_leg)).expect("left loop missing");
        let right_loop = found.iter().find(|entry| ids(&entry["tracks"]).contains(&right_leg)).expect("right loop missing");

        assert_eq!(
            ids(&left_loop["tracks"]),
            BTreeSet::from([shared_horiz, left_leg, left_stub]),
            "reversed={reversed}: left loop must get only left_stub: {report}"
        );
        assert_eq!(
            ids(&right_loop["tracks"]),
            BTreeSet::from([shared_horiz, right_leg, right_stub]),
            "reversed={reversed}: right loop must get only right_stub: {report}"
        );
        assert_eq!(left_loop["arcs"], json!([]));
        assert_eq!(right_loop["arcs"], json!([]));

        let left_expected = (16 * MM - step) + (left_y - step) + stub_len;
        let right_expected = (16 * MM - step) + (right_y - step) + stub_len;
        let left_reported = left_loop["length_nm"].as_i64().unwrap();
        let right_reported = right_loop["length_nm"].as_i64().unwrap();
        assert!(
            (left_reported - left_expected).abs() <= 10,
            "reversed={reversed}: left reported {left_reported} nm, expected {left_expected} nm (stub={stub_len} nm)"
        );
        assert!(
            (right_reported - right_expected).abs() <= 10,
            "reversed={reversed}: right reported {right_reported} nm, expected {right_expected} nm (stub={stub_len} nm)"
        );

        let split_originals: BTreeSet<Uuid> =
            report["split_tracks"].as_array().unwrap().iter().map(|entry| entry["original"].as_str().unwrap().parse().unwrap()).collect();
        assert_eq!(split_originals, BTreeSet::from([shared_horiz, left_leg, right_leg]), "reversed={reversed}: {report}");
        assert_eq!(
            ids(&report["kept_locked"]),
            BTreeSet::from([left_alt_1, left_alt_2, right_alt_1, right_alt_2]),
            "reversed={reversed}: both locked bypasses must be reported in kept_locked: {report}"
        );

        let rerun = remove_loops(&mut s, json!({}));
        assert_eq!(rerun["changed"], false, "reversed={reversed}: {rerun}");
        assert_eq!(rerun["loops"], json!([]));
        assert_eq!(rerun["kept_locked"], json!([]));
    }
}

#[test]
fn retained_arc_length_counts_only_the_span_between_interior_contacts() {
    use crate::board::arc::{ArcTrack, Direction};
    for (x, direction) in [(-5 * MM, Direction::Clockwise), (5 * MM, Direction::Counterclockwise)] {
        let (mut s, front) = blank_two_layer_board();
        let mut project = s.project().unwrap().clone();
        let id = Uuid::from_u128(1);
        std::sync::Arc::make_mut(&mut project.board).arcs.push(ArcTrack {
            id,
            layer: front,
            width_nm: DEFAULT_WIDTH_NM,
            center: at(0, 0),
            start: at(x, 0),
            end: at(-x, 0),
            direction,
        });
        s.open_snapshot(std::sync::Arc::new(project));
        let detour = add(&mut s, front, &[at(-3 * MM, -4 * MM), at(-3 * MM, -8 * MM), at(3 * MM, -8 * MM), at(3 * MM, -4 * MM)]);
        let preview = s.execute(REMOVE_LOOPS, &json!({"expected_revision":s.revision(),"keep_tracks":[id]})).unwrap();
        let row = &preview["loop_removal"]["loops"][0];
        assert_eq!(ids(&row["tracks"]), detour, "{preview}");
        assert_eq!(row["retained"]["arcs"], json!([id]));
        // Central angle = twice asin(3/5), radius = 5 mm.
        assert_length(&row["retained"], (10.0 * MM as f64 * 0.6_f64.asin()).round() as i64);
    }
}

fn full_board(with_freeing_island: bool) -> (Session, Uuid, BTreeSet<Uuid>) {
    let (mut s, front) = blank_two_layer_board();
    let mut project = s.project().unwrap().clone();
    let tracks = &mut std::sync::Arc::make_mut(&mut project.board).tracks;

    let mk = |id: u128, start: Point, end: Point, locked: bool| Track {
        id: Uuid::from_u128(id),
        layer: front,
        width_nm: DEFAULT_WIDTH_NM,
        start,
        end,
        locked,
    };

    // Island 1 (smallest UUIDs -> visited first): splits one through track into two tails (+1).
    let through_id = Uuid::from_u128(1);
    tracks.push(mk(1, at(0, 0), at(20 * MM, 0), false));
    tracks.push(mk(2, at(4 * MM, 0), at(4 * MM, 4 * MM), true));
    tracks.push(mk(3, at(4 * MM, 4 * MM), at(16 * MM, 4 * MM), true));
    tracks.push(mk(4, at(16 * MM, 4 * MM), at(16 * MM, 0), true));

    // Island 2 (largest UUIDs -> visited last): simple branched loop frees three tracks (-3).
    let y = -10 * MM;
    let island2_base: u128 = 0x0000_0000_0000_4000_8000_ffff_0000_0000;
    tracks.push(mk(island2_base + 1, at(-2 * MM, y), at(0, y), false));
    tracks.push(mk(island2_base + 2, at(10 * MM, y), at(12 * MM, y), false));
    tracks.push(mk(island2_base + 3, at(0, y), at(0, y - 2 * MM), false));
    tracks.push(mk(island2_base + 4, at(0, y - 2 * MM), at(10 * MM, y - 2 * MM), false));
    tracks.push(mk(island2_base + 5, at(10 * MM, y - 2 * MM), at(10 * MM, y), false));
    let long_upper = BTreeSet::from([Uuid::from_u128(island2_base + 6), Uuid::from_u128(island2_base + 7), Uuid::from_u128(island2_base + 8)]);
    tracks.push(mk(island2_base + 6, at(0, y), at(0, y + 4 * MM), false));
    tracks.push(mk(island2_base + 7, at(0, y + 4 * MM), at(10 * MM, y + 4 * MM), false));
    tracks.push(mk(island2_base + 8, at(10 * MM, y + 4 * MM), at(10 * MM, y), false));

    if !with_freeing_island {
        tracks.retain(|track| track.id.as_u128() < island2_base);
    }
    // Fill to MAX_TRACKS with isolated tracks between the two UUID ranges.
    let filler_count = MAX_TRACKS - tracks.len();
    for i in 0..filler_count {
        let x = (i % 256) as i64 * 2 * MM;
        let fy = (i / 256) as i64 * MM + 20 * MM;
        tracks.push(mk(0x0000_0000_0000_4000_8000_0000_0001_0000 + i as u128, at(x, fy), at(x + MM, fy), false));
    }
    tracks.sort_by_key(|track| track.id);
    assert_eq!(tracks.len(), MAX_TRACKS);
    s.open_snapshot(std::sync::Arc::new(project));

    (s, through_id, long_upper)
}

#[test]
fn deferred_split_without_capacity_is_explained_and_not_selectable() {
    let (mut s, through_id, _) = full_board(false);
    let revision = s.revision();
    let snapshot = s.snapshot().unwrap();
    let can_undo = s.inspect()["can_undo"].clone();
    let report = remove_loops(&mut s, json!({}));
    assert_eq!(report["exclusions"][through_id.to_string()], "split would exceed track capacity");
    assert!(loops(&report).is_empty());
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect()["can_undo"], can_undo);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
}

/// At `MAX_TRACKS`, an earlier capacity-increasing island (+1 split tail) is revisited after a
/// later island frees track slots (-3), so both clean in one atomic edit and a second run is empty.
#[test]
fn capacity_increasing_island_reuses_slots_freed_by_later_island() {
    let (mut s, through_id, long_upper) = full_board(true);
    let revision = s.revision();
    let report = remove_loops(&mut s, json!({}));
    assert_eq!(s.revision(), revision + 1, "both islands clean in one atomic edit");
    assert_eq!(report["changed"], true, "{report}");
    assert_eq!(loops(&report).len(), 2, "both the deferred split island and the freeing island must be cleaned: {report}");
    assert_eq!(report["split_tracks"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(report["split_tracks"][0]["original"], json!(through_id));
    assert_eq!(report["split_tracks"][0]["kept_tracks"].as_array().unwrap().len(), 2);
    let mut expected_removed = long_upper;
    expected_removed.insert(through_id);
    assert_eq!(ids(&report["removed_tracks"]), expected_removed);
    assert_eq!(all_tracks(&s).len(), MAX_TRACKS - 2);

    // Second run must be completely idempotent.
    let rerun = remove_loops(&mut s, json!({}));
    assert_eq!(rerun["changed"], false, "{rerun}");
    assert_eq!(rerun["loops"], json!([]));
    assert_eq!(rerun["removed_tracks"], json!([]));
    assert_eq!(s.revision(), revision + 1);
}

/// At `MAX_TRACKS`, resolving only the capacity-increasing split island while leaving the
/// freeing island ambiguous must not credit excluded deletions: preview emits no selection ID
/// and explains the capacity exclusion without mutating bytes, revision or history. Resolving
/// both islands yields two valid selection IDs, rejects the unfunded single-split subset,
/// succeeds atomically when both are applied together, finds nothing on repeat, and restores
/// exact bytes on Undo and Redo.
#[test]
fn excluded_freeing_island_does_not_fund_split_selection_and_joint_apply_succeeds() {
    let (mut s, through_id, long_upper) = full_board(true);
    let revision = s.revision();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let history = s.inspect();

    let island1_keep = [Uuid::from_u128(2), Uuid::from_u128(3), Uuid::from_u128(4)];
    let preview = s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "expected_revision": revision, "keep_tracks": island1_keep})).unwrap();
    let rows = loops(&preview["loop_removal"]);
    assert_eq!(rows.len(), 2, "{preview}");
    let split_row = rows.iter().find(|r| ids(&r["tracks"]).contains(&through_id)).expect("split row");
    let free_row = rows.iter().find(|r| ids(&r["tracks"]) == long_upper).expect("freeing row");
    assert!(split_row["selection"].is_null(), "unfunded split must not get a selection ID: {preview}");
    assert_eq!(split_row["exclusion"], "split would exceed track capacity", "{preview}");
    assert!(free_row["selection"].is_null(), "{preview}");
    assert_eq!(free_row["exclusion"], "ambiguous: identify the complete retained path with keep_tracks", "{preview}");
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect()["can_undo"], history["can_undo"]);
    assert_eq!(s.inspect()["can_redo"], history["can_redo"]);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    // Resolve both islands' retained paths.
    let island2_base: u128 = 0x0000_0000_0000_4000_8000_ffff_0000_0000;
    let both_keep = [
        Uuid::from_u128(2),
        Uuid::from_u128(3),
        Uuid::from_u128(4),
        Uuid::from_u128(island2_base + 3),
        Uuid::from_u128(island2_base + 4),
        Uuid::from_u128(island2_base + 5),
    ];
    let both_preview = s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "expected_revision": revision, "keep_tracks": both_keep})).unwrap();
    let both_rows = loops(&both_preview["loop_removal"]);
    assert_eq!(both_rows.len(), 2, "{both_preview}");
    let split_id = both_rows.iter().find(|r| ids(&r["tracks"]).contains(&through_id)).unwrap()["selection"].clone();
    let free_id = both_rows.iter().find(|r| ids(&r["tracks"]) == long_upper).unwrap()["selection"].clone();
    assert!(split_id.is_string() && free_id.is_string(), "{both_preview}");
    assert!(both_rows.iter().all(|r| r["exclusion"].is_null()), "{both_preview}");

    // Selecting only the split without the freeing island is rejected atomically by replay.
    let one_params = json!({"board": board(&s), "expected_revision": revision, "keep_tracks": both_keep, "selected": [split_id]});
    let err = s.execute(REMOVE_LOOPS, &one_params).unwrap_err();
    assert!(err.to_string().contains("stale, conflicting or unsafe"), "{err}");
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect()["can_undo"], history["can_undo"]);
    assert_eq!(s.inspect()["can_redo"], history["can_redo"]);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    // Applying both eligible selections together succeeds in one Undo step.
    let all_params = json!({"board": board(&s), "expected_revision": revision, "keep_tracks": both_keep, "selected": [split_id, free_id]});
    let applied = s.execute(REMOVE_LOOPS, &all_params).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(loops(&applied["loop_removal"]).len(), 2, "{applied}");
    assert_eq!(all_tracks(&s).len(), MAX_TRACKS - 2);
    let after = encode_documents(s.snapshot().unwrap()).unwrap();

    // Repeat preview finds no more eligible removals.
    let rerun = s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "expected_revision": s.revision(), "keep_tracks": both_keep})).unwrap();
    assert!(loops(&rerun["loop_removal"]).is_empty(), "{rerun}");

    // Exact Undo and Redo restore exact bytes.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert_eq!(all_tracks(&s).len(), MAX_TRACKS);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    assert_eq!(all_tracks(&s).len(), MAX_TRACKS - 2);
}

/// Peeling one side of a nested loop can drop an unpinned degree-3 junction holding a protected
/// via to degree 2 during Pass 1 contraction. Even when the opposite unlocked side is peeled in
/// the same pass, the absorbed protected via stays reported in `kept_locked`, and a second run
/// reports nothing.
#[test]
fn protected_via_absorbed_during_contraction_is_reported_in_kept_locked() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    for index in 0..2 {
        s.apply(crate::PLACE_RESISTOR, &json!({"x_nm": index * 10 * MM, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    for ((_, component), x_nm) in symbols.iter().zip([-525_000, 20 * MM + 525_000]) {
        let component = format!("component-{component}");
        s.apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({
                "component": component,
                "library": definition.library,
                "definition": definition.id,
                "definition_revision": definition.revision,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": component, "x_nm": x_nm, "y_nm": 0, "expected_revision": s.revision()}))
            .unwrap();
    }
    s.apply(
        crate::CONNECT_PINS,
        &json!({
            "from": {"symbol": symbols[0].0, "terminal": "2"},
            "to": {"symbol": symbols[1].0, "terminal": "1"},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "resolve_existing_footprints": true, "expected_revision": s.revision()}))
        .unwrap();
    s.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();

    let front = tests::copper_layers(&s)[0];
    let a = at(0, 0);
    let b = at(20 * MM, 0);
    let w = at(10 * MM, 10 * MM);
    let mut connected_pads: Vec<Point> =
        tests::view(&s).footprints().flat_map(|footprint| footprint.pads.into_iter()).filter(|pad| pad.net.is_some()).map(|pad| pad.center).collect();
    connected_pads.sort_by_key(|pad| (pad.x_nm, pad.y_nm));
    assert_eq!(connected_pads, vec![a, b], "two connected pads at A(0,0) and B(20mm,0)");

    let t1 = add(&mut s, front, &[a, w]);
    let t2 = add(&mut s, front, &[w, b]);
    let t3 = add(&mut s, front, &[w, at(20 * MM, 30 * MM), b]);
    let t4 = add(&mut s, front, &[a, b]);
    s.apply(ADD_VIA, &json!({"board": board(&s), "at": w, "expected_revision": s.revision()})).unwrap();
    let locked_via = *all_vias(&s).iter().next().unwrap();
    s.apply(SET_COPPER_LOCKED, &json!({"board": board(&s), "vias": [locked_via], "locked": true, "expected_revision": s.revision()})).unwrap();
    let groups = pad_groups(&s);

    let preview = remove_loops(&mut s, json!({"dry_run": true}));
    assert_eq!(preview["changed"], true, "{preview}");
    assert_eq!(ids(&preview["kept_locked"]), BTreeSet::from([locked_via]), "{preview}");

    let report = remove_loops(&mut s, json!({}));
    assert_eq!(report["changed"], true, "{report}");
    assert_eq!(loops(&report).len(), 2, "{report}");
    assert_eq!(ids(&report["removed_tracks"]), &t3 | &t4, "{report}");
    assert_eq!(ids(&report["kept_locked"]), BTreeSet::from([locked_via]), "{report}");
    assert_eq!(all_tracks(&s), &t1 | &t2, "T1 and T2 must survive");
    assert_eq!(all_vias(&s), BTreeSet::from([locked_via]), "locked via must survive");
    assert_eq!(pad_groups(&s), groups);

    let rerun = remove_loops(&mut s, json!({}));
    assert_eq!(rerun["changed"], false, "{rerun}");
    assert_eq!(rerun["loops"], json!([]));
    assert_eq!(rerun["kept_locked"], json!([]));
}

/// Peeling a branch off an unpinned interior junction of a splittable track that holds an
/// island's only board-local net assignment merges its sub-edges back into a full protected
/// track during Pass 1 contraction. Even when the opposite side is peeled in the same pass, the
/// track stays reported in `kept_locked`, and a second run reports nothing.
#[test]
fn completed_unsafe_local_net_track_during_contraction_is_reported_in_kept_locked() {
    use crate::board::local_nets::{LocalNets, Row};

    let (mut s, front) = blank_two_layer_board();
    let a = at(0, 0);
    let b = at(20 * MM, 0);
    let w = at(10 * MM, 0);
    let spur_left = add(&mut s, front, &[at(-2 * MM, 0), a]);
    let spur_right = add(&mut s, front, &[b, at(22 * MM, 0)]);
    let base = add(&mut s, front, &[a, b]);
    let base_id = *base.iter().next().unwrap();
    let t3 = add(&mut s, front, &[w, at(10 * MM, 30 * MM), at(20 * MM, 30 * MM), b]);
    let t4 = add(&mut s, front, &[a, at(0, -5 * MM), at(20 * MM, -5 * MM), b]);

    {
        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        board_data.local_nets = std::sync::Arc::new(
            LocalNets::from_rows(vec![Row::Net { id: 1, name: "LOCAL_ONLY".into() }, Row::Copper { object: base_id, net: 1 }], board_data).unwrap(),
        );
        s.open_snapshot(std::sync::Arc::new(project));
    }

    let report = remove_loops(&mut s, json!({}));
    assert_eq!(report["changed"], true, "{report}");
    assert_eq!(loops(&report).len(), 2, "{report}");
    assert_eq!(ids(&report["removed_tracks"]), &t3 | &t4, "{report}");
    assert_eq!(ids(&report["kept_locked"]), BTreeSet::from([base_id]), "{report}");
    let kept: BTreeSet<Uuid> = spur_left.into_iter().chain(spur_right).chain(base).collect();
    assert_eq!(all_tracks(&s), kept);

    let rerun = remove_loops(&mut s, json!({}));
    assert_eq!(rerun["changed"], false, "{rerun}");
    assert_eq!(rerun["loops"], json!([]));
    assert_eq!(rerun["kept_locked"], json!([]));
}

/// Applying one selected loop from a multi-block board leaves unselected eligible blocks
/// untouched and does not mislabel their tracks as `"ring or protected cycle without a removable path"`.
#[test]
fn subset_apply_does_not_mislabel_unselected_blocks_as_protected_rings() {
    let (mut s, front) = blank_two_layer_board();
    let (a1, b1) = (at(0, 0), at(10 * MM, 0));
    let _left1 = add(&mut s, front, &[at(-5 * MM, 0), a1]);
    let _right1 = add(&mut s, front, &[b1, at(15 * MM, 0)]);
    let upper1 = add(&mut s, front, &detour(a1, b1, 8 * MM));
    let lower1 = add(&mut s, front, &detour(a1, b1, -4 * MM));

    let (a2, b2) = (at(0, 40 * MM), at(10 * MM, 40 * MM));
    let _left2 = add(&mut s, front, &[at(-5 * MM, 40 * MM), a2]);
    let _right2 = add(&mut s, front, &[b2, at(15 * MM, 40 * MM)]);
    let upper2 = add(&mut s, front, &detour(a2, b2, 48 * MM));
    let lower2 = add(&mut s, front, &detour(a2, b2, 36 * MM));

    let keep = &lower1 | &lower2;
    let mut params = json!({"board": board(&s), "expected_revision": s.revision(), "keep_tracks": keep});
    let preview = s.execute(REMOVE_LOOPS, &params).unwrap();
    let rows = loops(&preview["loop_removal"]);
    assert_eq!(rows.len(), 2, "{preview}");
    assert_eq!(preview["loop_removal"]["exclusions"], json!({}), "{preview}");
    let chosen = rows.iter().find(|row| ids(&row["tracks"]) == upper1).unwrap();
    params["selected"] = json!([chosen["selection"]]);

    let applied = s.execute(REMOVE_LOOPS, &params).unwrap();
    assert_eq!(loops(&applied["loop_removal"]).len(), 1, "{applied}");
    assert_eq!(applied["loop_removal"]["exclusions"], json!({}), "{applied}");
    let remaining = all_tracks(&s);
    assert!(upper1.is_disjoint(&remaining), "selected loop should be removed");
    assert!(upper2.is_subset(&remaining), "unselected loop should remain untouched");
    assert!(lower2.is_subset(&remaining), "unselected keep_tracks should remain untouched");

    let again = s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "expected_revision": s.revision(), "keep_tracks": keep})).unwrap();
    let again_rows = loops(&again["loop_removal"]);
    assert_eq!(again_rows.len(), 1, "{again}");
    assert_eq!(ids(&again_rows[0]["tracks"]), upper2);
}

/// Keeping the outer path of a nested loop coalesces dependent peeled chains into one
/// selectable candidate bound to the outer surviving endpoints, applies atomically in one
/// Undo/Redo step, and is idempotent on re-preview.
#[test]
fn keeping_outer_path_of_nested_loops_coalesces_and_applies_atomically() {
    // 1) Nested loops between two pads with keep_tracks = lower (outer route).
    {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        let (p1, p2) = (at(a.x_nm, 6 * MM), at(b.x_nm, 6 * MM));
        let middle = add(&mut s, front, &[a, p1, p2, b]);
        let lower = add(&mut s, front, &detour(a, b, -4 * MM));
        let outer = add(&mut s, front, &[p1, at(p1.x_nm, 10 * MM), at(p2.x_nm, 10 * MM), p2]);
        let groups = pad_groups(&s);
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let revision = s.revision();

        let mut params = json!({"board": board(&s), "expected_revision": revision, "keep_tracks": lower});
        let preview = s.execute(REMOVE_LOOPS, &params).unwrap();
        let rows = loops(&preview["loop_removal"]);
        assert_eq!(rows.len(), 1, "{preview}");
        assert!(rows[0]["selection"].is_string(), "{preview}");
        assert!(rows[0]["exclusion"].is_null(), "{preview}");
        assert_eq!(ids(&rows[0]["tracks"]), &middle | &outer, "{preview}");
        assert_eq!(ids(&rows[0]["retained"]["tracks"]), lower, "{preview}");
        assert_length(&rows[0], 32 * MM);

        params["selected"] = json!([rows[0]["selection"]]);
        let applied = s.execute(REMOVE_LOOPS, &params).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(all_tracks(&s), lower);
        assert_eq!(pad_groups(&s), groups);
        assert_eq!(loops(&applied["loop_removal"]).len(), 1, "{applied}");
        let after = encode_documents(s.snapshot().unwrap()).unwrap();

        let again = s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "expected_revision": s.revision(), "keep_tracks": lower})).unwrap();
        assert!(loops(&again["loop_removal"]).is_empty(), "{again}");

        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        s.apply("edit.redo", &json!({})).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    }

    // 2) Nested branch at an unpinned junction W on A-W-B with keep_tracks = T_2, applied as
    //    a reviewed subset alongside a second independent loop.
    {
        let (mut s, front) = blank_two_layer_board();
        let (a, w, b) = (at(0, 0), at(10 * MM, 0), at(20 * MM, 0));
        let spur_l = add(&mut s, front, &[at(-5 * MM, 0), a]);
        let spur_r = add(&mut s, front, &[b, at(25 * MM, 0)]);
        let t_a1 = add(&mut s, front, &[a, at(0, 8 * MM), at(10 * MM, 8 * MM), w]);
        let t_a2 = add(&mut s, front, &[a, w]);
        let t_b = add(&mut s, front, &[w, b]);
        let t_2 = add(&mut s, front, &detour(a, b, -6 * MM));

        let (c, d) = (at(0, 40 * MM), at(10 * MM, 40 * MM));
        let _c_l = add(&mut s, front, &[at(-5 * MM, 40 * MM), c]);
        let _d_r = add(&mut s, front, &[d, at(15 * MM, 40 * MM)]);
        let upper2 = add(&mut s, front, &detour(c, d, 48 * MM));
        let lower2 = add(&mut s, front, &detour(c, d, 36 * MM));

        let keep = &t_2 | &lower2;
        let nested_tracks = &(&t_a1 | &t_a2) | &t_b;
        let mut params = json!({"board": board(&s), "expected_revision": s.revision(), "keep_tracks": keep});
        let preview = s.execute(REMOVE_LOOPS, &params).unwrap();
        let rows = loops(&preview["loop_removal"]);
        assert_eq!(rows.len(), 2, "{preview}");
        let nested_row = rows.iter().find(|row| ids(&row["tracks"]) == nested_tracks).expect("coalesced nested candidate");
        assert!(nested_row["selection"].is_string(), "{preview}");
        assert_eq!(ids(&nested_row["retained"]["tracks"]), t_2, "{preview}");

        params["selected"] = json!([nested_row["selection"]]);
        let applied = s.execute(REMOVE_LOOPS, &params).unwrap();
        assert_eq!(loops(&applied["loop_removal"]).len(), 1, "{applied}");
        assert_eq!(applied["loop_removal"]["exclusions"], json!({}), "{applied}");
        let remaining = all_tracks(&s);
        assert!(nested_tracks.is_disjoint(&remaining), "nested branch should be removed");
        assert!(t_2.is_subset(&remaining) && spur_l.is_subset(&remaining) && spur_r.is_subset(&remaining));
        assert!(upper2.is_subset(&remaining) && lower2.is_subset(&remaining));
    }
}

/// An unlocked corner stub retained solely by `keep_tracks` triggers the connectivity veto
/// without being reported in `kept_locked` or misclassified as `"locked track"`.
#[test]
fn unlocked_corner_stub_in_keep_tracks_is_not_reported_as_locked() {
    let (mut s, front) = blank_two_layer_board();
    let step = DEFAULT_WIDTH_NM / 4;
    let _leg1 = *add(&mut s, front, &[at(0, 0), at(20 * MM - step, 0)]).iter().next().unwrap();
    let stub = *add(&mut s, front, &[at(20 * MM - step, 0), at(20 * MM, step)]).iter().next().unwrap();
    let _leg2 = *add(&mut s, front, &[at(20 * MM, step), at(20 * MM, 20 * MM)]).iter().next().unwrap();
    let alt = add(&mut s, front, &[at(4 * MM, 0), at(4 * MM, 16 * MM), at(20 * MM, 16 * MM)]);
    let alt_vec: Vec<Uuid> = alt.iter().copied().collect();
    s.apply(SET_COPPER_LOCKED, &json!({"board": board(&s), "tracks": alt_vec, "locked": true, "expected_revision": s.revision()})).unwrap();

    let mut keep = alt;
    keep.insert(stub);
    let preview = s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "expected_revision": s.revision(), "keep_tracks": keep})).unwrap();
    let report = &preview["loop_removal"];
    assert!(loops(report).is_empty(), "{report}");
    assert!(!ids(&report["kept_locked"]).contains(&stub), "unlocked stub must not appear in kept_locked: {report}");
    assert_eq!(report["exclusions"][stub.to_string()], "kept by keep_tracks", "{report}");
    assert!(all_tracks(&s).contains(&stub));
}

/// Preview excludes any resolved loop that shares an original track (directly or
/// transitively) with an excluded loop so it never advertises an unapplicable selection ID,
/// while preserving joint apply once all sharing loops are resolved.
#[test]
fn shared_original_propagates_exclusion_and_allows_joint_apply() {
    let step = DEFAULT_WIDTH_NM / 4;

    // 1) Direct shared-original conflict on the shared horizontal track fixture.
    for reversed in [false, true] {
        let (mut s, front) = blank_two_layer_board();
        let mut project = s.project().unwrap().clone();
        let tracks = &mut std::sync::Arc::make_mut(&mut project.board).tracks;

        let mk = |id: u128, start: Point, end: Point, locked: bool| Track {
            id: Uuid::from_u128(id),
            layer: front,
            width_nm: DEFAULT_WIDTH_NM,
            start,
            end,
            locked,
        };

        let shared_horiz = Uuid::from_u128(1);
        let (left_y, right_y) = if reversed { (16 * MM, 14 * MM) } else { (14 * MM, 16 * MM) };
        let (left_base, right_base): (u128, u128) = if reversed { (20, 10) } else { (10, 20) };

        let (h_start, h_end) = if reversed { (at(40 * MM - step, 0), at(step, 0)) } else { (at(step, 0), at(40 * MM - step, 0)) };
        tracks.push(mk(1, h_start, h_end, false));

        let left_leg = Uuid::from_u128(left_base + 2);
        let left_alt_1 = Uuid::from_u128(left_base + 3);
        let left_alt_2 = Uuid::from_u128(left_base + 4);
        tracks.push(mk(left_base + 1, at(step, 0), at(0, step), false));
        tracks.push(mk(left_base + 2, at(0, step), at(0, 20 * MM), false));
        tracks.push(mk(left_base + 3, at(16 * MM, 0), at(16 * MM, left_y), true));
        tracks.push(mk(left_base + 4, at(16 * MM, left_y), at(0, left_y), true));

        let right_leg = Uuid::from_u128(right_base + 2);
        let right_alt_1 = Uuid::from_u128(right_base + 3);
        let right_alt_2 = Uuid::from_u128(right_base + 4);
        tracks.push(mk(right_base + 1, at(40 * MM - step, 0), at(40 * MM, step), false));
        tracks.push(mk(right_base + 2, at(40 * MM, step), at(40 * MM, 20 * MM), false));
        tracks.push(mk(right_base + 3, at(24 * MM, 0), at(24 * MM, right_y), true));
        tracks.push(mk(right_base + 4, at(24 * MM, right_y), at(40 * MM, right_y), true));

        tracks.sort_by_key(|track| track.id);
        s.open_snapshot(std::sync::Arc::new(project));

        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let revision = s.revision();

        // Only the left locked bypass is in keep_tracks: right is ambiguous, so left shares
        // shared_horiz with an excluded row and must be excluded with no selection ID.
        let left_only = json!({"board": board(&s), "expected_revision": revision, "keep_tracks": [left_alt_1, left_alt_2]});
        let left_only_preview = s.execute(REMOVE_LOOPS, &left_only).unwrap();
        let rows = loops(&left_only_preview["loop_removal"]);
        assert_eq!(rows.len(), 2, "reversed={reversed}: {left_only_preview}");
        let left_row = rows.iter().find(|r| ids(&r["tracks"]).contains(&left_leg)).expect("left row");
        let right_row = rows.iter().find(|r| ids(&r["tracks"]).contains(&right_leg)).expect("right row");
        assert!(right_row["selection"].is_null(), "reversed={reversed}: {left_only_preview}");
        assert_eq!(
            right_row["exclusion"], "ambiguous: identify the complete retained path with keep_tracks",
            "reversed={reversed}: {left_only_preview}"
        );
        assert!(left_row["selection"].is_null(), "reversed={reversed}: {left_only_preview}");
        assert_eq!(left_row["exclusion"], "shares original copper with an excluded loop", "reversed={reversed}: {left_only_preview}");
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

        // Including both locked bypasses resolves both rows; single-row apply is still
        // rejected by the apply-time conflict check, while joint apply succeeds atomically.
        let both_keep = [left_alt_1, left_alt_2, right_alt_1, right_alt_2];
        let both_params = json!({"board": board(&s), "expected_revision": revision, "keep_tracks": both_keep});
        let both_preview = s.execute(REMOVE_LOOPS, &both_params).unwrap();
        let rows = loops(&both_preview["loop_removal"]);
        assert_eq!(rows.len(), 2, "reversed={reversed}: {both_preview}");
        let left_id = rows.iter().find(|r| ids(&r["tracks"]).contains(&left_leg)).unwrap()["selection"].clone();
        let right_id = rows.iter().find(|r| ids(&r["tracks"]).contains(&right_leg)).unwrap()["selection"].clone();
        assert!(left_id.is_string() && right_id.is_string(), "reversed={reversed}: {both_preview}");

        let one_params = json!({"board": board(&s), "expected_revision": revision, "keep_tracks": both_keep, "selected": [left_id]});
        let err = s.execute(REMOVE_LOOPS, &one_params).unwrap_err();
        assert!(err.to_string().contains("stale, conflicting or unsafe"), "reversed={reversed}: {err}");
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

        let all_params = json!({"board": board(&s), "expected_revision": revision, "keep_tracks": both_keep, "selected": [left_id, right_id]});
        let applied = s.execute(REMOVE_LOOPS, &all_params).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(loops(&applied["loop_removal"]).len(), 2, "reversed={reversed}: {applied}");
        let split_originals: BTreeSet<Uuid> = applied["loop_removal"]["split_tracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["original"].as_str().unwrap().parse().unwrap())
            .collect();
        assert_eq!(split_originals, BTreeSet::from([shared_horiz, left_leg, right_leg]), "reversed={reversed}: {applied}");

        let rerun_params = json!({"board": board(&s), "expected_revision": s.revision(), "keep_tracks": both_keep});
        let rerun = s.execute(REMOVE_LOOPS, &rerun_params).unwrap();
        assert!(loops(&rerun["loop_removal"]).is_empty(), "reversed={reversed}: {rerun}");
    }

    // 2) Transitive shared-original conflict: left shares shared_horiz with right, and right
    //    shares right_leg with bottom. Leaving bottom ambiguous excludes all three.
    {
        let (mut s, front) = blank_two_layer_board();
        let mut project = s.project().unwrap().clone();
        let tracks = &mut std::sync::Arc::make_mut(&mut project.board).tracks;

        let mk = |id: u128, start: Point, end: Point, locked: bool| Track {
            id: Uuid::from_u128(id),
            layer: front,
            width_nm: DEFAULT_WIDTH_NM,
            start,
            end,
            locked,
        };

        tracks.push(mk(1, at(step, 0), at(40 * MM - step, 0), false));

        let left_leg = Uuid::from_u128(12);
        let left_alt_1 = Uuid::from_u128(13);
        let left_alt_2 = Uuid::from_u128(14);
        tracks.push(mk(11, at(step, 0), at(0, step), false));
        tracks.push(mk(12, at(0, step), at(0, 20 * MM), false));
        tracks.push(mk(13, at(16 * MM, 0), at(16 * MM, 14 * MM), true));
        tracks.push(mk(14, at(16 * MM, 14 * MM), at(0, 14 * MM), true));

        let right_stub = Uuid::from_u128(21);
        let right_alt_1 = Uuid::from_u128(23);
        let right_alt_2 = Uuid::from_u128(24);
        tracks.push(mk(21, at(40 * MM - step, 0), at(40 * MM, step), false));
        tracks.push(mk(22, at(40 * MM, step), at(40 * MM, 40 * MM - step), false));
        tracks.push(mk(23, at(24 * MM, 0), at(24 * MM, 16 * MM), true));
        tracks.push(mk(24, at(24 * MM, 16 * MM), at(40 * MM, 16 * MM), true));

        let bot_leg = Uuid::from_u128(32);
        let bot_alt_1 = Uuid::from_u128(33);
        let bot_alt_2 = Uuid::from_u128(34);
        tracks.push(mk(31, at(40 * MM, 40 * MM - step), at(40 * MM - step, 40 * MM), false));
        tracks.push(mk(32, at(40 * MM - step, 40 * MM), at(20 * MM, 40 * MM), false));
        tracks.push(mk(33, at(40 * MM, 24 * MM), at(26 * MM, 24 * MM), true));
        tracks.push(mk(34, at(26 * MM, 24 * MM), at(26 * MM, 40 * MM), true));

        tracks.sort_by_key(|track| track.id);
        s.open_snapshot(std::sync::Arc::new(project));

        let revision = s.revision();
        let partial_keep = [left_alt_1, left_alt_2, right_alt_1, right_alt_2];
        let preview = s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "expected_revision": revision, "keep_tracks": partial_keep})).unwrap();
        let rows = loops(&preview["loop_removal"]);
        assert_eq!(rows.len(), 3, "{preview}");
        let left_row = rows.iter().find(|r| ids(&r["tracks"]).contains(&left_leg)).expect("left row");
        let right_row = rows.iter().find(|r| ids(&r["tracks"]).contains(&right_stub)).expect("right row");
        let bot_row = rows.iter().find(|r| ids(&r["tracks"]).contains(&bot_leg)).expect("bottom row");
        assert!(left_row["selection"].is_null() && right_row["selection"].is_null() && bot_row["selection"].is_null(), "{preview}");
        assert_eq!(bot_row["exclusion"], "ambiguous: identify the complete retained path with keep_tracks", "{preview}");
        assert_eq!(right_row["exclusion"], "shares original copper with an excluded loop", "{preview}");
        assert_eq!(left_row["exclusion"], "shares original copper with an excluded loop", "{preview}");

        let all_keep = [left_alt_1, left_alt_2, right_alt_1, right_alt_2, bot_alt_1, bot_alt_2];
        let resolved = s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "expected_revision": revision, "keep_tracks": all_keep})).unwrap();
        let selections: Vec<_> = loops(&resolved["loop_removal"]).iter().map(|r| r["selection"].clone()).collect();
        assert_eq!(selections.len(), 3, "{resolved}");
        assert!(selections.iter().all(Value::is_string), "{resolved}");

        let apply_params = json!({"board": board(&s), "expected_revision": revision, "keep_tracks": all_keep, "selected": selections});
        let applied = s.execute(REMOVE_LOOPS, &apply_params).unwrap();
        assert_eq!(loops(&applied["loop_removal"]).len(), 3, "{applied}");
        let rerun = s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "expected_revision": s.revision(), "keep_tracks": all_keep})).unwrap();
        assert!(loops(&rerun["loop_removal"]).is_empty(), "{rerun}");
    }
}
