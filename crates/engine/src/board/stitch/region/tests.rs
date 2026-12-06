use super::*;
use crate::board::{
    drc::Kind,
    track::tests::{copper_layers, routed_fixture, view},
    zones::{ADD_ZONE, Options},
};

/// A rectangle from (`x0`, `y0`) to (`x1`, `y1`) in millimeters.
fn rectangle(x0: i64, y0: i64, x1: i64, y1: i64) -> Vec<Point> {
    [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|[x, y]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 }).to_vec()
}

/// The routed fixture inside a Board Outline, with two zones of one pad net: the front zone
/// covers the left of the board and the back zone the right, so they overlap from 8 to 14 mm.
fn two_zone_fixture() -> (Session, [Uuid; 2], Uuid) {
    let mut s = routed_fixture();
    crate::board::drc::tests::outline(&mut s);
    let pad = {
        let line = view(&s).ratsnest().unwrap().lines[0].clone();
        format!("{}:{}", line.from.footprint, line.from.pad.number.as_str())
    };
    let target = view(&s).net_class_target_for_copper(&pad).unwrap().unwrap();
    let layers = copper_layers(&s);
    let options = Options::default();
    s.apply(
        ADD_ZONE,
        &json!({"layer":layers[0],"target":target,"points":rectangle(-4, -4, 14, 34),"options":options,"expected_revision":s.revision()}),
    )
    .unwrap();
    let front = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;
    s.apply(ADD_ZONE, &json!({"layer":layers[1],"net":net,"points":rectangle(8, -4, 24, 34),"options":options,"expected_revision":s.revision()}))
        .unwrap();
    let back = view(&s).zones().iter().find(|zone| zone.id != front).unwrap().id;
    (s, [front, back], net)
}

/// Run the stitching command at the current revision on the fixture board.
fn stitch(s: &mut Session, zones: [Uuid; 2], extra: Value) -> Result<Value, CommandError> {
    let mut params = json!({"board":view(s).target.board,"expected_revision":s.revision(),"zones":zones,"pitch_nm":2_000_000,"group":Uuid::from_u128(0x0057_17c4)});
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    s.execute(STITCH_ZONES, &params)
}

/// Findings of one rule kind that name any of the given copper items.
fn findings(report: &crate::board::drc::Report, kind: Kind, items: &BTreeSet<String>) -> usize {
    report.violations.iter().filter(|v| v.kind == kind && v.items.iter().any(|item| items.contains(item))).count()
}

/// The done test: two overlapping zones of one net get vias only inside their overlap, the
/// board's clearance check stays clean for every placed via, and the count is reported.
#[test]
fn vias_land_only_in_the_overlap_and_keep_the_design_check_clean() {
    let (mut s, zones, net) = two_zone_fixture();
    let before = view(&s).check_design(view(&s).effective_rules().values);
    let revision = s.revision();
    let result = stitch(&mut s, zones, json!({})).unwrap();
    let report = &result["stitching"];
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(result["revision"], s.revision());

    let group = Uuid::from_u128(0x0057_17c4);
    let placed: Vec<_> = view(&s).vias().iter().filter(|via| via.stitch_group == Some(group)).cloned().collect();
    assert!(placed.len() >= 10, "{report:#}");
    assert_eq!(report["placed"], placed.len());
    assert_eq!(report["vias"].as_array().unwrap().len(), placed.len());
    assert_eq!(report["sites"].as_u64().unwrap() as usize, placed.len() + report["skipped"].as_array().unwrap().len());
    let radius = placed[0].diameter_nm / 2;
    let project = s.project().unwrap();
    for via in &placed {
        assert_eq!(via.net_assignment.map(|address| address.net), Some(net));
        assert_eq!((via.diameter_nm, via.drill_nm), (600_000, 300_000));
        assert!(via.at.x_nm - radius >= 8_000_000 && via.at.x_nm + radius <= 14_000_000, "{:?} is outside the overlap", via.at);
        assert!(via.at.y_nm - radius >= -4_000_000 && via.at.y_nm + radius <= 34_000_000, "{:?} is outside the overlap", via.at);
        assert_eq!(project.via_net_state(via.net_assignment.unwrap()), "active");
    }

    let v = view(&s);
    let after = v.check_design(v.effective_rules().values);
    let ids: BTreeSet<String> = placed.iter().map(|via| via.id.to_string()).collect();
    for kind in [Kind::Clearance, Kind::Short, Kind::EdgeClearance, Kind::OutsideBoard, Kind::ViaNetUnresolved] {
        assert_eq!(findings(&after, kind, &ids), 0, "{kind:?}: {after:#?}");
        assert_eq!(after.counts.get(&kind), before.counts.get(&kind), "{kind:?}");
    }
    assert_eq!(after.total, after.violations.len());

    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(view(&s).vias().iter().all(|via| via.stitch_group.is_none()));
}

