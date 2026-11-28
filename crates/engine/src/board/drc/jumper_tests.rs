//! Wire jumper findings through the board design check and its background job.

use super::*;
use crate::{
    ADD_TRACKS, ASSIGN_FOOTPRINT, DELETE_SYMBOL, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM, Session,
    SessionScope,
    board::{
        definition::CURRENT_FORMAT,
        ratsnest::jumper_tests::two_pads,
        track::tests::{copper_layers, view},
        update::{APPLY_UPDATE, INITIALIZE_BASELINE, PREVIEW_UPDATE},
    },
    net_labels,
    persistence::{decode_documents, encode_documents},
};
use serde_json::{Value, json};

/// Use the shared commands to place copies of one footprint, each with the given pin nets.
fn fixture(footprint: &Value, names: &[[&str; 2]], setup: bool, accept: bool) -> Session {
    let manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":"jumper-fixture","name":"Wire-jumper fixture","license":"MIT OR Apache-2.0"});
    let id = footprint["id"].as_str().unwrap();
    let documents = json!({"library.json":manifest.to_string(), format!("footprints/{id}.json"):footprint.to_string()});
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply("library.load_source", &json!({"source":"jumper-fixture","documents":documents})).unwrap();
    if setup {
        s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    }
    for (index, names) in names.iter().enumerate() {
        let x_nm = i64::try_from(index).unwrap() * 20_000_000;
        s.apply(PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let symbol = &s.project().unwrap().symbols[index];
        let (component, pins) = (symbol.component_id(), symbol.pins());
        for (name, pin) in names.iter().zip(&pins) {
            s.apply(net_labels::ADD, &json!({"name":name,"style":"global","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":s.revision()}))
                .unwrap();
        }
        s.apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":"jumper-fixture","definition":id,"definition_revision":1,
                "mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
        )
        .unwrap();
        s.apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":component,"x_nm":x_nm + 10_000_000,"y_nm":10_000_000,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    if accept {
        s.apply(INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    }
    s
}

fn findings(report: &Value) -> Vec<&Value> {
    report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == "jumper_nets").collect()
}

fn history(s: &Session) -> [Vec<Option<*const crate::Project>>; 2] {
    [&s.undo, &s.redo].map(|stack| stack.iter().map(|entry| entry.project().map(std::sync::Arc::as_ptr)).collect())
}

