//! Authored net length limits in the design check. Every net, footprint, track and limit enters
//! through the ordinary commands, and the synchronous check and the resumable job agree.

use super::{Kind, LengthRule, LengthTarget, Report, Rules, Violation};
use crate::{
    ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, Session,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        power::resolve_net_membership,
        track::tests::{copper_layers, view},
        update::INITIALIZE_BASELINE,
    },
    nets::{ClassTarget, NetAddress, State, intent},
    schematic::Point,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// One two-pad net of the fixture: its project-qualified address and its two pad centers, left
/// first.
struct PadNet {
    address: NetAddress,
    ends: [Point; 2],
}

/// Four placed resistors in a row on a two-layer board, each neighbouring pair joined by one
/// two-pad net. Returns the session and the two nets from left to right.
fn two_nets() -> (Session, Vec<PadNet>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..4 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    for (index, (_, component)) in symbols.iter().enumerate() {
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"x_nm":index as i64 * 8_000_000,"y_nm":2_000_000,
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    for pair in [[0, 1], [2, 3]] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":symbols[pair[0]].0,"terminal":"2"},"to":{"symbol":symbols[pair[1]].0,"terminal":"1"},
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();

    let mut by_membership: BTreeMap<usize, Vec<Point>> = BTreeMap::new();
    for footprint in view(&session).footprints() {
        for pad in footprint.pads {
            if let Some(membership) = pad.net_membership {
                by_membership.entry(membership).or_default().push(pad.center);
            }
        }
    }
    let project = session.project().unwrap();
    let board_view = view(&session);
    let mut nets: Vec<PadNet> = by_membership
        .into_iter()
        .filter(|(_, pads)| pads.len() == 2)
        .map(|(membership, mut pads)| {
            pads.sort_by_key(|pad| pad.x_nm);
            let net = project
                .net_registry
                .records
                .iter()
                .filter(|record| matches!(record.state, State::Active {}))
                .find(|record| {
                    let target = ClassTarget::Persistent { project: project.id(), scope: project.net_scope(), net: record.id };
                    matches!(resolve_net_membership(project, board_view, &target), Ok((resolved, _)) if resolved == membership)
                })
                .expect("the pads belong to an active net")
                .id;
            PadNet { address: NetAddress { project: project.id(), scope: project.net_scope(), net }, ends: [pads[0], pads[1]] }
        })
        .collect();
    nets.sort_by_key(|net| net.ends[0].x_nm);
    assert_eq!(nets.len(), 2, "the fixture has two two-pad nets");
    (session, nets)
}

/// Route a net on front copper to exactly `length_nm`: up from the left pad, across, and down to
/// the right pad. Returns the routed length, which is what the path measurement reports.
fn route(session: &mut Session, net: &PadNet, length_nm: i64) -> i64 {
    let layer = copper_layers(session)[0];
    let [a, b] = net.ends;
    assert_eq!(a.y_nm, b.y_nm, "the fixture's pads are in one row");
    let rise = (length_nm - (b.x_nm - a.x_nm)) / 2;
    let top = a.y_nm - rise;
    let points = [a, Point { x_nm: a.x_nm, y_nm: top }, Point { x_nm: b.x_nm, y_nm: top }, b];
    session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    let routed = 2 * rise + (b.x_nm - a.x_nm);
    assert_eq!(routed, length_nm, "the fixture can route the requested length exactly");
    routed
}

/// Author the length limits of one net through the shared command, keeping no working voltage.
fn limit(session: &mut Session, net: &PadNet, limits: Value) {
    let target = json!({"kind":"net","address":net.address});
    let args = json!({"version":intent::CONTRACT_VERSION,"expected_revision":session.revision(),"target":target,"intent":limits});
    session.apply(intent::SET, &args).unwrap();
}

/// The synchronous design check with default rules.
fn check(session: &Session) -> Report {
    view(session).check_design(Rules::default())
}

/// The listed findings of the two net length kinds.
fn length_findings(report: &Report) -> Vec<&Violation> {
    report.violations.iter().filter(|v| matches!(v.kind, Kind::NetLength | Kind::NetLengthUnchecked)).collect()
}

/// The rule identifier a finding for `net` and `kind` carries.
fn rule(net: &PadNet, kind: intent::LengthKind) -> LengthRule {
    LengthRule { owner: "electrical_intent", kind, target: LengthTarget::Net { address: net.address } }
}

/// A net routed to 30 mm against a 25 mm maximum is reported once, with the measured length,
/// the limit, a 5 mm deviation and the rule that names the limit's net and kind.
#[test]
fn routed_net_over_its_maximum_reports_the_deviation_and_rule() {
    let (mut session, nets) = two_nets();
    let length = route(&mut session, &nets[0], 30_000_000);
    limit(&mut session, &nets[0], json!({"max_length_nm":25_000_000}));

    let report = check(&session);
    let found = length_findings(&report);
    assert_eq!(found.len(), 1, "{found:#?}");
    let finding = found[0];
    assert_eq!(finding.kind, Kind::NetLength);
    assert_eq!(report.counts.get(&Kind::NetLength), Some(&1));
    let detail = finding.length.as_ref().unwrap();
    assert_eq!(detail.rule, rule(&nets[0], intent::LengthKind::Maximum));
    assert_eq!((detail.limit_nm, detail.length_nm, detail.deviation_nm), (25_000_000, Some(length), Some(5_000_000)));
    assert_eq!(detail.with_vias_nm, Some(length), "the route crosses no via");
    assert!(finding.message.contains("30000000 nm long, 5000000 nm over its maximum of 25000000 nm"), "{}", finding.message);
    assert!(nets[0].ends.contains(&finding.at), "the finding sits on an end pad: {:?}", finding.at);
    let tracks: Vec<String> = view(&session).tracks().iter().map(|track| track.id.to_string()).collect();
    let (pads, path) = finding.items.split_at(2);
    assert!(pads.iter().all(|pad| pad.starts_with("footprint-") && pad.contains(':')), "{pads:?}");
    assert!(!path.is_empty() && path.iter().all(|item| tracks.contains(item)), "the measured route follows the pads: {path:?}");

    let reply = serde_json::to_value(finding).unwrap();
    assert_eq!(reply["kind"], "net_length");
    assert_eq!(reply["length"]["deviation_nm"], 5_000_000);
    assert_eq!(
        reply["length"]["rule"],
        json!({"owner":"electrical_intent","kind":"max_length_nm","target":{"kind":"net","address":nets[0].address}})
    );
    let command = session.check_design(&json!({})).unwrap();
    assert_eq!(command["counts"]["net_length"], 1);
}

fn check_both(session: &Session) -> Report {
    let direct = check(session);
    let mut job = session.design_check_job(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(job.take_report().unwrap(), direct);
    direct
}

/// The full route belongs in the finding, but not in the continuation key. Replay both
/// checkers' serialized cursors across the measured and unchecked findings.
#[test]
fn long_length_route_cursor_round_trips() {
    let (mut session, nets) = two_nets();
    let [a, b] = nets[0].ends;
    let layer = copper_layers(&session)[0];
    let middle = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm - 199_000_000 };
    for end in [a, b] {
        let mut points: Vec<_> = (0..=199).map(|i| Point { x_nm: end.x_nm, y_nm: end.y_nm - i * 1_000_000 }).collect();
        points.push(middle);
        session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    }
    for net in &nets {
        limit(&mut session, net, json!({"max_length_nm":25_000_000}));
    }
    let full = session.check_design(&json!({})).unwrap();
    let findings = full["violations"].as_array().unwrap();
    let start = findings.iter().position(|v| v["kind"] == "net_length").unwrap();
    assert_eq!(findings[start]["items"].as_array().unwrap().len(), 402);
    assert_eq!(findings[start + 1]["kind"], "net_length_unchecked");
    let mut params = json!({"offset":start,"limit":1});
    for (index, expected) in findings.iter().enumerate().skip(start).take(2) {
        let direct = session.check_design(&params).unwrap();
        let mut job = session.design_check_job(&params).unwrap();
        while !job.step(1000) {}
        let resumed = json!(job.take_report().unwrap());
        assert_eq!(resumed, direct);
        assert_eq!(direct["offset"], index);
        assert_eq!(direct["violations"], json!([expected]));
        if index == start {
            assert!(resumed["next"].as_str().unwrap().len() <= super::MAX_CURSOR_LEN);
            params = json!({"after":resumed["next"],"limit":1});
        }
    }
}

/// A semicircle exceeds its chord. Comparing the chord would miss this finding.
#[test]
fn length_limits_use_the_swept_arc_centerline() {
    let (mut session, nets) = two_nets();
    let [a, b] = nets[0].ends;
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let center = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
    let arc = json!({"id":uuid::Uuid::from_u128(0x726c656e_0000_4000_8000_000000000001),"layer":layer,"width_nm":200_000,"center":center,"start":a,"end":b,"direction":"clockwise"});
    session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
    let chord = b.x_nm - a.x_nm;
    let swept = (std::f64::consts::PI * chord as f64 / 2.).round() as i64;
    limit(&mut session, &nets[0], json!({"max_length_nm":chord}));
    let report = check_both(&session);
    let found = length_findings(&report);
    assert_eq!(found.len(), 1);
    let detail = found[0].length.as_ref().unwrap();
    assert_eq!(detail.length_nm, Some(swept));
    assert_eq!(detail.deviation_nm, Some(swept - chord));
    assert!(detail.basis.contains("swept arc"));
}

/// A route changing layers twice reports both barrels separately. They cannot break an exact bound.
#[test]
fn length_limits_exclude_via_barrels() {
    let (mut session, nets) = two_nets();
    let board = view(&session).target.board;
    crate::board::power::tests::command::drop_command::known_thickness(&mut session, board);
    let layers = copper_layers(&session);
    let [a, b] = nets[0].ends;
    let left = Point { x_nm: a.x_nm, y_nm: a.y_nm - 3_000_000 };
    let right = Point { x_nm: b.x_nm, y_nm: left.y_nm };
    for at in [left, right] {
        session
            .apply(
                crate::ADD_VIA,
                &json!({"board":board,"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    for (layer, points) in [(layers[0], [a, left]), (layers[1], [left, right]), (layers[0], [right, b])] {
        session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    }
    let length = b.x_nm - a.x_nm + 6_000_000;
    limit(&mut session, &nets[0], json!({"max_length_nm":length-1}));
    let report = check_both(&session);
    let found = length_findings(&report);
    assert_eq!(found.len(), 1);
    let detail = found[0].length.as_ref().unwrap();
    assert_eq!((detail.length_nm, detail.barrel_length_nm, detail.deviation_nm), (Some(length), Some(3_100_000), Some(1)));
    let message = &found[0].message;
    assert!(message.contains(&format!("{length} nm long, 1 nm over its maximum of {} nm", length - 1)), "{message}");
    assert!(message.contains("electrical_intent.max_length_nm"));
    let address = nets[0].address;
    assert!(message.contains(&format!("{}/{:?}:{}/{}", address.project, address.scope.kind, address.scope.id, address.net)));

    // A waiver keyed only by route objects cannot distinguish the two bounds.
    assert!(!found[0].can_be_waived());
    let revision = session.revision();
    let args = json!({"board":view(&session).target.board,"finding":found[0],"reason":"Allow excess","expected_revision":revision});
    assert!(session.apply(super::waivers::WAIVE_FINDING, &args).is_err());
    assert_eq!(session.revision(), revision);
    limit(&mut session, &nets[0], json!({"min_length_nm":length+1,"max_length_nm":length+1}));
    let shorter = check_both(&session);
    let minimum = length_findings(&shorter);
    assert_eq!(minimum.len(), 1);
    assert_eq!(minimum[0].items, found[0].items);
    assert!(!minimum[0].can_be_waived());
    let message = &minimum[0].message;
    assert!(message.contains(&format!("{length} nm long, 1 nm under its minimum of {} nm", length + 1)), "{message}");
    assert!(message.contains("electrical_intent.min_length_nm"));
    limit(&mut session, &nets[0], json!({"min_length_nm":length,"max_length_nm":length}));
    assert!(length_findings(&check_both(&session)).is_empty());
}

/// A net shorter than its minimum is reported with a negative deviation; a net within both
/// limits, including one exactly at a limit, is not reported.
#[test]
fn minimum_is_checked_and_lengths_within_limits_pass() {
    let (mut session, nets) = two_nets();
    let length = route(&mut session, &nets[0], 30_000_000);
    limit(&mut session, &nets[0], json!({"min_length_nm":35_000_000}));
    let report = check(&session);
    let found = length_findings(&report);
    assert_eq!(found.len(), 1, "{found:#?}");
    let detail = found[0].length.as_ref().unwrap();
    assert_eq!(found[0].kind, Kind::NetLength);
    assert_eq!(detail.rule, rule(&nets[0], intent::LengthKind::Minimum));
    assert_eq!((detail.length_nm, detail.deviation_nm), (Some(length), Some(-5_000_000)));
    assert!(found[0].message.contains("5000000 nm under its minimum of 35000000 nm"), "{}", found[0].message);

    for limits in [
        json!({"min_length_nm":25_000_000,"max_length_nm":35_000_000}),
        json!({"min_length_nm":30_000_000,"max_length_nm":30_000_000}),
        json!({"max_length_nm":30_000_000}),
    ] {
        limit(&mut session, &nets[0], limits.clone());
        assert!(length_findings(&check(&session)).is_empty(), "{limits}");
    }
}

/// An unrouted net's limit is reported as not checked, with the measurement's status and no
/// lengths, instead of passing; a net without limits adds nothing.
#[test]
fn unrouted_limited_net_is_reported_as_unchecked() {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 30_000_000);
    limit(&mut session, &nets[1], json!({"max_length_nm":25_000_000}));
    let report = check(&session);
    let found = length_findings(&report);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].kind, Kind::NetLengthUnchecked);
    let detail = found[0].length.as_ref().unwrap();
    assert_eq!(detail.rule, rule(&nets[1], intent::LengthKind::Maximum));
    assert_eq!((detail.limit_nm, detail.length_nm, detail.with_vias_nm, detail.deviation_nm), (25_000_000, None, None, None));
    assert!(found[0].message.contains("was not checked (not_connected)"), "{}", found[0].message);
    assert_eq!(found[0].items.len(), 2, "only the two end pads: {:?}", found[0].items);
}

/// The resumable job reports exactly what the synchronous check reports, at any step budget,
/// without rebuilding board geometry inside `BoardCopper` and while respecting `budget` across
/// the `"Net lengths"` stage.
#[test]
fn design_check_job_reports_the_same_length_findings() {
    use crate::board::power::voltage_drop::graph::PREPARED;
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 30_000_000);
    limit(&mut session, &nets[0], json!({"min_length_nm":10_000_000,"max_length_nm":25_000_000}));
    limit(&mut session, &nets[1], json!({"min_length_nm":1_000_000}));
    PREPARED.with(|count| count.set(0));
    let report = check(&session);
    assert_eq!(PREPARED.with(std::cell::Cell::get), 0, "sync DRC reuses its prepared BoardGeometry");
    assert_eq!(report.counts.get(&Kind::NetLength), Some(&1));
    assert_eq!(report.counts.get(&Kind::NetLengthUnchecked), Some(&1));
    for budget in [1, 2, 3, 100_000] {
        let mut job = session.design_check_job(&json!({})).unwrap();
        let mut steps = 0;
        let mut length_progress = Vec::new();
        while !job.step(budget) {
            steps += 1;
            assert!(steps < 100_000, "bounded small fixture did not complete");
            let progress = job.progress();
            if progress.stage == "Net lengths" {
                length_progress.push((progress.completed, progress.total));
                if budget == 1 && progress.completed == 1 {
                    assert!(!job.step(0), "a zero budget must not advance Net lengths");
                    let after_zero = job.progress();
                    assert_eq!((after_zero.stage, after_zero.completed, after_zero.total), ("Net lengths", 1, 2));
                }
            }
        }
        if budget == 1 {
            assert!(length_progress.contains(&(1, 2)), "budget=1 must yield after checking 1 of 2 limited nets: {length_progress:?}");
        }
        assert_eq!(job.take_report().unwrap(), report, "budget {budget}");
    }
    assert_eq!(PREPARED.with(std::cell::Cell::get), 0, "resumable DRC never calls BoardCopper::prepare");
}