/// Sites whose via would break a rule are skipped with the rule, and the rest still pass.
#[test]
fn blocked_sites_are_skipped_with_their_rule() {
    let (mut s, zones, _) = two_zone_fixture();
    let other = label_target(&mut s, "OTHER");
    let rev = s.revision();
    let blocker =
        json!({"at":{"x_nm":10_000_000,"y_nm":10_500_000},"target":other,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":rev});
    s.apply(crate::ADD_VIA, &blocker).unwrap();
    let foreign = view(&s).vias()[0].id;
    let result = stitch(&mut s, zones, json!({})).unwrap();
    let skipped = result["stitching"]["skipped"].as_array().unwrap();
    assert!(!skipped.is_empty(), "{result:#}");
    assert!(skipped.iter().all(|entry| entry["rule"].is_string()));
    let v = view(&s);
    let after = v.check_design(v.effective_rules().values);
    let ids: BTreeSet<String> = v.vias().iter().filter(|via| via.stitch_group.is_some() && via.id != foreign).map(|via| via.id.to_string()).collect();
    assert!(!ids.is_empty());
    assert!(after.violations.iter().all(|violation| !violation.items.iter().any(|item| ids.contains(item))), "{after:#?}");
}

/// A dry run reports the same sites without changing the revision or the board.
#[test]
fn dry_run_reports_without_editing() {
    let (mut s, zones, _) = two_zone_fixture();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let preview = stitch(&mut s, zones, json!({"dry_run": true})).unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(s.snapshot().unwrap().board, before.board);
    assert_eq!(preview["stitching"]["dry_run"], true);
    let applied = stitch(&mut s, zones, json!({})).unwrap();
    assert_eq!(preview["stitching"]["placed"], applied["stitching"]["placed"]);
}

/// The derived target of a new global net label, placed in the schematic away from the circuit.
fn label_target(s: &mut Session, name: &str) -> Value {
    s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"global","x_nm":-50_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let row = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap().clone();
    json!({"kind":"derived","anchor":row["anchor"]})
}

/// Add a zone of the given net target and return its ID.
fn add_zone(s: &mut Session, layer: Uuid, target: &Value, points: Vec<Point>) -> Uuid {
    let before: BTreeSet<Uuid> = view(s).zones().iter().map(|zone| zone.id).collect();
    s.apply(ADD_ZONE, &json!({"layer":layer,"target":target,"points":points,"options":Options::default(),"expected_revision":s.revision()})).unwrap();
    view(s).zones().iter().map(|zone| zone.id).find(|id| !before.contains(id)).unwrap()
}

/// Requests that cannot stitch are refused with the exact error kind and reason, without editing.
#[test]
fn unsuitable_requests_are_refused() {
    let (mut s, zones, _) = two_zone_fixture();
    let refused = |s: &mut Session, zones: [Uuid; 2], extra: Value, code: &str, reason: &str| {
        let revision = s.revision();
        let snapshot = s.snapshot().unwrap();
        let error = stitch(s, zones, extra).unwrap_err();
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
        let message = match &error {
            CommandError::InvalidParams(message) | CommandError::NotFound(message) => message.clone(),
            other => panic!("{reason}: unexpected {other:?}"),
        };
        assert_eq!(error.code().as_str(), code, "{reason}: {message}");
        assert!(message.contains(reason), "{reason}: {message}");
        assert_eq!(s.revision(), revision, "{reason}");
    };
    for (extra, code, reason) in [
        (json!({"zones":[zones[0], zones[0]]}), "invalid_params", "at least two distinct zones"),
        (json!({"zones":[zones[0]]}), "invalid_params", "at least two distinct zones"),
        (json!({"zones":[zones[0], Uuid::from_u128(77)]}), "not_found", "unknown zone"),
        (json!({"pitch_nm": 500_000}), "invalid_params", "pitch_nm must exceed the via diameter"),
        (json!({"group": Uuid::nil()}), "invalid_params", "must be a non-nil UUID"),
        (json!({"via_diameter_nm":600_000,"via_drill_nm":600_000}), "invalid_params", "smaller than its diameter"),
        (json!({"via_diameter_nm":600_000,"via_drill_nm":700_000}), "invalid_params", "smaller than its diameter"),
    ] {
        refused(&mut s, zones, extra, code, reason);
    }

    // A zone of another net on the other layer.
    let layers = copper_layers(&s);
    let other = label_target(&mut s, "OTHER");
    let back_other = add_zone(&mut s, layers[1], &other, rectangle(8, -4, 24, 34));
    refused(&mut s, [zones[0], back_other], json!({}), "invalid_params", "must share one net");

    // Two zones of a net whose label is deleted, so the net is retired.
    let front_other = add_zone(&mut s, layers[0], &other, rectangle(8, -4, 14, 34));
    let label = s.project().unwrap().net_labels().iter().find(|label| label.name == "OTHER").unwrap().id;
    s.apply(crate::net_labels::DELETE, &json!({"id":format!("net-label-{label}"),"expected_revision":s.revision()})).unwrap();
    let net = view(&s).zones().iter().find(|zone| zone.id == front_other).unwrap().net;
    let address = crate::nets::NetAddress { project: s.project().unwrap().id, scope: s.project().unwrap().net_scope(), net };
    assert_eq!(s.project().unwrap().via_net_state(address), "retired");
    refused(&mut s, [front_other, back_other], json!({}), "invalid_params", "is not active");

    let layer = view(&s).zones().iter().find(|zone| zone.id == zones[1]).unwrap().layer;
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zones[0],"layer":layer,"expected_revision":s.revision()})).unwrap();
    refused(&mut s, zones, json!({}), "invalid_params", "at least two copper layers");
}

