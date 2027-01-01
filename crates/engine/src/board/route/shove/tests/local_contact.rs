//! A reached shove plan must place as returned. With same-net merging off, placement lets a
//! displaced track come within clearance of other copper of its net only near a contact the
//! two already had; the planner holds its displacements to that same rule. Every case here
//! plans on the bundled dual-led example and submits the plan unchanged to `pcb.add_tracks`.
use super::*;
use crate::board::{clearance::ObjectKind, route::PLAN_ROUTE};

/// The bundled two-layer example board.
fn dual_led() -> Session {
    let mut s = Session::default();
    s.open_snapshot(crate::persistence::decode_packed(include_bytes!("../../../../../../../examples/dual-led.pc")).unwrap().project);
    s
}

fn nm(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Plan through the shared command, as a GUI or MCP client does.
fn plan(s: &mut Session, layer: Uuid, from: Point, to: Point, mode: &str, posture: &str, merge: bool) -> Value {
    let params = json!({"layer":layer,"from":from,"to":to,"mode":mode,"posture":posture,"merge_same_net":merge});
    s.execute(PLAN_ROUTE, &params).unwrap()["route_plan"].take()
}

/// Dry-run the plan exactly as returned: same points, width, replacements, via moves, merge
/// choice and revision.
fn place(s: &mut Session, plan: &Value) -> Result<Value, CommandError> {
    s.execute(
        ADD_TRACKS,
        &json!({"board":plan["board"],"layer":plan["layer"],"width_nm":plan["width_nm"],"points":plan["points"],
            "replacements":plan["replacements"],"via_moves":plan["via_moves"],"merge_same_net":plan["merge_same_net"],
            "expected_revision":s.revision(),"dry_run":true}),
    )
}

fn reached(plan: &Value) -> bool {
    plan["outcome"]["kind"] == "reached"
}

fn displaced(plan: &Value) -> usize {
    plan["replacements"].as_array().map_or(0, Vec::len)
}

/// The reported case: the direct elbow pushed a track across other copper of its own net, so
/// the preview reached and the unchanged submission was refused. The plan now reaches by a
/// push that placement accepts.
#[test]
fn the_reported_shove_reaches_with_a_plan_that_places() {
    let mut s = dual_led();
    let top = copper_layers(&s)[0];
    let plan = plan(&mut s, top, nm(-16_972_655, -1_802_344), nm(-12_075_080, 1_281_050), "shove", "orthogonal", false);
    assert!(reached(&plan), "{plan}");
    assert!(displaced(&plan) > 0, "{plan}");
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    place(&mut s, &plan).unwrap_or_else(|error| panic!("{error:?}: {plan}"));
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap(), "a dry run edits nothing");
}

/// Merging same-net copper is the explicit way to allow the new contact: the same request
/// keeps its direct elbow and its two pushed tracks, and places.
#[test]
fn merging_keeps_the_direct_shove_and_places_it() {
    let mut s = dual_led();
    let top = copper_layers(&s)[0];
    let (from, to) = (nm(-16_972_655, -1_802_344), nm(-12_075_080, 1_281_050));
    let plan = plan(&mut s, top, from, to, "shove", "orthogonal", true);
    assert!(reached(&plan), "{plan}");
    assert_eq!(plan["points"], json!([from, nm(to.x_nm, from.y_nm), to]));
    assert_eq!(displaced(&plan), 2, "{plan}");
    place(&mut s, &plan).unwrap_or_else(|error| panic!("{error:?}: {plan}"));
}

