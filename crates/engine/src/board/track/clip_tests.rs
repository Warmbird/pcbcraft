use super::{
    Copper, Track,
    clip::{SELECTION_LIMIT, same_partition},
    lands,
    tests::{copper_layers, route, routed_fixture, view},
};
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, CLIP_DANGLING_TRACKS, CommandError, SET_COPPER_LOCKED, SET_TEST_POINT, Session, SessionScope,
    board::{
        arc,
        route_quality::ROUTE_QUALITY,
        setup::LayerPurpose,
        teardrop::{self, EDIT_TEARDROPS, Length, Parameters, Record},
        zones::ADD_ZONE,
    },
    persistence::{decode_documents, encode_documents},
    schematic::Point,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// A board point in nanometres.
fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// The UUIDs of every track on the fixture board.
fn tracks(s: &Session) -> BTreeSet<Uuid> {
    view(s).tracks().iter().map(|t| t.id).collect()
}

/// Route one straight track from `a` to `b` and return its UUID.
fn add(s: &mut Session, layer: Uuid, a: Point, b: Point) -> Uuid {
    let old = tracks(s);
    route(s, layer, &[a, b]).unwrap();
    *tracks(s).difference(&old).next().unwrap()
}

/// Clip params for `selection` at the current revision.
fn params(s: &Session, selection: &BTreeSet<Uuid>, dry_run: bool) -> Value {
    json!({"board":view(s).target.board,"tracks":selection,"dry_run":dry_run,"expected_revision":s.revision()})
}

/// The fixture's pad centres per net, sorted along x, the net with the most pads first.
fn net_pads(s: &Session) -> Vec<Vec<Point>> {
    let mut by_net: BTreeMap<usize, Vec<Point>> = BTreeMap::new();
    for footprint in view(s).footprints() {
        for pad in footprint.pads {
            if let Some(membership) = pad.net_membership {
                by_net.entry(membership).or_default().push(pad.center);
            }
        }
    }
    let mut rows: Vec<_> = by_net
        .into_values()
        .map(|mut pads| {
            pads.sort_by_key(|pad| pad.x_nm);
            pads
        })
        .collect();
    rows.sort_by_key(|pads| std::cmp::Reverse(pads.len()));
    rows
}

/// Dangling ends the route-quality report finds on the board.
fn dangling_ends(s: &mut Session) -> usize {
    let report = s.execute(ROUTE_QUALITY, &json!({})).unwrap()["route_quality"].clone();
    report["findings"].as_array().unwrap().iter().filter(|finding| finding["kind"] == "dangling_end").count()
}

/// Three chained free stubs are clipped, and then the stub they hung from is clipped back to
/// its test-point pad, which keeps its island; dry run, apply, save/reopen and undo agree.
/// Selecting the removed tracks again is refused and changes nothing.
#[test]
fn clip_three_free_stubs_retains_test_point_and_copper_connectivity() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let land = lands(view(&s)).into_iter().filter(|land| land.layers.contains(&front)).min_by_key(|land| land.center.y_nm).unwrap();
    let p = land.center;
    let root = at(p.x_nm, p.y_nm - 5_000_000);
    let t0 = at(root.x_nm, root.y_nm - 3_000_000);
    let t1 = at(t0.x_nm, t0.y_nm - 3_000_000);
    let t2 = at(root.x_nm + 3_000_000, root.y_nm);
    s.apply(
        SET_TEST_POINT,
        &json!({"board":view(&s).target.board,"expected_revision":s.revision(),"purpose":"fabrication","sides":"top",
        "target":{"kind":"pad","footprint":land.key.0,"pad":land.key.1}}),
    )
    .unwrap();
    let anchored = add(&mut s, front, p, root);
    let mut drops = BTreeSet::from([add(&mut s, front, root, t0), add(&mut s, front, t0, t1), add(&mut s, front, root, t2)]);
    let before = view(&s).copper().unwrap();
    assert_eq!(before.tracks[&anchored], before.pads[&land.key]);
    assert!(drops.iter().all(|id| before.tracks[id] == before.tracks[&anchored]));
    drops.insert(anchored);
    assert_eq!(dangling_ends(&mut s), 2, "the tips of the two free branches off root");
    let revision = s.revision();
    let snapshot = encode_documents(s.snapshot().unwrap()).unwrap();
    let selection = tracks(&s);
    let preview = params(&s, &selection, true);
    let outcome = s.execute(CLIP_DANGLING_TRACKS, &preview).unwrap()["clip_dangling_tracks"].clone();
    assert_eq!(outcome["removed"], json!(drops));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), snapshot);
    let apply = params(&s, &selection, false);
    assert_eq!(s.execute(CLIP_DANGLING_TRACKS, &apply).unwrap()["clip_dangling_tracks"], outcome);
    assert_eq!(s.revision(), revision + 1);
    let after = view(&s).copper().unwrap();
    assert!(tracks(&s).is_empty());
    assert!(after.pads.contains_key(&land.key));
    assert!(same_partition(&before, &after, &drops));
    assert_eq!(dangling_ends(&mut s), 0);
    let repeat = params(&s, &drops, false);
    assert!(matches!(s.execute(CLIP_DANGLING_TRACKS, &repeat), Err(CommandError::InvalidParams(_))));
    assert_eq!(s.revision(), revision + 1);
    let restored = decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    let final_view = restored.board_view(restored.board_target().unwrap()).unwrap();
    assert_eq!(final_view.tracks(), view(&s).tracks());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), snapshot);
}

