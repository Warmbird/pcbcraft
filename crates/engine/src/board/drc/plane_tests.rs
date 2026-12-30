//! Optional minimum plane web: narrow copper between openings in a reference plane's fill,
//! touch and continuous-web exclusions, the plane's own thermal spokes, an unpoured plane,
//! parity with the resumable job, and unchanged reports and bytes while unset.
use super::*;
use crate::board::{
    fill::UNFILL_ZONES,
    rules::Values,
    track::tests::view,
    zones::{Connection, Hatch, Options, SET_ZONE},
};
use crate::persistence::{decode_documents, encode_documents};
use crate::{ADD_VIA, MOVE_TRACKS, SET_BOARD_SETUP, SET_RULES};
use serde_json::json;

const MM: i64 = 1_000_000;
/// Vias sit well away from the fixture's footprints and routes, which stay below y = 5 mm.
const ROW_Y: i64 = 20 * MM;

/// The routed fill fixture's zone, which covers the whole board on the front copper layer,
/// made the plane of that layer by naming its net as the layer's plane default.
fn plane(connection: Connection) -> (Session, Uuid, Uuid) {
    let mut s = crate::board::fill::tests::fixture(connection, 0);
    let (zone, layer) = make_plane(&mut s);
    (s, zone, layer)
}

/// Name the first zone's net as the plane default of its first layer, returning both.
fn make_plane(s: &mut Session) -> (Uuid, Uuid) {
    let zone = view(s).zones()[0].clone();
    let layer = zone.layers[0];
    let (board, setup) = (view(s).target.board, view(s).setup().unwrap().clone());
    s.apply(
        SET_BOARD_SETUP,
        &json!({"board":board,"expected_revision":s.revision(),"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":layer,"net":zone.net}]}}),
    )
    .unwrap();
    (zone.id, layer)
}

/// Add a 0.6 mm via with a 0.3 mm drill on a foreign net, which the plane clears.
fn via(s: &mut Session, x_nm: i64) {
    let (plane_net, target) = {
        let v = view(s);
        let plane_net = v.zones()[0].net;
        let plane_member = v.project().accepted_net_memberships().ids[&plane_net];
        let line = v.ratsnest().unwrap().lines.into_iter().find(|line| line.net != plane_member).expect("fixture has a foreign net");
        let pad = format!("{}:{}", line.from.footprint, line.from.pad.number.as_str());
        (plane_net, v.net_class_target_for_copper(&pad).unwrap().unwrap())
    };
    s.apply(
        ADD_VIA,
        &json!({"at":{"x_nm":x_nm,"y_nm":ROW_Y},"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    assert_ne!(view(s).vias().last().unwrap().net_assignment.unwrap().net, plane_net);
}

/// Centre spacing of two vias whose plane openings leave a web of about `web` nanometres:
/// each opening is the via's pad grown by the board clearance.
fn pitch(s: &Session, web: i64) -> i64 {
    2 * (300_000 + view(s).effective_rules().values.clearance_nm) + web
}

/// Findings of one kind from a serialized report.
fn findings<'a>(report: &'a serde_json::Value, kind: &str) -> Vec<&'a serde_json::Value> {
    report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == kind).collect()
}

/// Plane web findings in the row of test vias, away from the fixture's own pads.
fn row(report: &serde_json::Value) -> Vec<&serde_json::Value> {
    findings(report, "plane_perforation").into_iter().filter(|v| v["at"]["y_nm"].as_i64().unwrap() > 10 * MM).collect()
}

/// The measured web of a finding, in millimetres, read back from its message.
fn web_mm(finding: &serde_json::Value) -> f64 {
    let message = finding["message"].as_str().unwrap();
    let start = message.find("plane web ").unwrap() + "plane web ".len();
    message[start..].split(' ').next().unwrap().parse().unwrap()
}

/// Save complete board defaults, and plane rules when given, through the shared command.
fn set_rules(s: &mut Session, rules: serde_json::Value, planes: Option<serde_json::Value>) -> Result<u64, CommandError> {
    let board = s.project().unwrap().board_target().unwrap().board;
    let mut params = json!({"board":board,"expected_revision":s.revision(),"rules":rules});
    if let Some(planes) = planes {
        params["planes"] = planes;
    }
    s.apply(SET_RULES, &params)
}