/// A site that already holds a via at its exact position is counted as occupied, not placed again.
#[test]
fn sites_that_hold_a_via_are_reported_as_occupied() {
    let (mut s, zones, _) = two_zone_fixture();
    let preview = stitch(&mut s, zones, json!({"dry_run": true})).unwrap();
    assert_eq!(preview["stitching"]["occupied"], 0);
    let at = preview["stitching"]["vias"][0]["at"].clone();
    s.apply(crate::ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    let result = stitch(&mut s, zones, json!({})).unwrap();
    let report = &result["stitching"];
    assert_eq!(report["occupied"], 1, "{report:#}");
    let (sites, placed, skipped) =
        (report["sites"].as_u64().unwrap(), report["placed"].as_u64().unwrap(), report["skipped"].as_array().unwrap().len() as u64);
    assert_eq!(sites, placed + skipped + 1, "{report:#}");
    assert_eq!(view(&s).vias().iter().filter(|via| via.at.x_nm == at["x_nm"] && via.at.y_nm == at["y_nm"]).count(), 1);
}

/// A pitch that yields more sites than one request may place is refused without editing.
#[test]
fn too_many_sites_exceed_the_cap() {
    let (mut s, zones, _) = two_zone_fixture();
    let revision = s.revision();
    // The 6 by 38 mm overlap at a 0.11 mm pitch holds about 54 by 345 sites.
    let error = stitch(&mut s, zones, json!({"via_diameter_nm":100_000,"via_drill_nm":50_000,"pitch_nm":110_000})).unwrap_err();
    assert!(matches!(&error, CommandError::CapExceeded(message) if message.contains(&MAX_STITCH_SITES.to_string())), "{error:?}");
    assert_eq!(s.revision(), revision);
}

/// When the board already has more design findings than the check lists, the new vias cannot
/// be verified, so the request is refused as unavailable and the board is left alone.
#[test]
fn a_truncated_design_report_refuses_stitching() {
    let (mut s, zones, _) = two_zone_fixture();
    // Off-board vias, 2 mm apart so each adds only its own outside-board finding.
    let mut project = (*s.snapshot().unwrap()).clone();
    let board = Arc::make_mut(&mut project.board);
    for index in 0..1_100_u128 {
        let at = Point { x_nm: 100_000_000 + (index % 40) as i64 * 2_000_000, y_nm: 100_000_000 + (index / 40) as i64 * 2_000_000 };
        let id = Uuid::from_u128((1 << 100) + index);
        board.vias.push(Via {
            id,
            net_assignment: None,
            locked: false,
            stitch_group: None,
            protection: None,
            at,
            diameter_nm: 600_000,
            drill_nm: 300_000,
            test_points: Default::default(),
        });
    }
    board.vias.sort_by_key(|via| via.id);
    s.open_snapshot(Arc::new(project));
    let report = view(&s).check_design(view(&s).effective_rules().values);
    assert!(report.violations.len() < report.total, "{} of {}", report.violations.len(), report.total);
    let revision = s.revision();
    let error = stitch(&mut s, zones, json!({})).unwrap_err();
    assert!(matches!(&error, CommandError::Unavailable(message) if message.contains("too many design findings")), "{error:?}");
    assert_eq!(s.revision(), revision);
}

/// Disjoint zones have no overlap, so nothing is placed and history is untouched.
#[test]
fn disjoint_zones_place_nothing() {
    let (mut s, zones, _) = two_zone_fixture();
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zones[1],"points":rectangle(15, -4, 24, 34),"expected_revision":s.revision()})).unwrap();
    let revision = s.revision();
    let result = stitch(&mut s, zones, json!({})).unwrap();
    assert_eq!(result["stitching"]["placed"], 0);
    assert_eq!(result["stitching"]["sites"], 0);
    assert_eq!(s.revision(), revision);
}