/// A crossbar whose only contact is a locked stem landing mid-stroke dangles on both sides and
/// is removed, while the locked stem stays and is reported; an off-layer crossing is not a
/// contact, so the crossing track is clipped too. A stale revision is refused.
#[test]
fn clip_removes_crossbar_on_locked_stem_keeps_locked_ignores_off_layer_crossing() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let base = at(-30_000_000, -30_000_000);
    let middle = at(-27_000_000, -30_000_000);
    let locked = add(&mut s, layers[0], middle, at(-27_000_000, -35_000_000));
    s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"expected_revision":s.revision(),"tracks":[locked],"locked":true})).unwrap();
    let horiz = add(&mut s, layers[0], base, at(-24_000_000, -30_000_000));
    let crossing = add(&mut s, layers[1], at(-29_000_000, -33_000_000), at(-29_000_000, -27_000_000));
    let p = params(&s, &tracks(&s), false);
    let r = s.execute(CLIP_DANGLING_TRACKS, &p).unwrap();
    assert_eq!(r["clip_dangling_tracks"]["removed"], json!(BTreeSet::from([crossing, horiz])));
    assert_eq!(r["clip_dangling_tracks"]["locked"], json!([locked]));
    assert_eq!(tracks(&s), BTreeSet::from([locked]));
    let history = (s.undo.len(), s.redo.len());
    let revision = s.revision();
    let snapshot = s.snapshot().unwrap();
    assert!(matches!(s.execute(CLIP_DANGLING_TRACKS, &p), Err(CommandError::StaleRevision { .. })));
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
    assert_eq!((s.undo.len(), s.redo.len()), history);
}

/// Clip with every track selected must refuse on both `execute` and `prepare_copper_edit`
/// with `expected` and leave the project unchanged.
fn assert_refused(s: &mut Session, expected: CommandError) {
    let snapshot = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    let p = params(s, &tracks(s), false);
    assert_eq!(s.execute(CLIP_DANGLING_TRACKS, &p).unwrap_err(), expected);
    assert_eq!(s.prepare_copper_edit(CLIP_DANGLING_TRACKS, &p).err().unwrap(), expected);
    assert_eq!((s.undo.len(), s.redo.len()), history);
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), snapshot);
}

/// Add a via at `at` with the test size.
fn add_via(s: &mut Session, at: Point) {
    s.apply(ADD_VIA, &json!({"at": at, "via_diameter_nm": 500_000, "via_drill_nm": 300_000, "expected_revision": s.revision()})).unwrap();
}