/// Phase 14 length checking reuses the job's captured zone fill instead of reading live
/// `project.board_fill`, so calling `pcb.unfill_zones` after phase 4 captures `zone_fill` does
/// not alter the in-flight job's length findings.
#[test]
fn design_check_job_length_uses_captured_fill_snapshot_and_prepared_geometry() {
    use crate::{
        ADD_DRAWING, REFILL_ZONES, UNFILL_ZONES,
        board::{
            fill::RemovalReason,
            power::voltage_drop::graph::PREPARED,
            setup::LayerPurpose,
            zones::{ADD_ZONE, Options},
        },
    };
    let (mut session, nets) = two_nets();
    let length = route(&mut session, &nets[0], 30_000_000);
    limit(&mut session, &nets[0], json!({"max_length_nm":25_000_000}));

    let board = view(&session).target.board;
    let front = copper_layers(&session)[0];
    let edge = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    session
        .apply(
            ADD_DRAWING,
            &json!({"board":board,"layer":edge,"points":[
                {"x_nm":-30_000_000,"y_nm":-30_000_000},{"x_nm":40_000_000,"y_nm":-30_000_000},
                {"x_nm":40_000_000,"y_nm":30_000_000},{"x_nm":-30_000_000,"y_nm":30_000_000}],
                "closed":true,"expected_revision":session.revision()}),
        )
        .unwrap();

    // Place a 2 mm x 2 mm same-net zone over the top segment of nets[0]'s route with a 5 mm^2
    // minimum island area so the completed fill drops its island (leaving the route measured),
    // whereas an unfilled board falls back to the zone outline (making the route ambiguous).
    let [a, b] = nets[0].ends;
    let rise = (length - (b.x_nm - a.x_nm)) / 2;
    let mid = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm - rise };
    let options = Options { min_island_area_nm2: 5_000_000_000_000, ..Options::default() };
    session
        .apply(
            ADD_ZONE,
            &json!({"board":board,"layer":front,"net":nets[0].address.net,"options":options,"points":[
                {"x_nm":mid.x_nm - 1_000_000,"y_nm":mid.y_nm - 1_000_000},{"x_nm":mid.x_nm + 1_000_000,"y_nm":mid.y_nm - 1_000_000},
                {"x_nm":mid.x_nm + 1_000_000,"y_nm":mid.y_nm + 1_000_000},{"x_nm":mid.x_nm - 1_000_000,"y_nm":mid.y_nm + 1_000_000}],
                "expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(REFILL_ZONES, &json!({"board":board})).unwrap();
    let (_, fill) = view(&session).completed_zone_fill().expect("refill completed");
    assert!(fill.zones[0].islands.is_empty() && fill.zones[0].removed.iter().all(|island| island.reason == RemovalReason::MinimumArea));

    PREPARED.with(|count| count.set(0));
    let filled_report = check(&session);
    assert_eq!(PREPARED.with(std::cell::Cell::get), 0);
    let filled_length = length_findings(&filled_report);
    assert_eq!(filled_length.len(), 1, "{filled_length:#?}");
    assert_eq!(filled_length[0].kind, Kind::NetLength);

    // Step a CheckJob past phase 4 so it has captured `self.zone_fill`, before phase 14 runs.
    let mut job = session.design_check_job(&json!({})).unwrap();
    let mut steps = 0;
    while job.progress().stage != "Copper clearance" {
        assert!(!job.step(1), "job finished before reaching Copper clearance");
        steps += 1;
        assert!(steps < 100_000);
    }

    // Mutate live `project.board_fill` to unfilled and confirm a fresh check flips to unchecked.
    session.execute(UNFILL_ZONES, &json!({})).unwrap();
    assert!(view(&session).completed_zone_fill().is_none());
    let unfilled_report = check(&session);
    let unfilled_length = length_findings(&unfilled_report);
    assert_eq!(unfilled_length.len(), 1, "{unfilled_length:#?}");
    assert_eq!(unfilled_length[0].kind, Kind::NetLengthUnchecked);
    assert!(unfilled_length[0].message.contains("was not checked (ambiguous)"), "{}", unfilled_length[0].message);

    // Finishing the earlier job must still use its captured fill snapshot, matching `filled_report`.
    while !job.step(1) {
        steps += 1;
        assert!(steps < 100_000);
    }
    let job_report = job.take_report().unwrap();
    assert_eq!(job_report, filled_report);
    assert_eq!(PREPARED.with(std::cell::Cell::get), 0, "no BoardCopper::prepare during DRC");
}

/// A net with three pads cannot be measured between two pads and is reported as not checked,
/// with the reason and rule ID, never passed or failed by guess.
#[test]
fn three_pad_limited_net_is_reported_as_unchecked() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..3 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    for (index, (_, component)) in symbols.iter().enumerate() {
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"x_nm":index as i64 * 8_000_000,"y_nm":2_000_000,
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    for pair in [[0, 1], [1, 2]] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":symbols[pair[0]].0,"terminal":"1"},"to":{"symbol":symbols[pair[1]].0,"terminal":"1"},
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    let net = project.net_registry.records.iter().find(|record| matches!(record.state, State::Active {})).unwrap().id;
    let address = NetAddress { project: project.id(), scope: project.net_scope(), net };
    let target = json!({"kind":"net","address":address});
    let args =
        json!({"version":intent::CONTRACT_VERSION,"expected_revision":session.revision(),"target":target,"intent":{"max_length_nm":25_000_000}});
    session.apply(intent::SET, &args).unwrap();

    let report = check(&session);
    let found = length_findings(&report);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].kind, Kind::NetLengthUnchecked);
    let detail = found[0].length.as_ref().unwrap();
    assert_eq!(detail.rule, LengthRule { owner: "electrical_intent", kind: intent::LengthKind::Maximum, target: LengthTarget::Net { address } });
    assert_eq!((detail.limit_nm, detail.length_nm, detail.with_vias_nm, detail.deviation_nm), (25_000_000, None, None, None));
    assert!(found[0].message.contains("was not checked (unsupported)") && found[0].message.contains("3 pads"), "{}", found[0].message);
    assert!(found[0].items.is_empty() && found[0].nets.is_empty());

    // Review filtering matches the addressless 3-pad unchecked finding by its board net name
    // and validates against the v2 schema across both sync and resumable checkers.
    let name = crate::board::route_length::measure_two_pad_net(session.project().unwrap(), view(&session), net).name.unwrap();
    let params = json!({"severities":["warning"],"kinds":["net_length_unchecked"],"nets":[name]});
    let filtered = session.check_design(&params).unwrap();
    super::finding_tests::validate_report(&filtered);
    assert_eq!(filtered["total"], 1, "{filtered:#}");
    assert_eq!(filtered["overall"]["counts"]["net_length_unchecked"], 1);
    assert_eq!(filtered["violations"][0]["kind"], "net_length_unchecked");
    let mut job = session.design_check_job(&params).unwrap();
    while !job.step(16) {}
    assert_eq!(json!(job.take_report().unwrap()), filtered);
    let missed = session.check_design(&json!({"kinds":["net_length_unchecked"],"nets":["other-net"]})).unwrap();
    super::finding_tests::validate_report(&missed);
    assert_eq!(missed["total"], 0);
    assert_eq!(missed["overall"]["counts"]["net_length_unchecked"], 1);
}