/// A push whose only way through brings the displaced track onto a pad of its own net that
/// it did not touch is blocked, moves nothing and names that pad. With merging on the same
/// push reaches and places.
#[test]
fn a_push_into_new_contact_with_its_own_net_is_blocked_and_names_the_copper() {
    let mut s = dual_led();
    let top = copper_layers(&s)[0];
    let (from, to) = (nm(-13_889_730, -5_221_634), nm(-6_030_551, -7_668_183));
    let blocked = plan(&mut s, top, from, to, "shove", "orthogonal", false);
    assert_eq!(blocked["outcome"]["kind"], "blocked", "{blocked}");
    assert_eq!(displaced(&blocked), 0, "{blocked}");
    let name = blocked["blocker"].as_str().unwrap_or_else(|| panic!("no blocker: {blocked}"));

    let merged = plan(&mut s, top, from, to, "shove", "orthogonal", true);
    assert!(reached(&merged), "{merged}");
    assert_eq!(displaced(&merged), 1, "{merged}");
    // The blocker is the pad in the way, on the one net of the track the push moves: not the
    // pushed track itself and not copper of another net.
    let pushed = merged["replacements"][0]["track"].as_str().unwrap_or_else(|| panic!("no pushed track: {merged}"));
    let query = query(&s);
    let copper = |name: &str| query.objects().iter().find(|object| object.name == name).unwrap_or_else(|| panic!("unknown copper {name}"));
    let (blocker, pushed) = (copper(name), copper(pushed));
    assert_eq!(blocker.kind, ObjectKind::Pad, "{name} is a pad");
    assert_eq!(pushed.kind, ObjectKind::Track);
    assert_eq!(pushed.intended_nets.len(), 1, "the pushed track has one net");
    assert_eq!(blocker.intended_nets, pushed.intended_nets, "{name} is on the pushed track's net");
    place(&mut s, &merged).unwrap_or_else(|error| panic!("{error:?}: {merged}"));
}

/// Two runs of one net displaced by the same route must not end up crossing each other or
/// lying on the same segment. Either the plan avoids it or the route is refused; a reached
/// plan places.
#[test]
fn displaced_runs_of_one_net_stay_apart() {
    let mut s = dual_led();
    let layers = copper_layers(&s);
    let cases = [(layers[1], nm(-3_775_036, -594_331), nm(5_498_139, 7_473_323)), (layers[0], nm(-8_694_445, 12_955_136), nm(-4_538_535, -274_191))];
    for (layer, from, to) in cases {
        let plan = plan(&mut s, layer, from, to, "shove_vias", "diagonal", false);
        if reached(&plan) {
            place(&mut s, &plan).unwrap_or_else(|error| panic!("{error:?}: {plan}"));
        } else {
            assert_eq!(displaced(&plan), 0, "{plan}");
        }
    }
}

/// Run a small captured planning step to completion, without allowing an unbounded wait.
fn run_step<T>(job: impl Future<Output = T>) -> T {
    use std::task::{Context, Poll, Waker};
    let mut job = std::pin::pin!(job);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..DEFAULT_BUDGET {
        if let Poll::Ready(result) = job.as_mut().poll(&mut cx) {
            return result;
        }
    }
    panic!("planning step did not complete");
}