/// The shared command and background job name both nets and pads without editing anything,
/// on both configured and unconfigured boards and with or without accepted baseline history.
/// An internal jumper is not a copper contact in the physical-only short query.
#[test]
fn jumper_across_two_nets_is_one_finding_naming_both_nets_and_the_pads() {
    let footprint = two_pads("jumper-2", 5_000_000, true);
    for setup in [false, true] {
        for accept in [false, true] {
            let mut session = fixture(&footprint, &[["GND_A", "GND_B"]], setup, accept);
            let params = json!({"board": view(&session).target.board});
            let snapshot = session.snapshot().unwrap();
            let before = encode_documents(snapshot.clone()).unwrap();
            let revision = session.revision();
            let stacks = history(&session);
            let command = session.execute(CHECK_DESIGN, &params).unwrap();
            let report = &command["design_check"];
            let found = findings(report);
            assert_eq!(found.len(), 1, "setup={setup} accept={accept}: {found:#?}");
            let finding = found[0];
            let fp = view(&session).footprints().next().unwrap();
            assert_eq!(finding["items"], json!([format!("{}:1", fp.id), format!("{}:2", fp.id)]));
            assert_eq!(finding["at"], json!(fp.pads[0].center));
            let nets = finding["nets"].as_array().unwrap();
            let mut names: Vec<_> = nets.iter().map(|net| net["name"].as_str().unwrap()).collect();
            names.sort_unstable();
            assert_eq!(names, ["GND_A", "GND_B"]);
            assert!(nets.iter().all(|net| net["terminals"].as_array().unwrap().len() == 1), "{nets:?}");
            let message = finding["message"].as_str().unwrap();
            assert!(message.starts_with("Wire jumper group 1 joins intended nets ") && message.contains("GND_A") && message.contains("GND_B"));
            assert_eq!(report["counts"]["jumper_nets"], 1);
            assert_eq!(view(&session).copper_shorts().unwrap().total, 0);

            let mut job = session.design_check_job(&params).unwrap();
            assert!((0..1_000).any(|_| job.step(1)), "the two-pad check must finish");
            assert_eq!(json!(job.take_report().unwrap()), *report);
            assert!(std::sync::Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
            assert_eq!(session.revision(), revision);
            assert_eq!(history(&session), stacks);
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

            let mut reader = Session::with_scope(SessionScope::ReadOnly);
            reader.open_snapshot(snapshot.clone());
            let reader_revision = reader.revision();
            let reader_report = reader.execute(CHECK_DESIGN, &params).unwrap();
            assert_eq!(reader_report["design_check"], *report);
            assert!(std::sync::Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
            assert_eq!(reader.revision(), reader_revision);

            let reopened = decode_documents(&before).unwrap();
            let reopened_report = json!(reopened.board_view(view(&session).target).unwrap().check_design(Rules::default()));
            assert_eq!(reopened_report, *report);
        }
    }
}

/// Two uses of the same jumper group on different single nets must remain independent.
/// Two unlike nets on an ordinary ungrouped footprint, a jumper with one unwired pin, and a
/// jumper joining two separate copper islands of the same net also produce no jumper findings.
#[test]
fn distinct_placements_and_plain_pads_do_not_create_jumper_findings() {
    let jumper = fixture(&two_pads("jumper-2", 5_000_000, true), &[["GND_A", "GND_A"], ["GND_B", "GND_B"]], true, true);
    let plain = fixture(&two_pads("plain-5", 5_000_000, false), &[["GND_A", "GND_B"]], true, true);
    for mut session in [jumper, plain] {
        let report = session.execute(CHECK_DESIGN, &json!({})).unwrap();
        assert!(findings(&report["design_check"]).is_empty());
    }

    // One netted pin + one unwired schematic pin: only one intended net, both pre- and post-baseline.
    for accept in [false, true] {
        let mut session = fixture(&two_pads("jumper-2", 5_000_000, true), &[["GND_A", "GND_B"]], true, false);
        let label_id = session.project().unwrap().net_labels()[1].object_id();
        session.apply(net_labels::DELETE, &json!({"id":label_id,"expected_revision":session.revision()})).unwrap();
        if accept {
            session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
        }
        let report = session.execute(CHECK_DESIGN, &json!({})).unwrap();
        assert!(findings(&report["design_check"]).is_empty(), "accept={accept}: {report}");
    }

    // Two separate copper islands of GND_A joined only by R1's internal jumper: no unrouted,
    // no physical short, and no jumper-net finding.
    let mut islands = fixture(&two_pads("jumper-2", 5_000_000, true), &[["GND_A", "GND_A"]], true, false);
    let mut plain_fp = two_pads("plain-2", 2_000_000, false);
    plain_fp["library"] = json!("plain-fixture");
    let plain_manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":"plain-fixture","name":"Plain fixture","license":"MIT OR Apache-2.0"});
    let plain_docs = json!({"library.json":plain_manifest.to_string(),"footprints/plain-2.json":plain_fp.to_string()});
    islands.apply("library.load_source", &json!({"source":"plain-fixture","documents":plain_docs})).unwrap();
    for (index, (x_nm, other)) in [(1_usize, (20_000_000_i64, "OTHER_1")), (2, (40_000_000, "OTHER_2"))] {
        islands.apply(PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":islands.revision()})).unwrap();
        let symbol = &islands.project().unwrap().symbols[index];
        let (component, pins) = (symbol.component_id(), symbol.pins());
        for (name, pin) in ["GND_A", other].into_iter().zip(&pins) {
            islands
                .apply(net_labels::ADD, &json!({"name":name,"style":"global","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":islands.revision()}))
                .unwrap();
        }
        islands
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":component,"library":"plain-fixture","definition":"plain-2","definition_revision":1,
                    "mapping":{"1":"1","2":"2"},"expected_revision":islands.revision()}),
            )
            .unwrap();
        islands
            .apply(
                PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":component,"x_nm":x_nm + 10_000_000,"y_nm":10_000_000,"expected_revision":islands.revision()}),
            )
            .unwrap();
    }
    islands.apply(INITIALIZE_BASELINE, &json!({"expected_revision":islands.revision()})).unwrap();
    let board = view(&islands).target.board;
    let front = copper_layers(&islands)[0];
    let pads: Vec<_> = view(&islands).footprints().map(|fp| (fp.pads[0].center, fp.pads[1].center)).collect();
    for (from, to, y_offset) in [(pads[0].0, pads[1].0, 3_000_000), (pads[0].1, pads[2].0, -3_000_000)] {
        let points = [from, Point { x_nm: from.x_nm, y_nm: from.y_nm + y_offset }, Point { x_nm: to.x_nm, y_nm: from.y_nm + y_offset }, to];
        islands
            .apply(ADD_TRACKS, &json!({"board":board,"layer":front,"width_nm":250_000,"points":points,"expected_revision":islands.revision()}))
            .unwrap();
    }
    let report = view(&islands).check_design(Rules::default());
    assert_eq!(report.counts.get(&Kind::Unconnected), None, "{report:#?}");
    assert_eq!(report.counts.get(&Kind::Short), None, "{report:#?}");
    assert_eq!(report.counts.get(&Kind::JumperNets), None, "{report:#?}");
}