/// An ambiguous limited net (split with no surviving identity) is reported as not checked rather
/// than silently passed.
#[test]
fn ambiguous_limited_net_is_reported_as_unchecked() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut pins = Vec::new();
    for index in 0..6 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index as i64 * 25_400_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        pins.push(json!({"symbol":session.project().unwrap().symbols().last().unwrap().id(),"terminal":"1"}));
    }
    let connect = |session: &mut Session, a: &Value, b: &Value| {
        session.apply(CONNECT_PINS, &json!({"from":a,"to":b,"expected_revision":session.revision()})).unwrap();
    };
    connect(&mut session, &pins[0], &pins[1]);
    session.apply(crate::nets::PROMOTE, &json!({"anchor":pins[0],"expected_revision":session.revision()})).unwrap();
    let project = session.project().unwrap();
    let net = project.net_registry.records.iter().find(|record| matches!(record.state, State::Active {})).unwrap().id;
    let address = NetAddress { project: project.id(), scope: project.net_scope(), net };
    connect(&mut session, &pins[0], &pins[2]);
    connect(&mut session, &pins[2], &pins[3]);
    connect(&mut session, &pins[0], &pins[4]);
    connect(&mut session, &pins[4], &pins[5]);
    let target = json!({"kind":"net","address":address});
    let args =
        json!({"version":intent::CONTRACT_VERSION,"expected_revision":session.revision(),"target":target,"intent":{"max_length_nm":25_000_000}});
    session.apply(intent::SET, &args).unwrap();
    let selected = crate::selection::Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Default::default()
    };
    session.apply(crate::DELETE_ITEMS, &json!({"items":selected,"expected_revision":session.revision()})).unwrap();
    assert!(matches!(session.project().unwrap().net_registry.record(net).unwrap().state, State::Ambiguous { .. }));

    let report = check(&session);
    let found = length_findings(&report);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].kind, Kind::NetLengthUnchecked);
    let detail = found[0].length.as_ref().unwrap();
    assert_eq!(detail.rule, LengthRule { owner: "electrical_intent", kind: intent::LengthKind::Maximum, target: LengthTarget::Net { address } });
    assert_eq!((detail.limit_nm, detail.length_nm, detail.with_vias_nm, detail.deviation_nm), (25_000_000, None, None, None));
    assert!(found[0].message.contains("was not checked (unavailable)"), "{}", found[0].message);
}