/// A track between two vias with an unlocked stem landing mid-stroke has no free end: with only
/// it selected nothing is clipped (`changed: false`, revision and history unchanged, so no undo
/// step). With the stem selected too, the stem is clipped back to the junction and the track stays.
#[test]
fn clip_keeps_track_between_vias_and_noop_leaves_history() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    add_via(&mut s, at(-30_000_000, -30_000_000));
    add_via(&mut s, at(-24_000_000, -30_000_000));
    let stem = add(&mut s, front, at(-27_000_000, -30_000_000), at(-27_000_000, -35_000_000));
    let horiz = add(&mut s, front, at(-30_000_000, -30_000_000), at(-24_000_000, -30_000_000));
    assert_eq!(tracks(&s), BTreeSet::from([stem, horiz]));
    let snapshot = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    let only = params(&s, &BTreeSet::from([horiz]), false);
    let r = s.execute(CLIP_DANGLING_TRACKS, &only).unwrap()["clip_dangling_tracks"].clone();
    assert_eq!(r["removed"], json!([]));
    assert_eq!(r["trimmed"], json!([]));
    assert_eq!(r["changed"], false);
    assert_eq!(s.revision(), revision);
    assert_eq!((s.undo.len(), s.redo.len()), history);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), snapshot);
    let both = params(&s, &BTreeSet::from([stem, horiz]), false);
    let r = s.execute(CLIP_DANGLING_TRACKS, &both).unwrap()["clip_dangling_tracks"].clone();
    assert_eq!(r["removed"], json!([stem]));
    assert_eq!(r["changed"], true);
    assert_eq!(tracks(&s), BTreeSet::from([horiz]));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), snapshot);
}

/// A stub hanging from a via is clipped back to the via: the free track goes first, then the
/// track it hung from, which touches only the via; the via stays.
#[test]
fn clip_removes_via_stub_back_to_the_via() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let via = at(-30_000_000, -30_000_000);
    add_via(&mut s, via);
    let anchored = add(&mut s, front, via, at(-27_000_000, -30_000_000));
    let free = add(&mut s, front, at(-27_000_000, -30_000_000), at(-27_000_000, -33_000_000));
    let vias = view(&s).vias().to_vec();
    let p = params(&s, &tracks(&s), false);
    let r = s.execute(CLIP_DANGLING_TRACKS, &p).unwrap()["clip_dangling_tracks"].clone();
    assert_eq!(r["removed"], json!(BTreeSet::from([anchored, free])));
    assert!(tracks(&s).is_empty());
    assert_eq!(view(&s).vias(), vias.as_slice());
}

/// A trunk between two pads with a branch to a third pad keeps every routed track, while a stub
/// off the trunk's junction and a stub off another net's pad are removed back to the junction
/// and the pad. The route-quality report then finds no dangling end, and a second run changes nothing.
#[test]
fn clip_keeps_branch_to_pad_and_removes_stubs_off_junction_and_pad() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let pads = net_pads(&s);
    let (a, b) = (&pads[0], &pads[1]);
    let up = a[0].y_nm - 3_000_000;
    let (j0, j1, j2) = (at(a[0].x_nm, up), at(a[1].x_nm, up), at(a[2].x_nm, up));
    let trunk = [add(&mut s, front, a[0], j0), add(&mut s, front, j0, j1), add(&mut s, front, j1, a[1])];
    let branch = [add(&mut s, front, j1, j2), add(&mut s, front, j2, a[2])];
    let junction_stub = add(&mut s, front, j1, at(j1.x_nm, up - 1_000_000));
    let pad_stub = add(&mut s, front, b[0], at(b[0].x_nm, b[0].y_nm + 2_000_000));
    assert_eq!(dangling_ends(&mut s), 2);
    let before = view(&s).copper().unwrap();
    let revision = s.revision();
    let r = s.execute(CLIP_DANGLING_TRACKS, &params(&s, &tracks(&s), false)).unwrap()["clip_dangling_tracks"].clone();
    let stubs = BTreeSet::from([junction_stub, pad_stub]);
    assert_eq!(r["removed"], json!(stubs));
    assert_eq!(r["trimmed"], json!([]));
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(tracks(&s), trunk.into_iter().chain(branch).collect::<BTreeSet<_>>());
    assert!(same_partition(&before, &view(&s).copper().unwrap(), &stubs));
    assert_eq!(dangling_ends(&mut s), 0);
    let repeat = s.execute(CLIP_DANGLING_TRACKS, &params(&s, &tracks(&s), false)).unwrap()["clip_dangling_tracks"].clone();
    assert_eq!(repeat["changed"], false);
    assert_eq!(repeat["removed"], json!([]));
    assert_eq!(s.revision(), revision + 1);
}