/// Equivalent reversed jumper pad arrays produce identical findings (`at`, `items`, `nets`),
/// rotated/back-side placements report transformed coordinates, and multi-pad pin mappings
/// deduplicate terminals while listing every pad of the jumper group.
#[test]
fn permuted_pad_order_multi_pad_groups_and_rotated_back_side_placements() {
    let forward = two_pads("jumper-fwd", 5_000_000, true);
    let mut reversed = two_pads("jumper-rev", 5_000_000, true);
    reversed["jumpers"] = json!([{"group":1,"pads":["2","1"]}]);
    let mut s_fwd = fixture(&forward, &[["GND_A", "GND_B"]], true, true);
    let mut s_rev = fixture(&reversed, &[["GND_A", "GND_B"]], true, true);
    let r_fwd = s_fwd.execute(CHECK_DESIGN, &json!({})).unwrap();
    let r_rev = s_rev.execute(CHECK_DESIGN, &json!({})).unwrap();
    assert_eq!(findings(&r_fwd["design_check"]), findings(&r_rev["design_check"]));

    // Flip and rotate placement onto the back side; `at` tracks the transformed pad 1 center.
    let fp_id = view(&s_fwd).footprints().next().unwrap().id;
    s_fwd
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":fp_id,"x_nm":12_000_000,"y_nm":8_000_000,"rotation":90,"side":"back","expected_revision":s_fwd.revision()}),
        )
        .unwrap();
    let moved_pad_1 = view(&s_fwd).footprints().next().unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
    let moved_report = s_fwd.execute(CHECK_DESIGN, &json!({})).unwrap();
    assert_eq!(findings(&moved_report["design_check"])[0]["at"], json!(moved_pad_1));

    // Six-pad footprint with two jumper groups:
    // - group 2 joins pads 3, 1, 2 (pin 1 -> pads 1 & 2 on GND_A, pin 2 -> pad 3 on GND_B) plus unconnected pad 5:
    //   one finding naming all four group pads in sorted order, deduplicated terminal per net, anchored at pad 1.
    // - group 3 joins pad 4 (GND_A) and unconnected pad 6: only one intended net, so no finding.
    let pad = |number: &str, x_nm: i64| {
        json!({"number":number,"center":{"x_nm":x_nm,"y_nm":0},"width_nm":600_000,"height_nm":600_000,
            "rotation":0,"shape":"rectangle","copper":"component_side"})
    };
    let multi = json!({
        "format":CURRENT_FORMAT,"library":"jumper-fixture","id":"jumper-multi","revision":1,
        "name":"jumper-multi","license":"MIT OR Apache-2.0",
        "source":{"kind":"original","reference":"test fixture","locator":"wire-jumper drc tests"},
        "pads":[
            pad("1", -2_500_000), pad("2", -1_000_000), pad("3", 1_000_000),
            pad("4", 2_500_000), pad("5", 4_000_000), pad("6", 5_500_000)
        ],"graphics":[],
        "jumpers":[{"group":2,"pads":["5","3","1","2"]},{"group":3,"pads":["4","6"]}]
    });
    let manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":"jumper-fixture","name":"Wire-jumper fixture","license":"MIT OR Apache-2.0"});
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(
        "library.load_source",
        &json!({"source":"jumper-fixture","documents":{"library.json":manifest.to_string(),"footprints/jumper-multi.json":multi.to_string()}}),
    )
    .unwrap();
    s.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = &s.project().unwrap().symbols[0];
    let (component, pins) = (symbol.component_id(), symbol.pins());
    for (name, pin) in ["GND_A", "GND_B"].into_iter().zip(&pins) {
        s.apply(net_labels::ADD, &json!({"name":name,"style":"global","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":s.revision()})).unwrap();
    }
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":"jumper-fixture","definition":"jumper-multi","definition_revision":1,
            "mapping":{"1":["1","2","4"],"2":"3"},"unconnected_pads":["5","6"],"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":10_000_000,"y_nm":10_000_000,"expected_revision":s.revision()})).unwrap();
    let report = s.execute(CHECK_DESIGN, &json!({})).unwrap();
    let found = findings(&report["design_check"]);
    assert_eq!(found.len(), 1, "{found:#?}");
    let fp = view(&s).footprints().next().unwrap();
    assert_eq!(found[0]["items"], json!([format!("{}:1", fp.id), format!("{}:2", fp.id), format!("{}:3", fp.id), format!("{}:5", fp.id)]));
    assert_eq!(found[0]["at"], json!(fp.pads[0].center));
    let nets = found[0]["nets"].as_array().unwrap();
    assert_eq!(nets.len(), 2);
    assert!(nets.iter().all(|net| net["terminals"].as_array().unwrap().len() == 1), "{nets:?}");
    assert!(found[0]["message"].as_str().unwrap().starts_with("Wire jumper group 2 joins intended nets "));
}