/// The resumable job gives the synchronous report for every batch size.
fn assert_job_matches(s: &Session, params: &serde_json::Value) {
    let expected = s.check_design(params).unwrap();
    for budget in [1, 7, 4096] {
        let mut job = s.design_check_job(params).unwrap();
        let mut steps = 0;
        while !job.step(budget) {
            steps += 1;
            assert!(steps < 1_000_000);
        }
        assert_eq!(json!(job.take_report().unwrap()), expected, "budget={budget}");
    }
}

/// A board with a reference plane and two vias leaving a 0.1 mm web, for DRC report fixtures.
pub(super) fn report_board() -> Session {
    let (mut s, _, _) = plane(Connection::Solid);
    let pitch = pitch(&s, 100_000);
    via(&mut s, 10 * MM);
    via(&mut s, 10 * MM + pitch);
    s
}

/// Two vias whose plane openings leave a 0.1 mm web under a 0.2 mm rule give one finding on
/// the plane's layer, naming the zone, with the measured web and the middle of the strip.
#[test]
fn openings_closer_than_the_rule_are_flagged_once() {
    let (mut s, zone, layer) = plane(Connection::Solid);
    let pitch = pitch(&s, 100_000);
    via(&mut s, 10 * MM);
    via(&mut s, 10 * MM + pitch);
    let report = s.check_design(&json!({"min_plane_web_nm":200_000})).unwrap();
    let found = row(&report);
    assert_eq!(found.len(), 1, "{report}");
    let name = view(&s).layers().into_iter().find(|candidate| candidate.id == layer).unwrap().name;
    let message = found[0]["message"].as_str().unwrap();
    assert!(message.starts_with(&format!("{name} plane web ")), "{message}");
    assert!(message.ends_with("is below the 0.200 mm rule"), "{message}");
    assert_eq!(found[0]["measure"]["limit"], 200_000);
    assert_eq!(found[0]["measure"]["layer"], json!(layer));
    assert!(found[0]["measure"]["value"].as_i64().unwrap() < 200_000);
    let web = web_mm(found[0]);
    assert!((0.09..=0.1).contains(&web), "{message}");
    assert_eq!(found[0]["items"], json!([zone.to_string()]));
    let x = found[0]["at"]["x_nm"].as_i64().unwrap();
    assert!((x - (10 * MM + pitch / 2)).abs() <= 50_000, "{}", found[0]);
    assert!((found[0]["at"]["y_nm"].as_i64().unwrap() - ROW_Y).abs() <= 50_000, "{}", found[0]);
    assert!(findings(&report, "plane_perforation_unavailable").is_empty(), "{report}");
    assert_eq!(report["planes"], json!({"min_plane_web_nm":200_000}));

    // Moving the second via apart widens the web above the 0.2 mm rule and clears the finding.
    let second_via = view(&s).vias().iter().max_by_key(|v| v.at.x_nm).unwrap().id;
    s.apply(MOVE_TRACKS, &json!({"vias":[second_via],"dx_nm":200_000,"dy_nm":0,"expected_revision":s.revision()})).unwrap();
    let widened = s.check_design(&json!({"min_plane_web_nm":200_000})).unwrap();
    assert!(row(&widened).is_empty(), "{widened}");
    assert!(findings(&widened, "plane_perforation_unavailable").is_empty(), "{widened}");
}