/// Hold the two candidate displacements fixed so another search strategy cannot mask a
/// disagreement between the local-contact check and compound placement.
#[test]
fn board_rule_area_scopes_earlier_displaced_legs_like_placement() {
    // A top edge at 1 mm leaves the upper run outside, even on the selected layer.
    for (gap, spacing, layer, top, legal) in [
        (0, 0, 0, 17, false),
        (1, 0, 0, 17, true),
        (150_000, 100_000, 0, 17, true),
        (150_000, 100_000, 1, 17, false),
        (150_000, 100_000, 0, 10, false),
        (300_000, 500_000, 0, 17, false),
        (300_000, 500_000, 1, 17, true),
        (300_000, 500_000, 0, 10, true),
    ] {
        let mut s = board();
        let lower = add(&mut s, vec![p(0, 0), p(100, 0)], 200_000)[0];
        let upper = add(&mut s, vec![p(0, 20), p(100, 20)], 200_000)[0];
        let area = json!({"id":Uuid::from_u128(42),"name":"Channel","layers":[copper_layers(&s)[layer]],"containment":"center",
            "outline":{"min":p(-5, 3),"max":p(105, top)},"clearance_nm":spacing});
        let rules = view(&s).effective_rules().values;
        let params = json!({"board":view(&s).target.board,"rules":rules,"rule_areas":[area],"expected_revision":s.revision()});
        s.apply(crate::SET_RULES, &params).unwrap();
        let y = 1_000_000 + gap;
        let parts = [
            Replacement { track: lower, points: vec![p(0, 0), p(8, 8), p(92, 8), p(100, 0)] },
            Replacement { track: upper, points: vec![p(0, 20), nm(2_000_000 - y, y), nm(8_000_000 + y, y), p(100, 20)] },
        ];
        let request = Request { head: p(15, -20), target: p(85, -20), ..request(&s) };
        let query = query(&s);
        let preview = run_step(async {
            let chains = chains::capture(&query).await.unwrap();
            let pickup = pickup(&query, &request).unwrap();
            let progress = Arc::new(AtomicUsize::new(0));
            let empty = BTreeSet::new();
            let search = Search::prepare(&query, &chains, &request, DEFAULT_BUDGET, progress, pickup, PriorView::plain(&chains, &empty, &empty))
                .await
                .unwrap();
            if layer == 0 && top == 17 {
                // The lower track's protected cap and its displaced horizontal fragment have
                // the same name. Only the latter is inside the channel.
                let source = query.objects().iter().position(|o| o.name == lower.to_string()).unwrap();
                let mut overlay = RouteFragments::default();
                let moved = Contour::capsule(parts[0].points[1], parts[0].points[2], 100_000.);
                overlay.push(&query, moved, vec![request.layer], Some(source)).unwrap();
                let obstacles = RouteObstacles::new(&search.geometry, &overlay);
                let index = search.geometry.objects().len();
                assert_eq!(obstacles[index].name, obstacles[source].name);
                let probe = Contour::capsule(parts[1].points[1], parts[1].points[2], 100_000.);
                let mut batch = crate::board::clearance::RouteBatch::default();
                let hits = obstacles.probe_membership_batched(&probe, &[request.layer], &[], None, &mut batch).await.unwrap();
                let hit = hits.decisions.iter().find(|hit| hit.second == index).unwrap();
                assert_eq!(hit.clearance_nm, spacing);
                assert_eq!(obstacles.original_spacing(&[], &probe, &[request.layer], index), spacing);
                assert_eq!(obstacles.original_spacing(&[], &probe, &[request.layer], source), rules.clearance_nm);
                assert_eq!(!hit.touches && !hit.clearance_violation, legal);
            }
            let mut replaced = BTreeSet::new();
            let mut placed = Vec::new();
            for part in &parts {
                let member = chains.tracks.iter().find(|(_, t)| t.id == part.track).unwrap().0;
                let owner = chains.owner[*member];
                replaced.insert(owner);
                let chain = &chains.units[&owner];
                let run = std::slice::from_ref(part);
                let mut blocker = None;
                if !search.keeps_local_contacts(chain, run, &replaced, &placed, &mut blocker).await.unwrap() {
                    assert_eq!(blocker, Some(lower.to_string()));
                    return false;
                }
                placed.extend(final_legs(&chains, chain, run));
            }
            true
        });
        assert_eq!(preview, legal, "gap={gap} spacing={spacing} layer={layer} top={top}");
        let candidate = json!({"board":view(&s).target.board,"layer":request.layer,"width_nm":request.width_nm,"points":[request.head,request.target],
            "replacements":parts,"via_moves":[],"merge_same_net":false});
        let result = place(&mut s, &candidate);
        assert_eq!(result.is_ok(), legal, "gap={gap} spacing={spacing} layer={layer} top={top}: {result:?}");
        if let Err(error) = result {
            assert!(matches!(error, CommandError::InvalidParams(ref message) if message.contains("clearance")), "{error:?}");
        }
    }
}