/// Unaccepted schematic edits do not alter accepted baseline jumper findings until Update PCB.
#[test]
fn unaccepted_schematic_edits_keep_accepted_baseline_jumper_intent() {
    let mut s = fixture(&two_pads("jumper-2", 5_000_000, true), &[["GND_A", "GND_A"]], true, true);
    assert!(findings(&s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"]).is_empty());

    // Change pin 2's net in the schematic without accepting the board update: baseline still wins.
    let label_id = s.project().unwrap().net_labels()[1].object_id();
    s.apply(net_labels::DELETE, &json!({"id":label_id,"expected_revision":s.revision()})).unwrap();
    let pin2 = s.project().unwrap().symbols[0].pins()[1];
    s.apply(net_labels::ADD, &json!({"name":"GND_B","style":"global","x_nm":pin2.x_nm,"y_nm":pin2.y_nm,"expected_revision":s.revision()})).unwrap();
    assert!(findings(&s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"]).is_empty());

    // After accepting Update PCB, the new cross-net conflict is reported.
    let board = view(&s).target.board;
    s.apply(PREVIEW_UPDATE, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let token = s.cached_board_update().unwrap().plan_token;
    s.apply(APPLY_UPDATE, &json!({"board":board,"plan_token":token,"expected_revision":s.revision()})).unwrap();
    let accepted = s.execute(CHECK_DESIGN, &json!({})).unwrap();
    assert_eq!(findings(&accepted["design_check"]).len(), 1);

    // Deleting the schematic symbol without accepting leaves the retained placement and its
    // accepted jumper finding intact; accepting the removal clears the finding.
    let symbol = s.project().unwrap().symbols[0].id();
    s.apply(DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":s.revision()})).unwrap();
    let retained = s.execute(CHECK_DESIGN, &json!({})).unwrap();
    assert_eq!(findings(&retained["design_check"]), findings(&accepted["design_check"]));
    s.apply(PREVIEW_UPDATE, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let token = s.cached_board_update().unwrap().plan_token;
    s.apply(APPLY_UPDATE, &json!({"board":board,"plan_token":token,"expected_revision":s.revision()})).unwrap();
    assert!(findings(&s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"]).is_empty());
}

/// Expand two real placements to a 1,024-pad jumpered definition (512 pads per net on the first,
/// all 1,024 on one net on the second) and assert the definition is indexed once, not per placement.
/// A board without jumpered footprints performs zero jumper-pad indexing.
#[test]
fn jumper_check_indexes_a_1024_pad_definition_once_across_placements() {
    let plain = fixture(&two_pads("plain-5", 5_000_000, false), &[["GND_A", "GND_B"]], true, true);
    JUMPER_PAD_INDEX_VISITS.set(0);
    assert_eq!(view(&plain).check_design(Rules::default()).counts.get(&Kind::JumperNets), None);
    assert_eq!(JUMPER_PAD_INDEX_VISITS.get(), 0);

    let mut s = fixture(&two_pads("jumper-2", 5_000_000, true), &[["GND_A", "GND_B"], ["GND_A", "GND_A"]], true, true);
    let mut project = (*s.snapshot().unwrap()).clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let key = board.footprints[0].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    let template = definition.pads[0].clone();
    definition.pads = (1..=1024)
        .map(|i| {
            let mut pad = template.clone();
            pad.number = i.to_string();
            pad.center = Point { x_nm: (i % 32) * 1_000_000, y_nm: (i / 32) * 1_000_000 };
            pad
        })
        .collect();
    let numbers: Vec<_> = definition.pads.iter().map(|pad| pad.number.clone()).collect();
    definition.jumpers[0].pads.clone_from(&numbers);
    definition.validate().unwrap();
    let mapping: BTreeMap<String, crate::library::parts::PadIds> =
        serde_json::from_value(json!({"1": &numbers[..512], "2": &numbers[512..]})).unwrap();
    for footprint in &mut board.footprints {
        footprint.mapping = Some(mapping.clone());
    }
    s.open_snapshot(std::sync::Arc::new(project));

    JUMPER_PAD_INDEX_VISITS.set(0);
    let report = view(&s).check_design(Rules::default());
    let found: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::JumperNets).collect();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].items.len(), 1024);
    assert_eq!(found[0].nets.len(), 2);
    assert_eq!(JUMPER_PAD_INDEX_VISITS.get(), 1024);
}