/// A web at or above the rule, the same vias in a copper layer without a plane default, and a
/// board with no zones at all give no finding.
#[test]
fn wide_webs_and_ordinary_zones_are_not_flagged() {
    let (mut s, _, _) = plane(Connection::Solid);
    let pitch = pitch(&s, 100_000);
    via(&mut s, 10 * MM);
    via(&mut s, 10 * MM + pitch);
    assert!(row(&s.check_design(&json!({"min_plane_web_nm":50_000})).unwrap()).is_empty());

    let mut s = crate::board::fill::tests::fixture(Connection::Solid, 0);
    via(&mut s, 10 * MM);
    via(&mut s, 10 * MM + pitch);
    let report = s.check_design(&json!({"min_plane_web_nm":200_000})).unwrap();
    assert!(findings(&report, "plane_perforation").is_empty(), "{report}");
    assert!(findings(&report, "plane_perforation_unavailable").is_empty(), "{report}");

    let mut empty = Session::default();
    empty.apply("project.new", &json!({"create_board":true})).unwrap();
    empty.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":empty.revision()})).unwrap();
    let report = empty.check_design(&json!({"min_plane_web_nm":200_000})).unwrap();
    assert!(findings(&report, "plane_perforation").is_empty(), "{report}");
    assert!(findings(&report, "plane_perforation_unavailable").is_empty(), "{report}");
}

/// Openings that overlap merge into one in the poured copper and leave no web.
#[test]
fn overlapping_openings_leave_no_web() {
    let (mut s, _, _) = plane(Connection::Solid);
    let pitch = pitch(&s, -100_000);
    via(&mut s, 10 * MM);
    via(&mut s, 10 * MM + pitch);
    assert!(row(&s.check_design(&json!({"min_plane_web_nm":1_000_000})).unwrap()).is_empty());
}

/// Four equally spaced openings in a row give one finding for each neighbouring pair. The
/// outer pair's midpoint lies in the middle copper web, yet its witness segment passes through
/// both inner openings; under a rule wider than the outer-pair gap only the three adjacent
/// webs are reported, and the resumable job agrees.
#[test]
fn a_row_of_openings_reports_each_neighbouring_web() {
    let (mut s, _, _) = plane(Connection::Solid);
    let pitch = pitch(&s, 100_000);
    for index in 0..4 {
        via(&mut s, 10 * MM + index * pitch);
    }
    let params = json!({"min_plane_web_nm":2_500_000});
    let report = s.check_design(&params).unwrap();
    let found = row(&report);
    assert_eq!(found.len(), 3, "{report}");
    assert!(found.iter().all(|finding| (0.09..=0.1).contains(&web_mm(finding))), "{report}");
    let mut xs: Vec<i64> = found.iter().map(|finding| finding["at"]["x_nm"].as_i64().unwrap()).collect();
    xs.sort_unstable();
    for (index, x) in xs.into_iter().enumerate() {
        let expected = 10 * MM + index as i64 * pitch + pitch / 2;
        assert!((x - expected).abs() <= 50_000, "index={index}: got {x}, expected ~{expected}, {report}");
    }
    assert!(findings(&report, "plane_perforation_unavailable").is_empty(), "{report}");
    assert_job_matches(&s, &params);
}

/// An outline notch cutting across the witness segment between two openings excludes the pair
/// even when the segment's midpoint still lies in poured copper.
#[test]
fn an_outline_notch_across_the_witness_segment_excludes_the_web() {
    let (mut s, zone, _) = plane(Connection::Solid);
    via(&mut s, 10 * MM);
    via(&mut s, 14 * MM);
    let params = json!({"min_plane_web_nm":3_500_000});
    let unnotched = s.check_design(&params).unwrap();
    let found = row(&unnotched);
    assert_eq!(found.len(), 1, "{unnotched}");
    assert!((2.9..=3.05).contains(&web_mm(found[0])), "{unnotched}");

    let points = [
        [-5 * MM, -5 * MM],
        [25 * MM, -5 * MM],
        [25 * MM, 35 * MM],
        [11_500_000, 35 * MM],
        [11_500_000, 19 * MM],
        [11 * MM, 19 * MM],
        [11 * MM, 35 * MM],
        [-5 * MM, 35 * MM],
    ]
    .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(SET_ZONE, &json!({"zone":zone,"points":points,"expected_revision":s.revision()})).unwrap();
    let notched = s.check_design(&params).unwrap();
    assert!(row(&notched).is_empty(), "{notched}");
    assert!(findings(&notched, "plane_perforation_unavailable").is_empty(), "{notched}");
    assert_job_matches(&s, &params);
}