/// A zero minimum does not invalidate a retained source junction. The wider stationary
/// track makes this two distinct runs rather than a single degree-two bend.
#[test]
fn board_rule_area_keeps_local_zero_spacing_contact() {
    let mut s = board();
    let track = add(&mut s, vec![p(0, 0), p(100, 0)], 200_000)[0];
    add(&mut s, vec![p(0, 0), p(-20, 0)], 300_000);
    let request = Request { head: p(15, -20), target: p(85, -20), ..request(&s) };
    let area = json!({"id":Uuid::from_u128(42),"name":"Joint","layers":[request.layer],"containment":"entire",
        "outline":{"min":p(-25,-10),"max":p(105,17)},"clearance_nm":0});
    let params =
        json!({"board":view(&s).target.board,"rules":view(&s).effective_rules().values,"rule_areas":[area],"expected_revision":s.revision()});
    s.apply(crate::SET_RULES, &params).unwrap();
    let parts = [Replacement { track, points: vec![p(0, 0), p(8, 8), p(92, 8), p(100, 0)] }];
    let query = query(&s);
    run_step(async {
        let chains = chains::capture(&query).await.unwrap();
        let pickup = pickup(&query, &request).unwrap();
        let progress = Arc::new(AtomicUsize::new(0));
        let empty = BTreeSet::new();
        let search = Search::prepare(&query, &chains, &request, DEFAULT_BUDGET, progress, pickup, PriorView::plain(&chains, &empty, &empty))
            .await
            .unwrap();
        let source = query.objects().iter().position(|o| o.name == track.to_string()).unwrap();
        let chain = &chains.units[&source];
        assert!(search.keeps_local_contacts(chain, &parts, &BTreeSet::from([source]), &[], &mut None).await.unwrap());
    });
    let candidate = json!({"board":view(&s).target.board,"layer":request.layer,"width_nm":request.width_nm,"points":[request.head,request.target],
        "replacements":parts,"via_moves":[],"merge_same_net":false});
    place(&mut s, &candidate).unwrap();
}

/// The unsplit middle leg is centered at 5 mm, outside the area. Retaining four source IDs
/// bisects it there, putting the left half and the obstacle inside the 0.5 mm minimum.
#[test]
fn board_rule_area_rechecks_split_chain_against_locked_and_incoming_copper() {
    for incoming in [false, true] {
        for layer in [0, 1] {
            let mut s = board();
            let ids = add(&mut s, vec![p(0, 0), p(20, -20), p(50, -20), p(70, 0), p(100, 0)], 200_000);
            let (a, b) = (p(20, 15), p(40, 15));
            let (head, target) = if incoming {
                (a, b)
            } else {
                let locked = add(&mut s, vec![a, b], 200_000)[0];
                let params = json!({"board":view(&s).target.board,"tracks":[locked],"locked":true,"expected_revision":s.revision()});
                s.apply(SET_COPPER_LOCKED, &params).unwrap();
                (p(20, -40), p(40, -40))
            };
            spacing_area(&mut s, layer, p(20, 9), p(40, 16));
            let request = Request { head, target, width_nm: 200_000, ..request(&s) };
            let query = query(&s);
            let (parts, accepted) = run_step(async {
                let chains = chains::capture(&query).await.unwrap();
                let member = *chains.tracks.iter().find(|(_, t)| t.id == ids[0]).unwrap().0;
                let owner = chains.owner[member];
                let chain = &chains.units[&owner];
                assert_eq!(chain.members.len(), 4);
                let mut path = [p(0, 0), p(10, 10), p(90, 10), p(100, 0)];
                if chain.anchors[0].point != path[0] {
                    path.reverse();
                }
                let parts = split_chain(&chains, owner, &path).unwrap();
                assert!(chains.legal_replacements(&query, chain, &parts, false).await.unwrap());
                let legs = final_legs(&chains, chain, &parts);
                assert_eq!(legs.len(), 4);
                let pickup = pickup(&query, &request).unwrap();
                let progress = Arc::new(AtomicUsize::new(0));
                let empty = BTreeSet::new();
                let search = Search::prepare(&query, &chains, &request, DEFAULT_BUDGET, progress, pickup, PriorView::plain(&chains, &empty, &empty))
                    .await
                    .unwrap();
                let mut overlay = RouteFragments::default();
                overlay.push(&query, Contour::capsule(head, target, 100_000.), vec![request.layer], None).unwrap();
                overlay.finish_gesture();
                let obstacles = RouteObstacles::new(&search.geometry, &overlay);
                let accepted = search.certify_partition(&request, obstacles, &legs, false, &mut None).await.unwrap();
                (parts, accepted)
            });
            assert_eq!(accepted, layer == 1, "incoming={incoming} layer={layer}");
            let candidate = json!({"board":view(&s).target.board,"layer":request.layer,"width_nm":request.width_nm,"points":[head,target],
                "replacements":parts,"via_moves":[],"merge_same_net":false});
            let result = place(&mut s, &candidate);
            assert_eq!(result.is_ok(), accepted, "incoming={incoming} layer={layer}: {result:?}");
            if let Err(error) = result {
                assert!(matches!(error, CommandError::InvalidParams(ref message) if message.contains("clearance")), "{error:?}");
            }
        }
    }
}