/// A run from a pad whose far end overhangs the branch landing on it mid-stroke is shortened
/// back to that junction on its own centreline: the report lists it before and after, the
/// route-quality report then finds no dangling end, a second run changes nothing, and one undo
/// restores the overhang.
#[test]
fn clip_trims_overhang_past_midspan_junction() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let a = net_pads(&s).remove(0);
    let up = a[0].y_nm - 3_000_000;
    let (corner, junction, overhang) = (at(a[0].x_nm, up), at(a[1].x_nm, up), at(a[1].x_nm + 1_000_000, up));
    let leg = add(&mut s, front, a[0], corner);
    let branch = add(&mut s, front, junction, a[1]);
    let run = add(&mut s, front, corner, overhang);
    assert_eq!(tracks(&s), BTreeSet::from([leg, branch, run]));
    assert_eq!(dangling_ends(&mut s), 1);
    let snapshot = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let preview = s.execute(CLIP_DANGLING_TRACKS, &params(&s, &tracks(&s), true)).unwrap()["clip_dangling_tracks"].clone();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), snapshot);
    let r = s.execute(CLIP_DANGLING_TRACKS, &params(&s, &tracks(&s), false)).unwrap()["clip_dangling_tracks"].clone();
    assert_eq!(r, preview);
    assert_eq!(r["removed"], json!([]));
    assert_eq!(r["trimmed"], json!([run]));
    assert_eq!(r["changed"], true);
    assert_eq!(r["before"][0]["end"], json!(overhang));
    assert_eq!(r["after"][0]["end"], json!(junction));
    assert_eq!(s.revision(), revision + 1);
    let shortened = view(&s).tracks().iter().find(|track| track.id == run).unwrap().clone();
    assert_eq!((shortened.start, shortened.end), (corner, junction));
    assert_eq!(tracks(&s), BTreeSet::from([leg, branch, run]));
    assert_eq!(dangling_ends(&mut s), 0);
    let repeat = s.execute(CLIP_DANGLING_TRACKS, &params(&s, &tracks(&s), false)).unwrap()["clip_dangling_tracks"].clone();
    assert_eq!(repeat["changed"], false);
    assert_eq!(repeat["trimmed"], json!([]));
    assert_eq!(s.revision(), revision + 1);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), snapshot);
}

/// A crossbar with both ends free and two branches landing mid-stroke is kept whole: trimming
/// both sides is not modelled, and removing it would change which copper joins.
#[test]
fn clip_keeps_crossbar_with_two_midspan_branches_whole() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    add(&mut s, front, at(-27_000_000, -30_000_000), at(-27_000_000, -35_000_000));
    add(&mut s, front, at(-23_000_000, -30_000_000), at(-23_000_000, -35_000_000));
    let crossbar = add(&mut s, front, at(-30_000_000, -30_000_000), at(-20_000_000, -30_000_000));
    let snapshot = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let r = s.execute(CLIP_DANGLING_TRACKS, &params(&s, &BTreeSet::from([crossbar]), false)).unwrap()["clip_dangling_tracks"].clone();
    assert_eq!(r["changed"], false);
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), snapshot);
}