/// Unset, the check reports nothing and the report carries no `planes` key.
#[test]
fn unset_rule_reports_nothing() {
    let (mut s, _, _) = plane(Connection::Solid);
    let pitch = pitch(&s, 100_000);
    via(&mut s, 10 * MM);
    via(&mut s, 10 * MM + pitch);
    let report = s.check_design(&json!({})).unwrap();
    assert!(report.get("planes").is_none(), "{report}");
    assert!(findings(&report, "plane_perforation").is_empty());
    assert!(findings(&report, "plane_perforation_unavailable").is_empty());
}

/// A plane whose pour was removed cannot be checked, which is reported once for the plane and
/// never as a pass; the resumable job agrees.
#[test]
fn an_unpoured_plane_is_reported_as_unchecked() {
    let (mut s, zone, _) = plane(Connection::Solid);
    let pitch = pitch(&s, 100_000);
    via(&mut s, 10 * MM);
    via(&mut s, 10 * MM + pitch);
    s.execute(UNFILL_ZONES, &json!({})).unwrap();
    let params = json!({"min_plane_web_nm":200_000});
    let report = s.check_design(&params).unwrap();
    let unchecked = findings(&report, "plane_perforation_unavailable");
    assert_eq!(unchecked.len(), 1, "{report}");
    assert!(unchecked[0]["message"].as_str().unwrap().contains("no current fill"), "{report}");
    assert_eq!(unchecked[0]["items"], json!([zone.to_string()]));
    assert!(findings(&report, "plane_perforation").is_empty(), "{report}");
    assert_job_matches(&s, &params);
}

/// The spokes of the plane's own thermal reliefs are intended narrow copper: under a rule wider
/// than the spokes, no finding lies inside a relief of the plane's net.
#[test]
fn own_thermal_spokes_are_not_webs() {
    let limit = json!({"min_plane_web_nm":310_000});
    let (s, zone, layer) = plane(Connection::Thermal);
    let v = view(&s);
    let geometry = crate::board::clearance::BoardGeometry::new(v);
    let reliefs = crate::board::fill::thermal_envelopes(v, &geometry, &[(zone, layer)]).unwrap().remove(0);
    assert!(!reliefs.is_empty(), "the plane's own pads have thermal reliefs");
    let report = s.check_design(&limit).unwrap();
    for finding in findings(&report, "plane_perforation") {
        let at = [finding["at"]["x_nm"].as_i64().unwrap(), finding["at"]["y_nm"].as_i64().unwrap()];
        assert!(reliefs.iter().all(|relief| relief.contains(at).unwrap() == Some(false)), "{finding}");
    }
    assert!(findings(&report, "plane_perforation_unavailable").is_empty(), "{report}");
    assert_job_matches(&s, &limit);
}

/// The resumable job gives the synchronous report for every batch size, with and without
/// findings.
#[test]
fn the_job_matches_the_synchronous_report() {
    let (mut s, _, _) = plane(Connection::Solid);
    let pitch = pitch(&s, 100_000);
    via(&mut s, 10 * MM);
    via(&mut s, 10 * MM + pitch);
    for params in [json!({}), json!({"min_plane_web_nm":50_000}), json!({"min_plane_web_nm":200_000})] {
        assert_job_matches(&s, &params);
    }
}