/// A command-built board carrying both a broken net-length limit and an unchecked one, for the
/// finding schema coverage test.
pub(super) fn report_board() -> Session {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 30_000_000);
    limit(&mut session, &nets[0], json!({"max_length_nm": 25_000_000}));
    limit(&mut session, &nets[1], json!({"min_length_nm": 10_000_000}));
    session
}

/// Without authored limits the report has no length findings and lists nothing new, so boards
/// saved before length limits check exactly as before.
#[test]
fn board_without_limits_reports_no_length_findings() {
    let (mut session, nets) = two_nets();
    route(&mut session, &nets[0], 30_000_000);
    let before = check(&session);
    assert!(length_findings(&before).is_empty());
    assert!(!before.counts.contains_key(&Kind::NetLength) && !before.counts.contains_key(&Kind::NetLengthUnchecked));
    assert!(before.violations.iter().all(|v| v.length.is_none()));
    let reply = serde_json::to_value(&before).unwrap();
    assert!(reply["violations"].as_array().unwrap().iter().all(|v| v.get("length").is_none()));

    limit(&mut session, &nets[0], json!({"max_length_nm":25_000_000}));
    limit(&mut session, &nets[0], json!({"min_length_nm":null,"max_length_nm":null}));
    assert_eq!(check(&session), before);
}