/// The cheap test that skips an earlier displaced leg never skips one inside the clearance:
/// boxes count as apart only when one axis alone already separates them by that much.
#[test]
fn only_boxes_a_full_clearance_apart_skip_the_exact_gap() {
    let leg = |from: Point, to: Point| Contour::capsule(from, to, 100_000.).bounds();
    let (a, right, above) = (leg(nm(0, 0), nm(1_000_000, 0)), leg(nm(1_400_000, 0), nm(2_000_000, 0)), leg(nm(0, 500_000), nm(1_000_000, 500_000)));
    // 200 um between the boxes along x, 300 um along y.
    assert!(apart(&a, &right, 200_000.) && apart(&right, &a, 200_000.));
    assert!(!apart(&a, &right, 200_001.) && !apart(&right, &a, 200_001.));
    assert!(apart(&a, &above, 300_000.) && apart(&above, &a, 300_000.));
    assert!(!apart(&a, &above, 300_001.) && !apart(&above, &a, 300_001.));
    assert!(!apart(&a, &a, 0.));
}

/// Reached plans from fixed pseudo-random starts and ends, on both layers and in both shove
/// modes, all place unchanged. Enough of them displace copper for the check to mean something.
#[test]
fn reached_shove_plans_place_unchanged() {
    let mut s = dual_led();
    let layers = copper_layers(&s);
    let (mut low, mut high) = (nm(i64::MAX, i64::MAX), nm(i64::MIN, i64::MIN));
    for track in view(&s).tracks() {
        for point in [track.start, track.end] {
            low = nm(low.x_nm.min(point.x_nm), low.y_nm.min(point.y_nm));
            high = nm(high.x_nm.max(point.x_nm), high.y_nm.max(point.y_nm));
        }
    }
    let mut seed = 0x1926_u64;
    let mut next = |low: i64, high: i64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        low + ((seed >> 33) as i64).rem_euclid(high - low + 1)
    };
    let (mut plans, mut pushing, mut refused) = (0, 0, Vec::new());
    for _ in 0..200 {
        let from = nm(next(low.x_nm, high.x_nm), next(low.y_nm, high.y_nm));
        let to = nm(next(low.x_nm, high.x_nm), next(low.y_nm, high.y_nm));
        let layer = layers[next(0, 1) as usize];
        let mode = if next(0, 1) == 0 { "shove" } else { "shove_vias" };
        let params = json!({"layer":layer,"from":from,"to":to,"mode":mode,"posture":"orthogonal"});
        // A start inside copper clearance or a zero-length request is not a plan.
        let Ok(mut reply) = s.execute(PLAN_ROUTE, &params) else { continue };
        let plan = reply["route_plan"].take();
        if !reached(&plan) {
            continue;
        }
        plans += 1;
        pushing += usize::from(displaced(&plan) > 0);
        if let Err(error) = place(&mut s, &plan) {
            refused.push(format!("{params}: {error:?}"));
        }
    }
    assert!(refused.is_empty(), "{} of {plans} reached plans were refused:\n{}", refused.len(), refused.join("\n"));
    assert!(pushing >= 20, "only {pushing} of {plans} reached plans displaced copper");
}