/// Setting the rule saves a `planes` object under the plane rule board format, which
/// round-trips and applies with a board source; a request cannot weaken it, a rules edit
/// without `planes` keeps it, and clearing it restores the earlier bytes. A saved rule under an
/// older format, or the newer format without one, is refused on load.
#[test]
fn saved_plane_rule_round_trips_and_unset_keeps_bytes() {
    let (mut s, _, _) = plane(Connection::Solid);
    let pitch = pitch(&s, 100_000);
    via(&mut s, 10 * MM);
    via(&mut s, 10 * MM + pitch);
    set_rules(&mut s, json!(Values::default()), None).unwrap();
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&plain);
    assert!(!String::from_utf8_lossy(&plain[&path]).contains("\"planes\""));
    let revision = s.revision();
    set_rules(&mut s, json!(Values::default()), Some(json!({}))).unwrap();
    assert_eq!(s.revision(), revision, "empty plane rules on a board without them are no change");

    set_rules(&mut s, json!(Values::default()), Some(json!({"min_plane_web_nm":200_000}))).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = String::from_utf8(saved[&path].clone()).unwrap();
    assert!(text.contains("\"planes\":{\"min_plane_web_nm\":200000}"), "{text}");
    let header = format!("\"format\": \"{}\"", crate::persistence::PLANE_RULE_BOARD_FORMAT);
    assert!(text.contains(&header), "{text}");
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let effective = reopened.board_view(reopened.board_target().unwrap()).unwrap().effective_rules();
    assert_eq!(effective.planes.min_plane_web_nm, Some(200_000));
    assert!(matches!(effective.sources["min_plane_web_nm"], crate::board::rules::Source::Board { .. }));
    assert_eq!(row(&s.check_design(&json!({})).unwrap()).len(), 1, "saved rule applies");
    let refused = s.check_design(&json!({"min_plane_web_nm":50_000})).unwrap_err();
    assert!(format!("{refused:?}").contains("cannot weaken"), "{refused:?}");

    set_rules(&mut s, json!(Values { clearance_nm: 250_000, ..Values::default() }), None).unwrap();
    assert_eq!(view(&s).effective_rules().planes.min_plane_web_nm, Some(200_000), "omitted plane rules are kept");
    set_rules(&mut s, json!(Values::default()), Some(json!({}))).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
    for bad in [json!({"min_plane_web_nm":-1}), json!({"min_plane_web_nm":null}), json!({"other_nm":1}), json!([200_000])] {
        assert!(set_rules(&mut s, json!(Values::default()), Some(bad)).is_err());
    }
    assert!(set_rules(&mut s, json!(null), Some(json!({"min_plane_web_nm":1}))).is_err(), "plane rules need board defaults");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);

    let plain_text = String::from_utf8(plain[&path].clone()).unwrap();
    let start = plain_text.find("pcbcraft-board/").unwrap();
    let older = &plain_text[start..start + plain_text[start..].find('"').unwrap()];
    assert_ne!(older, crate::persistence::PLANE_RULE_BOARD_FORMAT);
    let mut relabelled = saved.clone();
    let expected = format!("plane rules require board format {}", crate::persistence::PLANE_RULE_BOARD_FORMAT);
    for downgraded in [older, "pcbcraft-board/100", "pcbcraft-board/101", "pcbcraft-board/102"] {
        relabelled.insert(path.clone(), text.replacen(&header, &format!("\"format\": \"{downgraded}\""), 1).into_bytes());
        assert!(decode_documents(&relabelled).unwrap_err().contains(&expected), "{downgraded}");
    }
    relabelled.insert(path.clone(), plain_text.replacen(older, crate::persistence::PLANE_RULE_BOARD_FORMAT, 1).into_bytes());
    assert!(decode_documents(&relabelled).unwrap_err().contains(&expected));
}