/// Zones, arcs and teardrops are refused before anything changes.
#[test]
fn clip_refuses_zone_arc_and_teardrop_boards() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    add(&mut s, front, at(-30_000_000, -30_000_000), at(-27_000_000, -30_000_000));
    let nets = s.project().unwrap().inspect_net_registry().unwrap();
    let square =
        [(-40_000_000, -40_000_000), (-35_000_000, -40_000_000), (-35_000_000, -35_000_000), (-40_000_000, -35_000_000)].map(|(x, y)| at(x, y));
    s.apply(
        ADD_ZONE,
        &json!({"layer":front,"points":square,"target":{"kind":"derived","anchor":nets["nets"][0]["anchor"]},"expected_revision":s.revision()}),
    )
    .unwrap();
    assert_refused(&mut s, CommandError::Unavailable("Dangling-end clipping does not yet model copper zones.".into()));

    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let board = view(&s).target.board;
    add(&mut s, front, at(-30_000_000, -30_000_000), at(-27_000_000, -30_000_000));
    let record = json!({"id": Uuid::from_u128(0xa11c), "layer": front, "width_nm": 250_000, "center": {"x_nm": 0, "y_nm": 0},
        "start": {"x_nm": 5_000_000, "y_nm": 0}, "end": {"x_nm": 0, "y_nm": 5_000_000}, "direction": "clockwise"});
    s.apply(arc::SET_ARCS, &json!({"board": board, "expected_revision": s.revision(), "arcs": [record]})).unwrap();
    assert_refused(&mut s, CommandError::Unavailable(arc::UNSUPPORTED.into()));

    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let center = at(0, 20_000_000);
    let end = at(600_000, 20_000_000);
    s.apply(ADD_VIA, &json!({"at": center, "via_diameter_nm": 500_000, "via_drill_nm": 300_000, "expected_revision": s.revision()})).unwrap();
    s.apply(ADD_TRACKS, &json!({"layer": front, "width_nm": 100_000, "points": [center, end], "expected_revision": s.revision()})).unwrap();
    let target = view(&s).target;
    let outline = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [(-5_000_000, -5_000_000), (25_000_000, -5_000_000), (25_000_000, 45_000_000), (-5_000_000, 45_000_000)].map(|(x, y)| at(x, y));
    s.apply(ADD_DRAWING, &json!({"board": target.board, "layer": outline, "points": corners, "closed": true, "expected_revision": s.revision()}))
        .unwrap();
    let via = view(&s).vias().iter().find(|via| via.at == center).unwrap().id;
    let track = view(&s).tracks().iter().find(|track| track.start == center).unwrap().id;
    let record = Record {
        id: Uuid::from_u128(0x7ea1),
        via,
        track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    s.execute(
        EDIT_TEARDROPS,
        &json!({"board": target.board, "expected_revision": s.revision(), "edits": {"add": [record], "remove": []}, "dry_run": false}),
    )
    .unwrap();
    assert_refused(&mut s, CommandError::Unavailable(teardrop::UNSUPPORTED.into()));
}

/// An oversized selection is refused without changing the document or its edit history.
#[test]
fn clip_refuses_selection_over_cap() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    add(&mut s, front, at(-30_000_000, -30_000_000), at(-27_000_000, -30_000_000));
    let history = (s.undo.len(), s.redo.len());
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let ids: BTreeSet<_> = (1..=SELECTION_LIMIT as u128 + 1).map(Uuid::from_u128).collect();
    let p = params(&s, &ids, true);
    assert!(matches!(s.execute(CLIP_DANGLING_TRACKS, &p), Err(CommandError::InvalidParams(_))));
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    assert_eq!((s.undo.len(), s.redo.len()), history);
}

/// Reject noncanonical spellings even when they identify an existing track, in both preview and apply.
#[test]
fn clip_requires_canonical_track_ids() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let id = Uuid::from_u128(0xabcd);
    let mut project = s.project().unwrap().clone();
    Arc::make_mut(&mut project.board).tracks.push(Track {
        id,
        layer,
        width_nm: 250_000,
        start: at(-30_000_000, -30_000_000),
        end: at(-27_000_000, -30_000_000),
        locked: false,
    });
    s.open_snapshot(Arc::new(project));
    let revision = s.revision();
    let before = s.snapshot().unwrap();
    let mut p = params(&s, &BTreeSet::from([id]), true);
    assert_eq!(s.execute(CLIP_DANGLING_TRACKS, &p).unwrap()["clip_dangling_tracks"]["removed"], json!([id]));
    let text = id.to_string();
    for ids in [
        json!([]),
        json!([Uuid::nil()]),
        json!([id, id]),
        json!([id, text.to_uppercase()]),
        json!([text.to_uppercase()]),
        json!([id.simple().to_string()]),
        json!([id.braced().to_string()]),
        json!([id.urn().to_string()]),
        json!([format!("{text}\n")]),
    ] {
        p["tracks"] = ids;
        for dry_run in [true, false] {
            p["dry_run"] = json!(dry_run);
            assert!(matches!(s.execute(CLIP_DANGLING_TRACKS, &p), Err(CommandError::InvalidParams(_))), "{p}");
            assert!(matches!(s.prepare_copper_edit(CLIP_DANGLING_TRACKS, &p), Err(CommandError::InvalidParams(_))), "{p}");
            assert_eq!(s.revision(), revision);
            assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
            assert!(s.undo.is_empty() && s.redo.is_empty());
        }
    }
}