/// A partially planned request cannot change copper. Read-only sessions are refused on both
/// direct execution and copper preparation, removing pours refuses stitching, and reopening
/// the source revokes a completed candidate even if the same project is reopened unchanged.
#[test]
fn prepared_stitch_is_private_and_bound_to_its_opening() {
    let (mut s, zones, _) = two_zone_fixture();
    let source = s.snapshot().unwrap();
    let params =
        json!({"zones":zones,"board":view(&s).target.board,"expected_revision":s.revision(),"pitch_nm":2_000_000,"group":Uuid::from_u128(7)});
    let mut read_only = Session::with_scope(crate::SessionScope::ReadOnly);
    read_only.open_snapshot(source.clone());
    let ro_params = json!({"zones":zones,"board":view(&read_only).target.board,"expected_revision":read_only.revision(),"pitch_nm":2_000_000,"group":Uuid::from_u128(7)});
    assert!(matches!(read_only.execute(STITCH_ZONES, &ro_params), Err(CommandError::OutOfScope { .. })));
    assert!(matches!(read_only.prepare_copper_edit(STITCH_ZONES, &ro_params), Err(CommandError::OutOfScope { .. })));

    let mut job = s.prepare_copper_edit(STITCH_ZONES, &params).unwrap();
    assert!(!job.step(1));
    assert!(Arc::ptr_eq(&source, &s.snapshot().unwrap()));
    while !job.step(16) {}
    let candidate = job.take_result().unwrap().unwrap();
    assert!(candidate.is_effectful());
    s.open_snapshot(source.clone());
    let rev = s.revision();
    assert!(s.commit_copper_edit(candidate).is_err());
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&source, &s.snapshot().unwrap()));

    s.execute(crate::UNFILL_ZONES, &json!({"board":view(&s).target.board})).unwrap();
    assert!(matches!(stitch(&mut s, zones, json!({})), Err(CommandError::Unavailable(_))));
    assert_eq!(s.revision(), rev);
}

/// The overlap grid keeps the whole via disk inside both outlines.
#[test]
fn overlap_sites_keep_the_disk_inside_every_outline() {
    let zone =
        |points| Zone { id: Uuid::from_u128(1), layer: Uuid::from_u128(2), net: Uuid::from_u128(3), points, holes: Vec::new(), options: Options::default() };
    let (a, b) = (zone(rectangle(0, 0, 10, 10)), zone(rectangle(5, 0, 15, 10)));
    let collect = |zones: &[&Zone]| {
        let mut work = std::pin::pin!(overlap_sites(zones, 1_000_000, 300_000));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(result) = std::future::Future::poll(work.as_mut(), &mut cx) {
                break result.unwrap();
            }
        }
    };
    for side in [32, 64] {
        let square = zone(rectangle(0, 0, side, side));
        let start = std::time::Instant::now();
        let grid = collect(&[&square, &square]);
        assert_eq!(grid.len(), (side * side) as usize);
        eprintln!("two square zones, {} grid sites: {:?}", grid.len(), start.elapsed());
    }
    let sites = collect(&[&a, &b]);
    assert_eq!(sites.len(), 5 * 10);
    assert!(sites.iter().all(|p| (5_300_000..=9_700_000).contains(&p.x_nm) && (300_000..=9_700_000).contains(&p.y_nm)));
    assert!(collect(&[&a, &zone(rectangle(11, 0, 15, 10))]).is_empty());
}