/// A hatched reference plane is reported as unchecked (plane web checks only solid planes)
/// with job parity, and a board with both a hatched zone and a saved plane rule saves as the
/// plane-rule format and returns to the hatched-zone format when the plane rule is cleared.
#[test]
fn hatched_plane_is_unavailable_and_combines_with_saved_rule() {
    let (mut s, zone, _) = plane(Connection::Solid);
    let options = Options { hatch: Some(Hatch { line_width_nm: 250_000, gap_nm: 1_000_000, angle_mdeg: 0 }), ..view(&s).zones()[0].options.clone() };
    s.apply(SET_ZONE, &json!({"zone":zone,"options":options,"expected_revision":s.revision()})).unwrap();
    let params = json!({"min_plane_web_nm":500_000});
    let report = s.check_design(&params).unwrap();
    let unchecked = findings(&report, "plane_perforation_unavailable");
    assert_eq!(unchecked.len(), 1, "{report}");
    assert!(unchecked[0]["message"].as_str().unwrap().contains("hatched"), "{report}");
    assert_eq!(unchecked[0]["items"], json!([zone.to_string()]));
    assert!(findings(&report, "plane_perforation").is_empty(), "{report}");
    assert_job_matches(&s, &params);

    set_rules(&mut s, json!(Values::default()), None).unwrap();
    let hatched_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&hatched_only);
    assert!(String::from_utf8_lossy(&hatched_only[&path]).contains("pcbcraft-board/95"));

    set_rules(&mut s, json!(Values::default()), Some(json!({"min_plane_web_nm":200_000}))).unwrap();
    let both = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&both[&path]).contains(crate::persistence::PLANE_RULE_BOARD_FORMAT));
    let reopened = decode_documents(&both).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), both);

    // The plane header also carries drill limits; clearing just the web restores format 98.
    let board = s.project().unwrap().board_target().unwrap().board;
    let limits = Values { min_non_plated_drill_nm: 300_000, ..Default::default() };
    let mut params = crate::board::rules::set_rules_params(board, s.revision(), Some(limits));
    s.apply(SET_RULES, &params).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&combined[&path]).contains(crate::persistence::PLANE_RULE_BOARD_FORMAT));
    assert_eq!(encode_documents(decode_documents(&combined).unwrap()).unwrap(), combined);
    params["expected_revision"] = json!(s.revision());
    params["planes"] = json!({});
    s.apply(SET_RULES, &params).unwrap();
    let drills = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&drills[&path]).contains("pcbcraft-board/98"));

    set_rules(&mut s, json!(Values::default()), Some(json!({}))).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), hatched_only);
}

/// A waiver for a request-local `plane_perforation` finding (with no saved board plane rule)
/// selects `PLANE_RULE_BOARD_FORMAT`, round-trips, and is refused under older board headers.
#[test]
fn request_local_plane_perforation_waiver_uses_plane_rule_format() {
    let (mut s, _, _) = plane(Connection::Solid);
    let pitch = pitch(&s, 100_000);
    via(&mut s, 10 * MM);
    via(&mut s, 10 * MM + pitch);
    let report = s.check_design(&json!({"min_plane_web_nm": 250_000})).unwrap();
    let finding = &row(&report)[0];
    let params = json!({
        "board": view(&s).target.board,
        "finding": finding,
        "reason": "Request-local plane web waiver",
        "expected_revision": s.revision()
    });
    s.apply(crate::board::drc::waivers::WAIVE_FINDING, &params).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&saved);
    let text = String::from_utf8_lossy(&saved[&path]);
    assert!(text.contains(crate::persistence::PLANE_RULE_BOARD_FORMAT), "{text}");
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    // Older headers must refuse a `plane_perforation` waiver.
    for older in ["pcbcraft-board/97", "pcbcraft-board/98", "pcbcraft-board/99", "pcbcraft-board/100", "pcbcraft-board/101", "pcbcraft-board/102"] {
        let mut downgraded = saved.clone();
        downgraded.insert(path.clone(), text.replace(crate::persistence::PLANE_RULE_BOARD_FORMAT, older).into_bytes());
        let err = decode_documents(&downgraded).err().unwrap();
        assert!(err.contains(crate::persistence::PLANE_RULE_BOARD_FORMAT), "{older}: {err}");
    }

    // Coexists with a non-default Update PCB removal limit under format 103, and reverts to
    // format 102 when the plane waiver is removed.
    let board = view(&s).target.board;
    let waiver_id = s.project().unwrap().board.waivers[0].id;
    s.apply(crate::SET_REMOVAL_LIMIT, &json!({"board":board,"limit":4,"expected_revision":s.revision()})).unwrap();
    let with_limit = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&with_limit[&path]).contains(crate::persistence::PLANE_RULE_BOARD_FORMAT));
    assert_eq!(encode_documents(decode_documents(&with_limit).unwrap()).unwrap(), with_limit);
    s.apply(crate::board::drc::waivers::REMOVE_WAIVER, &json!({"board":board,"waiver":waiver_id,"expected_revision":s.revision()})).unwrap();
    let limit_only = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&limit_only[&path]).contains("pcbcraft-board/102"));
    assert_eq!(encode_documents(decode_documents(&limit_only).unwrap()).unwrap(), limit_only);
}
