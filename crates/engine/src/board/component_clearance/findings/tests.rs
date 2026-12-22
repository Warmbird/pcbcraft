//! Expected values come from the box coordinates below, not from the report code.
use super::*;
use crate::{
    Session,
    board::{
        component_clearance::{ComponentScope, ReferenceReport, Report, worst_outcome},
        drc::{
            finding_tests::{draft2020_12, schema as design_check_schema},
            waivers::WAIVE_FINDING,
        },
        track::tests::{routed_fixture, view},
    },
};
use pcbcraft_geometry::{
    Body, HAS_STEP_KERNEL, Transform, read_step,
    substrate::{self, BoardPoint, OutlinePath},
    write_step,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::OnceLock};

const MM: i64 = 1_000_000;
const SHARED: [&str; 7] = ["kind", "message", "at", "items", "rule_id", "rule_source", "measure"];

fn schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let schema = serde_json::from_str(include_str!("../../../../../../docs/schemas/component-clearance-report-v1.schema.json")).unwrap();
        draft2020_12::check_schema(&schema, "https://pcbcraft.dev/schemas/component-clearance-report-v1.schema.json");
        schema
    })
}

/// Check a whole `pcb.check_component_clearance` reply against the published schema.
pub(crate) fn validate_reply(reply: &Value) {
    draft2020_12::validate(schema(), reply).unwrap_or_else(|err| panic!("{err}: {reply}"));
}

/// Check a report against a mechanical reference with the published schema.
pub(crate) fn validate_reference_report(report: &ReferenceReport) {
    let mut root = schema().clone();
    root["properties"]["component_clearance"]["$ref"] = json!("#/$defs/reference_report");
    let reply = json!({"revision":0,"component_clearance":report});
    draft2020_12::validate(&root, &reply).unwrap_or_else(|err| panic!("{err}: {reply}"));
}

fn cuboid(origin_nm: [i64; 3], size_nm: [i64; 3]) -> Vec<Body> {
    vec![Body::cuboid("body", origin_nm, size_nm).unwrap()]
}

fn rule(min_clearance_nm: i64, vertical: VerticalMode) -> ComponentClearanceRule {
    ComponentClearanceRule { min_clearance_nm, vertical, max_height_nm: None, first: ComponentScope::default(), second: None }
}

/// Check the first two placements with the given geometry; the third has no body.
fn check_pair(session: &Session, rule: ComponentClearanceRule, first: ComponentGeometry<'_>, second: ComponentGeometry<'_>) -> Report {
    let board = view(session);
    let ids: Vec<String> = board.footprint_ids().collect();
    let run = || {
        board
            .check_component_clearance(rule, |_, id| {
                if id == ids[0] {
                    first
                } else if id == ids[1] {
                    second
                } else {
                    ComponentGeometry::NoBody
                }
            })
            .unwrap()
    };
    let report = run();
    assert_eq!(serde_json::to_string(&report).unwrap(), serde_json::to_string(&run()).unwrap(), "a repeated check must be byte-identical");
    validate_reply(&json!({"revision":0,"component_clearance":report}));
    report
}