/// Two separate thin tracks overlap only the start cap of a wider one: an apparent leaf is actually their bridge.
#[test]
fn clip_refuses_to_split_copper_joined_by_a_wide_end_cap() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let left = add(&mut s, layer, at(-30_500_000, -32_000_000), at(-30_500_000, -30_000_000));
    let top = add(&mut s, layer, at(-30_000_000, -29_500_000), at(-30_000_000, -28_000_000));
    let islands = view(&s).copper().unwrap();
    assert_ne!(islands.tracks[&left], islands.tracks[&top]);
    let before_bridge = encode_documents(s.snapshot().unwrap()).unwrap();
    let old = tracks(&s);
    s.apply(ADD_TRACKS, &json!({"layer": layer, "width_nm": 1_000_000, "points": [at(-30_000_000, -30_000_000), at(-25_000_000, -30_000_000)], "expected_revision": s.revision()})).unwrap();
    let bridge = *tracks(&s).difference(&old).next().unwrap();
    let islands = view(&s).copper().unwrap();
    assert_eq!(islands.tracks[&left], islands.tracks[&top]);
    let revision = s.revision();
    let snapshot = s.snapshot().unwrap();
    for dry_run in [true, false] {
        let p = params(&s, &BTreeSet::from([bridge]), dry_run);
        assert_eq!(
            s.execute(CLIP_DANGLING_TRACKS, &p).unwrap_err(),
            CommandError::Unavailable("Clipping would change surviving copper connectivity.".into())
        );
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
    }
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bridge);
}

/// The surviving-connectivity check accepts a pure renumbering and refuses a merge, a split,
/// or a removed track that still survives; the command refuses with `Unavailable` on `false`.
#[test]
fn same_partition_requires_exact_island_bijection() {
    let [a, b, c] = [1u128, 2, 3].map(Uuid::from_u128);
    let copper = |tracks: &[(Uuid, usize)]| Copper { tracks: tracks.iter().copied().collect(), ..Copper::default() };
    let none = BTreeSet::new();
    assert!(same_partition(&copper(&[(a, 0), (b, 1)]), &copper(&[(a, 1), (b, 0)]), &none));
    assert!(!same_partition(&copper(&[(a, 0), (b, 1)]), &copper(&[(a, 0), (b, 0)]), &none), "merge");
    assert!(!same_partition(&copper(&[(a, 0), (b, 0)]), &copper(&[(a, 0), (b, 1)]), &none), "split");
    assert!(same_partition(&copper(&[(a, 0), (b, 0), (c, 0)]), &copper(&[(a, 0), (b, 0)]), &BTreeSet::from([c])));
    assert!(!same_partition(&copper(&[(a, 0), (c, 0)]), &copper(&[(a, 0), (c, 0)]), &BTreeSet::from([c])), "removed track survives");
}