#[test]
fn pair_findings_carry_both_items_the_compared_limit_and_a_board_location() {
    let session = routed_fixture();
    let ids: Vec<String> = view(&session).footprint_ids().collect();
    // A 1 mm cube spanning x 2..3, y 3..4 and z 0..1 mm in the Y-up board/1 frame.
    let base = cuboid([2 * MM, 3 * MM, 0], [MM; 3]);
    let half_mm_right = cuboid([3_500_000, 3 * MM, 0], [MM; 3]);
    let touching = cuboid([3 * MM, 3 * MM, 0], [MM; 3]);
    let penetrating = cuboid([2_500_000, 3 * MM, 0], [MM; 3]);
    let one_mm_above = cuboid([2 * MM, 3 * MM, 2 * MM], [MM; 3]);
    let finite = |vertical_gap_nm| VerticalMode::Finite { vertical_gap_nm };

    // (rule, second body, limit, value, x of the finding, words in the message)
    for (rule, other, rule_id, value, limit, x_nm, words) in [
        (rule(600_000, finite(MM)), &half_mm_right, "min_clearance_nm", 500_000, 600_000, 3_250_000, "0.500 mm apart horizontally"),
        (rule(500_000, finite(MM)), &touching, "min_clearance_nm", 0, 500_000, 3 * MM, "touch"),
        (rule(0, finite(0)), &penetrating, "min_clearance_nm", 0, 0, 2_500_000, "overlap"),
        // Equal limits: only the check itself knows that the vertical one was missed.
        (rule(1_500_000, finite(1_500_000)), &one_mm_above, "vertical_gap_nm", MM, 1_500_000, 2 * MM, "1.000 mm vertical gap"),
        (rule(500_000, VerticalMode::Infinite), &one_mm_above, "min_clearance_nm", 0, 500_000, 2 * MM, "overlap in plan view"),
    ] {
        let report = check_pair(&session, rule, ComponentGeometry::Bodies(&base), ComponentGeometry::Bodies(other));
        let row = json!(report.findings[0]);
        assert_eq!(row["outcome"], "violation", "{row}");
        assert_eq!(row["kind"], "component_clearance", "{row}");
        assert_eq!(row["items"], json!([ids[0], ids[1]]), "{row}");
        assert_eq!((&row["first"]["footprint"], &row["second"]["footprint"]), (&json!(ids[0]), &json!(ids[1])));
        assert_eq!(row["rule_id"], rule_id, "{row}");
        assert_eq!(row["rule_source"], "sources", "{row}");
        assert_eq!(json!(report)["sources"][rule_id], json!({"kind":"request"}));
        assert_eq!(row["measure"], json!({"value":value,"limit":limit}), "{row}");
        assert_eq!(row["required_nm"], limit, "{row}");
        // Board Y points down, so the body at board/1 y = 3 mm is at board y = -3 mm.
        assert_eq!(row["at"], json!({"x_nm":x_nm,"y_nm":-3 * MM}), "{row}");
        assert_eq!(row["on_first_nm"][1], 3 * MM, "{row}");
        assert!(row["message"].as_str().unwrap().contains(words), "{row}");
    }
}

/// The underside of a 100 x 60 mm STEP lid falls from z 5.1 to -4.9 mm along X, above a component
/// at x 20..30, y 20..30, z 0..2 mm. The gap is smallest at x = 30 mm: 5.1 - 3 - 2 = 0.1 mm.
#[test]
fn sloped_step_lid_finding_reports_the_smallest_vertical_gap_and_its_place() {
    if !HAS_STEP_KERNEL {
        return;
    }
    let session = routed_fixture();
    // Drawn as an XZ profile, extruded 60 mm, then turned upright.
    let profile = [[0, 5_100_000], [100 * MM, -4_900_000], [100 * MM, 7 * MM], [0, 7 * MM]];
    let outline = OutlinePath { points: profile.map(BoardPoint).to_vec(), closed: true };
    let upright = Transform { axes: [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]], translation_nm: [0, 60 * MM, 0] };
    let solid = substrate::build(&[outline], &[], 60 * MM).unwrap().transformed(&upright).unwrap();
    let lid = read_step(&write_step("lid", &[solid]).unwrap()).unwrap().placed_bodies().unwrap();
    let component = cuboid([20 * MM, 20 * MM, 0], [10 * MM, 10 * MM, 2 * MM]);
    let rule = rule(500_000, VerticalMode::Finite { vertical_gap_nm: MM });

    for (first, second) in [(&component, &lid), (&lid, &component)] {
        let report = check_pair(&session, rule, ComponentGeometry::Bodies(first), ComponentGeometry::Bodies(second));
        let row = json!(report.findings[0]);
        assert_eq!((&row["outcome"], &row["rule_id"]), (&json!("approximate_violation"), &json!("vertical_gap_nm")), "{row}");
        let finding = report.findings[0].finding.as_ref().unwrap();
        let measured = finding.measure.as_ref().unwrap();
        // The STEP round trip is held to 1 micrometre.
        assert!((measured.value - 100_000).abs() <= 1_000 && measured.limit == MM, "{row}");
        assert_eq!(row["vertical_gap_nm"], measured.value, "{row}");
        assert!((finding.at.x_nm - 30 * MM).abs() <= 1_000, "{row}");
        assert!((-30 * MM - 1_000..=-20 * MM + 1_000).contains(&finding.at.y_nm), "{row}");
        assert!(finding.message.contains("0.100 mm vertical gap"), "{row}");
    }
}