/// `pcb.clip_dangling_tracks` prepares on the shared copper worker in resumable steps: dropping a
/// partial job cancels cleanly, `dry_run` validates on the worker without publishing, apply runs
/// full preparation once on the worker and not again on commit, and stale prepared edits are refused.
#[test]
fn clip_prepares_on_worker_honors_cancellation_dry_run_and_stale_refusal() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let t0 = add(&mut s, front, at(-30_000_000, -30_000_000), at(-27_000_000, -30_000_000));
    let t1 = add(&mut s, front, at(-27_000_000, -30_000_000), at(-24_000_000, -30_000_000));
    let chosen = BTreeSet::from([t0, t1]);
    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let apply_params = params(&s, &chosen, false);

    // Dropping a partially stepped job cancels cleanly with no state change.
    let mut canceled = s.prepare_copper_edit_owned(CLIP_DANGLING_TRACKS, apply_params.clone()).unwrap();
    assert!(!canceled.step(1), "clip must yield in bounded worker steps");
    drop(canceled);
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));

    // Dry run validates the candidate on the worker but is not effectful and does not publish.
    let preview_params = params(&s, &chosen, true);
    let before_preview = crate::pin_functions::FULL_PREPARATIONS.get();
    let mut preview_job = s.prepare_copper_edit_owned(CLIP_DANGLING_TRACKS, preview_params).unwrap();
    while !preview_job.step(8) {}
    assert!(crate::pin_functions::FULL_PREPARATIONS.get() > before_preview, "dry run validates candidate on worker");
    let prepared_preview = preview_job.take_result().unwrap().unwrap();
    assert!(prepared_preview.is_worker_prepared());
    assert!(!prepared_preview.is_effectful());
    let (preview_rev, preview_report) = s.commit_copper_edit_with_report(prepared_preview).unwrap();
    assert_eq!(preview_rev, rev);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));

    // Prepare a second job at the same revision to prove stale refusal after apply.
    let mut stale_job = s.prepare_copper_edit_owned(CLIP_DANGLING_TRACKS, apply_params.clone()).unwrap();
    while !stale_job.step(8) {}
    let stale_prepared = stale_job.take_result().unwrap().unwrap();

    // Apply validates once on the worker and publishes without re-running full preparation.
    let before_worker = crate::pin_functions::FULL_PREPARATIONS.get();
    let mut apply_job = s.prepare_copper_edit_owned(CLIP_DANGLING_TRACKS, apply_params).unwrap();
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), before_worker);
    while !apply_job.step(8) {}
    let after_worker = crate::pin_functions::FULL_PREPARATIONS.get();
    assert!(after_worker > before_worker, "worker must run full candidate validation");
    let prepared = apply_job.take_result().unwrap().unwrap();
    assert!(prepared.is_worker_prepared());
    assert!(prepared.is_effectful());
    let (new_rev, applied_report) = s.commit_copper_edit_with_report(prepared).unwrap();
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), after_worker, "commit must not re-run full preparation");
    assert_eq!(new_rev, rev + 1);
    assert_eq!(applied_report.unwrap()["clip_dangling_tracks"], preview_report.unwrap()["clip_dangling_tracks"]);
    assert!(tracks(&s).is_empty());

    // A prepared edit from the superseded revision is refused cleanly at commit.
    let snapshot = s.snapshot().unwrap();
    let history = (s.undo.len(), s.redo.len());
    assert!(matches!(s.commit_copper_edit_with_report(stale_prepared), Err(CommandError::InvalidParams(_))));
    assert_eq!(s.revision(), rev + 1);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
    assert_eq!((s.undo.len(), s.redo.len()), history);
}

/// Read-only sessions refuse `pcb.clip_dangling_tracks` on both execute and prepared paths
/// (even on dry run), and oversized reports are refused with `CapExceeded` without edits.
#[test]
fn clip_refuses_read_only_and_oversized_report() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let id = add(&mut s, front, at(-30_000_000, -30_000_000), at(-27_000_000, -30_000_000));
    let chosen = BTreeSet::from([id]);

    let mut ro = Session::with_scope(SessionScope::ReadOnly);
    ro.open_snapshot(s.snapshot().unwrap());
    let ro_before = ro.snapshot().unwrap();
    let ro_rev = ro.revision();
    for dry_run in [true, false] {
        let p = json!({"board": view(&ro).target.board, "tracks": chosen, "dry_run": dry_run, "expected_revision": ro_rev});
        assert!(matches!(ro.execute(CLIP_DANGLING_TRACKS, &p), Err(CommandError::OutOfScope { .. })));
        assert!(matches!(ro.prepare_copper_edit(CLIP_DANGLING_TRACKS, &p), Err(CommandError::OutOfScope { .. })));
        assert_eq!(ro.revision(), ro_rev);
        assert!(Arc::ptr_eq(&ro.snapshot().unwrap(), &ro_before));
        assert!(ro.undo.is_empty() && ro.redo.is_empty());
    }

    let rev = s.revision();
    let before = s.snapshot().unwrap();
    let history = (s.undo.len(), s.redo.len());
    for dry_run in [true, false] {
        let p = params(&s, &chosen, dry_run);
        assert!(matches!(s.clip_dangling_tracks_within(&p, 32), Err(CommandError::CapExceeded(_))));
        assert_eq!((s.undo.len(), s.redo.len()), history);
        assert_eq!(s.revision(), rev);
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    }
}