/// Two connectors whose pins overlap by 0.5 mm, with shells too detailed to compare.
#[test]
fn an_unchecked_body_pair_never_hides_a_violation() {
    if !HAS_STEP_KERNEL {
        return;
    }
    let session = routed_fixture();
    // A 500-sided plate has almost 2,000 triangles, so two exceed the 2,000,000 pair limit.
    let shell = |x_mm: f64| {
        let points = (0..500_i32)
            .map(|i| {
                let (sin, cos) = (f64::from(i) * std::f64::consts::TAU / 500.0).sin_cos();
                BoardPoint([((x_mm + 5.0 * cos) * 1e6).round() as i64, (5e6 * sin).round() as i64])
            })
            .collect();
        substrate::build(&[OutlinePath { points, closed: true }], &[], MM).unwrap()
    };
    let pin = |x_nm| Body::cuboid("pin", [x_nm, 20 * MM, 0], [MM; 3]).unwrap();
    let rule = rule(500_000, VerticalMode::Finite { vertical_gap_nm: 500_000 });
    let check = |first: &[Body], second: &[Body]| {
        let report = check_pair(&session, rule, ComponentGeometry::Bodies(first), ComponentGeometry::Bodies(second));
        json!(report.findings[0])
    };

    let row = check(&[shell(0.0)], &[shell(40.0)]);
    assert_eq!((&row["outcome"], &row["kind"]), (&json!("unsupported"), &json!("component_clearance_unavailable")), "{row}");
    let reason = row["reason"].as_str().unwrap().to_owned();
    assert!(reason.contains("triangle pair limit"), "{row}");

    // With pins that clear each other the comparison is still incomplete, never a pass.
    assert_eq!(check(&[pin(0), shell(0.0)], &[pin(5 * MM), shell(40.0)])["outcome"], "unsupported");

    for (first, second) in [([pin(0), shell(0.0)], [pin(500_000), shell(40.0)]), ([shell(0.0), pin(0)], [shell(40.0), pin(500_000)])] {
        let row = check(&first, &second);
        assert_eq!((&row["outcome"], &row["relation"]), (&json!("violation"), &json!("penetrating")), "{row}");
        assert_eq!(row["kind"], "component_clearance", "{row}");
        assert_eq!(row["measure"], json!({"value":0,"limit":500_000}), "{row}");
        assert_eq!(row["unchecked_reason"], reason, "{row}");
        let message = row["message"].as_str().unwrap();
        assert!(message.contains("overlap; some of their body pairs were not checked") && message.ends_with(&reason), "{row}");
    }
}

#[test]
fn worst_body_pair_keeps_estimated_violations_and_ranks_unchecked_above_clear() {
    let (on_first_nm, on_second_nm) = ([0; 3], [100_000, 0, 0]);
    let estimate = PairOutcome::ApproximateViolation {
        distance_nm: 100_000,
        horizontal_distance_nm: 100_000,
        vertical_gap_nm: 0,
        limit: ClearanceLimit::Horizontal,
        required_nm: 500_000,
        on_first_nm,
        on_second_nm,
        unchecked_reason: None,
    };
    let (distance_nm, horizontal_distance_nm, vertical_gap_nm) = (MM, MM, 0);
    let verified = PairOutcome::VerifiedClear { distance_nm, horizontal_distance_nm, vertical_gap_nm, on_first_nm, on_second_nm };
    let approximate = PairOutcome::ApproximateClear { distance_nm, horizontal_distance_nm, vertical_gap_nm, on_first_nm, on_second_nm };
    let unsupported = PairOutcome::Unsupported { reason: "too detailed".into() };
    let mut incomplete = estimate.clone();
    if let PairOutcome::ApproximateViolation { unchecked_reason, .. } = &mut incomplete {
        *unchecked_reason = Some("too detailed".into());
    }
    for (a, b, expected) in [
        (&estimate, &unsupported, &incomplete),
        (&estimate, &verified, &estimate),
        (&unsupported, &verified, &unsupported),
        (&unsupported, &approximate, &unsupported),
        (&verified, &approximate, &approximate),
    ] {
        assert_eq!(worst_outcome([a.clone(), b.clone()]).as_ref(), Some(expected));
        assert_eq!(worst_outcome([b.clone(), a.clone()]).as_ref(), Some(expected));
    }
    assert_eq!(worst_outcome([]), None);
}