/// Every fan-out track starts on one pad and its far end overlaps its neighbours' ends, so none
/// dangles. Finding the pad contact must not hide the cost of collecting each fan's candidates.
#[test]
fn clip_charges_dense_pad_fan_contacts() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let start = lands(view(&s)).into_iter().find(|land| land.layers.contains(&layer)).unwrap().center;
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let mut chosen = BTreeSet::new();
    for n in 0..256_u16 {
        let id = Uuid::from_u128(0x7600_0000 + u128::from(n));
        chosen.insert(id);
        board.tracks.push(Track {
            id,
            layer,
            width_nm: 200_000,
            start,
            end: at(start.x_nm + 2_000_000, start.y_nm + i64::from(n) * 1_000),
            locked: false,
        });
    }
    board.tracks.sort_by_key(|t| t.id);
    s.open_snapshot(Arc::new(project));
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    // One kept track fits the budget. All 256 produce at least 256 * 257 hits.
    let one = params(&s, &BTreeSet::from([*chosen.first().unwrap()]), false);
    assert_eq!(s.execute(CLIP_DANGLING_TRACKS, &one).unwrap()["clip_dangling_tracks"]["changed"], false);
    for dry_run in [true, false] {
        let p = params(&s, &chosen, dry_run);
        assert_eq!(
            s.execute(CLIP_DANGLING_TRACKS, &p).unwrap_err(),
            CommandError::CapExceeded("Clip search exceeds 32768 candidate contacts; select fewer tracks.".into())
        );
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
        assert_eq!((s.undo.len(), s.redo.len()), history);
    }
}

/// Scale regression: clipping 1,000 selected free stubs on a 10,000-track board uses the spatial
/// clearance index and resumable island builder without scanning unselected pairs or mutating
/// unselected tracks.
#[test]
fn clip_large_board_uses_spatial_index_without_full_scan() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let mut ids = Vec::with_capacity(10_000);
    for n in 0..10_000i64 {
        let x = (-200 + (n % 100) * 4) * 1_000_000;
        let y = (-200 + (n / 100) * 4) * 1_000_000;
        let id = Uuid::from_u128(0x7600_0000 + n as u128);
        ids.push(id);
        board.tracks.push(Track { id, layer: front, width_nm: 200_000, start: at(x, y), end: at(x + 2_000_000, y), locked: false });
    }
    board.tracks.sort_by_key(|track| track.id);
    s.open_snapshot(Arc::new(project));

    let chosen: BTreeSet<Uuid> = ids[..1_000].iter().copied().collect();
    let p = params(&s, &chosen, false);
    let started = std::time::Instant::now();
    let r = s.execute(CLIP_DANGLING_TRACKS, &p).unwrap()["clip_dangling_tracks"].clone();
    let elapsed_ms = started.elapsed().as_millis();
    eprintln!("clip_large_board: 10000 tracks, {} selected -> {} ms", chosen.len(), elapsed_ms);
    assert_eq!(r["changed"], json!(true));
    assert_eq!(r["removed"].as_array().unwrap().len(), 1_000);
    assert_eq!(view(&s).tracks().len(), 9_000);
    assert!(ids[1_000..].iter().all(|id| view(&s).tracks().binary_search_by_key(id, |t| t.id).is_ok()));
}