#[test]
fn clear_pairs_have_no_finding_and_unchecked_pairs_point_at_the_missing_geometry() {
    let session = routed_fixture();
    let ids: Vec<String> = view(&session).footprint_ids().collect();
    let base = cuboid([0; 3], [MM; 3]);
    let far = cuboid([5 * MM, 0, 0], [MM; 3]);
    let rule = rule(500_000, VerticalMode::Finite { vertical_gap_nm: 500_000 });
    let (bodies, missing, unsupported) =
        (ComponentGeometry::Bodies(&base), ComponentGeometry::Missing("no 3D model"), ComponentGeometry::Unsupported("STEP hash mismatch"));

    let clear = check_pair(&session, rule, bodies, ComponentGeometry::Bodies(&far));
    let row = json!(clear.findings[0]);
    assert_eq!(row["outcome"], "verified_clear");
    assert!(SHARED.iter().all(|field| row.get(field).is_none()), "{row}");

    let origins: Vec<Point> =
        check_pair(&session, rule, bodies, missing).findings.iter().flat_map(|row| [row.first.origin, row.second.origin]).collect();
    assert_ne!(origins[0], origins[1]);
    for (first, second, outcome, at, reason) in [
        (bodies, missing, "missing", origins[1], "no 3D model"),
        (missing, bodies, "missing", origins[0], "no 3D model"),
        (bodies, unsupported, "unsupported", origins[1], "STEP hash mismatch"),
        // Missing outranks unsupported, so the finding is about the second component.
        (unsupported, missing, "missing", origins[1], "no 3D model"),
        (missing, missing, "missing", origins[0], "no 3D model"),
        (bodies, ComponentGeometry::Bodies(&[]), "missing", origins[1], "no solid geometry"),
    ] {
        let report = check_pair(&session, rule, first, second);
        let row = json!(report.findings[0]);
        assert_eq!(row["outcome"], outcome, "{row}");
        assert_eq!(row["kind"], "component_clearance_unavailable", "{row}");
        assert_eq!(row["items"], json!([ids[0], ids[1]]), "{row}");
        assert_eq!((&row["rule_id"], &row["rule_source"]), (&json!("geometry_availability"), &json!("implicit")), "{row}");
        assert!(row.get("measure").is_none(), "{row}");
        assert_eq!(row["at"], json!(at), "{row}");
        let message = row["message"].as_str().unwrap();
        assert!(message.contains("was not checked") && message.contains(reason), "{row}");
    }
}

#[test]
fn reference_and_height_findings_use_the_same_fields() {
    let session = routed_fixture();
    let board = view(&session);
    let first = board.footprint_ids().next().unwrap();
    let origin = board.placement(&first).map(|p| Point { x_nm: p.x_nm, y_nm: p.y_nm }).unwrap();
    let substrate = cuboid([0, 0, -1_600_000], [10 * MM, 10 * MM, 1_600_000]);
    let tall = cuboid([MM, MM, 0], [MM, MM, 3 * MM]);
    // The lid's underside is 2.5 mm above the board: 0.5 mm inside the 3 mm component.
    let lid = cuboid([0, 0, 2_500_000], [10 * MM, 10 * MM, MM]);
    let reference = ReferenceIdentity { id: "enclosure-main".into(), name: Some("Main Enclosure".into()) };
    let rule = ComponentClearanceRule { max_height_nm: Some(2_000_000), ..rule(500_000, VerticalMode::Finite { vertical_gap_nm: 3 * MM }) };
    let check = |lid| {
        let report = board
            .check_reference_clearance(rule, reference.clone(), lid, ComponentGeometry::Bodies(&substrate), |_, id| {
                if id == first { ComponentGeometry::Bodies(&tall) } else { ComponentGeometry::Missing("no 3D model") }
            })
            .unwrap();
        validate_reference_report(&report);
        json!(report)
    };

    let report = check(ComponentGeometry::Bodies(&lid));
    assert_eq!(report, check(ComponentGeometry::Bodies(&lid)));
    let rows = report["findings"].as_array().unwrap();
    assert_eq!(rows[0]["kind"], "reference_clearance");
    assert_eq!(rows[0]["items"], json!([board.target.board.to_string(), "enclosure-main"]));
    assert_eq!((&rows[0]["rule_id"], &rows[0]["measure"]), (&json!("vertical_gap_nm"), &json!({"value":2_500_000,"limit":3 * MM})));
    assert!(rows[0]["message"].as_str().unwrap().starts_with("Board and Main Enclosure "), "{}", rows[0]);
    assert_eq!(rows[1]["kind"], "reference_clearance");
    assert_eq!(rows[1]["items"], json!([first, "enclosure-main"]));
    assert_eq!((&rows[1]["relation"], &rows[1]["at"]), (&json!("penetrating"), &json!({"x_nm":MM,"y_nm":-MM})));
    assert_eq!(rows[2]["kind"], "reference_clearance_unavailable");

    let heights = report["height_checks"].as_array().unwrap();
    assert_eq!(heights[0]["kind"], "component_height");
    assert_eq!(heights[0]["items"], json!([first]));
    assert_eq!(heights[0]["at"], json!(origin));
    assert_eq!((&heights[0]["rule_id"], &heights[0]["measure"]), (&json!("max_height_nm"), &json!({"value":3 * MM,"limit":2 * MM})));
    assert_eq!(report["sources"]["max_height_nm"], json!({"kind":"request"}));
    assert_eq!(heights[1]["kind"], "component_height_unavailable");

    // Without the reference nothing is certified: every row says it was not checked.
    let unavailable = check(ComponentGeometry::Missing("reference file not found"));
    let rows = unavailable["findings"].as_array().unwrap();
    assert!(rows.iter().all(|row| row["kind"] == "reference_clearance_unavailable" && row.get("measure").is_none()), "{unavailable}");
    assert_eq!(rows[0]["at"], json!({"x_nm":0,"y_nm":0}), "the board has no placement to point at");
    assert_eq!(rows[1]["at"], json!(origin));
}

/// A client that reads board design check findings can read these fields unchanged, but the
/// kinds must not overlap: they are never reported or waived by `pcb.check_design`.
#[test]
fn shared_fields_match_the_design_check_schema_and_kinds_stay_separate() {
    let resolve = |root: &Value, node: &Value| match node["$ref"].as_str() {
        Some(pointer) => root["$defs"][pointer.strip_prefix("#/$defs/").unwrap()].clone(),
        None => node.clone(),
    };
    let design = &design_check_schema()["$defs"];
    for result in ["clearance_result", "reference_result", "height_result"] {
        for field in ["message", "at", "items", "rule_id", "rule_source", "measure"] {
            assert_eq!(
                resolve(schema(), &schema()["$defs"][result]["properties"][field]),
                resolve(design_check_schema(), &design["finding"]["properties"][field]),
                "{result}.{field}"
            );
        }
    }
    let kinds = |defs: &Value| -> BTreeSet<String> { serde_json::from_value(defs["kind"]["enum"].clone()).unwrap() };
    let declared = kinds(&schema()["$defs"]);
    assert_eq!(declared.len(), 6);
    assert!(declared.is_disjoint(&kinds(design)));

    let mut session = routed_fixture();
    let (base, near) = (cuboid([0; 3], [MM; 3]), cuboid([MM, 0, 0], [MM; 3]));
    let report = check_pair(&session, rule(500_000, VerticalMode::Infinite), ComponentGeometry::Bodies(&base), ComponentGeometry::Bodies(&near));
    let params = json!({"board":view(&session).target.board,"finding":report.findings[0],"reason":"Reviewed","expected_revision":session.revision()});
    let before = session.inspect();
    assert!(session.apply(WAIVE_FINDING, &params).is_err());
    assert_eq!(session.inspect(), before);
}

#[test]
fn schema_rejects_rows_that_misstate_their_outcome() {
    let session = routed_fixture();
    let (base, near) = (cuboid([0; 3], [MM; 3]), cuboid([MM, 0, 0], [MM; 3]));
    let rule = rule(500_000, VerticalMode::Infinite);
    let violation = check_pair(&session, rule, ComponentGeometry::Bodies(&base), ComponentGeometry::Bodies(&near));
    let missing = check_pair(&session, rule, ComponentGeometry::Bodies(&base), ComponentGeometry::Missing("no 3D model"));
    for (report, field, value) in [
        (&violation, "outcome", json!("verified_clear")),
        (&violation, "outcome", json!("approximate_violation")),
        (&violation, "rule_source", json!("implicit")),
        (&violation, "items", json!(["footprint-1"])),
        (&violation, "extra", json!(1)),
        (&missing, "outcome", json!("verified_clear")),
        (&missing, "kind", json!("component_clearance")),
        (&missing, "measure", json!({"value":0,"limit":0})),
    ] {
        let mut reply = json!({"revision":0,"component_clearance":report});
        validate_reply(&reply);
        reply["component_clearance"]["findings"][0][field] = value.clone();
        assert!(draft2020_12::validate(schema(), &reply).is_err(), "accepted {field} = {value}");
    }
}
