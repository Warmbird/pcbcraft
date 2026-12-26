//! Original 32 × 32 array, 1 mm pitch, 0.5 mm lands on six copper layers.
use super::*;
use crate::{
    ESCAPE_PADS, SET_BOARD_SETUP, SET_VIA_TYPES,
    board::{drc::Rules, track::tests::view},
};
use uuid::Uuid;

fn fixture_on_six() -> (Session, Json, Vec<Uuid>) {
    let mut session = escape_bga_on(footprint(1024, 0), 6);
    let layers: Vec<_> = view(&session).setup().unwrap().copper_stack().map(|c| c.layer).collect();
    let (blind, buried) = (Uuid::from_u128(101), Uuid::from_u128(102));
    apply(
        &mut session,
        SET_VIA_TYPES,
        json!({"via_types":[
            {"id":blind,"name":"Outer dogbone","kind":"blind","start":layers[0],"end":layers[1],"diameter_nm":400000,"drill_nm":200000},
            {"id":buried,"name":"Inner link","kind":"buried","start":layers[1],"end":layers[2],"diameter_nm":600000,"drill_nm":300000}
        ]}),
    );
    let fp = view(&session).footprints().next().unwrap().id;
    let params = json!({"board":session.project().unwrap().board_target().unwrap().board,"expected_revision":session.revision(),
        "pads":[{"footprint":fp,"pad":"B16"}],"pattern":"staggered","via_type_ids":[blind,buried]});
    (session, params, layers)
}

fn profile() -> Json {
    json!({"format":"pcbcraft-fabrication-profile/1","id":Uuid::from_u128(109),"revision":1,"name":"Six-layer test process",
        "version_date":"2026-12-19","provenance":{"document":"Synthetic test constraints"},"units":{"length":"nm","ratio":"1"},
        "constraints":{"via_capabilities":{"blind_buried":{"supported":true,"staggered":"allowed","stacked":"prohibited",
            "min_finished_hole_nm":200000,"min_land_diameter_nm":400000,
            "permitted_spans":[{"start_copper_index":1,"end_copper_index":2},{"start_copper_index":2,"end_copper_index":3}]}}}})
}

fn check_chain(s: &Session, row: &Json, first_layers: &[Uuid], second_layers: &[Uuid]) {
    let project = s.project().unwrap();
    let fp = row["pad"]["footprint"].as_str().unwrap();
    let pad = crate::board::Pad::parse(fp, "B16").unwrap();
    assert_eq!(project.board.component_pin_for(pad), Some((project.symbols[0].component, "B16")));
    let query = s.clearance_query(project.board_target().unwrap(), 200_000).unwrap();
    let source = query.objects().iter().find(|item| item.name == format!("{fp}:B16")).unwrap();
    assert_eq!(source.intended_nets.len(), 1);
    for key in ["track_ids", "via_ids"] {
        for id in row[key].as_array().unwrap() {
            let item = query.objects().iter().find(|item| item.name == id.as_str().unwrap()).unwrap();
            assert_eq!(item.island, source.island);
            assert_eq!(item.intended_nets, source.intended_nets);
        }
    }
    let board = view(s);
    assert_eq!((board.vias().len(), board.tracks().len()), (2, 3));
    for (i, expected) in [first_layers, second_layers].into_iter().enumerate() {
        let via = board.vias().iter().find(|v| json!(v.id) == row["via_ids"][i]).unwrap();
        assert_eq!(via.span_layers().unwrap(), expected);
        assert_eq!(via.via_type_id, Some(Uuid::from_u128(101 + i as u128)));
        let resolved = board.resolved_via_construction(via).unwrap();
        assert!(resolved.matches_type);
        assert_eq!(resolved.layers, expected);
        assert_eq!((via.diameter_nm, via.drill_nm), [(400_000, 200_000), (600_000, 300_000)][i]);
        assert_eq!(json!(via.at), row["tracks"][i]["end"]);
        assert_eq!(json!(via.at), row["tracks"][i + 1]["start"]);
    }
    let drc = board.check_design(Rules::default());
    assert_eq!(drc.total, 0, "{:?}", drc.counts);
}

#[test]
fn named_escape_reaches_l3_and_keeps_real_spans_and_connectivity_across_stack_changes() {
    let (mut session, mut params, layers) = fixture_on_six();
    params["profile"] = profile();
    params["enforce"] = json!(true);
    params["dry_run"] = json!(true);
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let preview = session.execute(ESCAPE_PADS, &params).unwrap();
    assert_eq!(preview["escape"]["refused"], json!([]), "{preview}");
    assert_eq!(preview["escape"]["review"]["conflicts"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    let proposal = &preview["escape"]["escaped"][0];
    assert!(proposal.get("via_ids").is_none());
    params["dry_run"] = json!(false);
    let result = session.execute(ESCAPE_PADS, &params).unwrap();
    let row = &result["escape"]["escaped"][0];
    assert_eq!(row["exit_layer"], json!(layers[2]));
    assert_eq!(row["net"], "INNER");
    assert_eq!(row["tracks"], proposal["tracks"]);
    assert_eq!(row["vias"], proposal["vias"]);
    assert_ne!(row["vias"][0]["at"], row["vias"][1]["at"]);
    assert_eq!(row["tracks"][1]["layer"], json!(layers[1]));
    check_chain(&session, row, &layers[..2], &layers[1..3]);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    session.apply("edit.redo", &Json::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    session.open_snapshot(decode_documents(&saved).unwrap());
    check_chain(&session, row, &layers[..2], &layers[1..3]);
    // Move two unused inner layers inside the blind span without changing any UUID.
    let mut setup = json!(view(&session).setup().unwrap());
    setup["stackup"]["strata"].as_array_mut().unwrap()[2..10].rotate_right(4);
    apply(&mut session, SET_BOARD_SETUP, json!({"setup":setup,"resolve_existing_footprints":true}));
    check_chain(&session, row, &[layers[0], layers[3], layers[4], layers[1]], &layers[1..3]);
    params["expected_revision"] = json!(session.revision());
    let err = session.execute(ESCAPE_PADS, &params).unwrap_err().to_string();
    assert!(err.contains("span 1:4") && err.contains("span 4:5"), "{err}");
}

#[test]
fn named_escape_profiles_and_mapping_refuse_only_enforced_conflicts_or_invalid_routes() {
    let (s, base, _) = fixture_on_six();
    let mut links = Vec::new();
    for pattern in ["stepped", "staggered"] {
        let mut session = Session::default();
        session.open_snapshot(s.snapshot().unwrap());
        let mut params = base.clone();
        params["pattern"] = json!(pattern);
        params["expected_revision"] = json!(session.revision());
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut blocked = profile();
        let caps = &mut blocked["constraints"]["via_capabilities"]["blind_buried"];
        caps["staggered"] = json!("prohibited");
        caps["permitted_spans"].as_array_mut().unwrap().pop();
        let mut rejected = params.clone();
        rejected["profile"] = blocked.clone();
        rejected["enforce"] = json!(true);
        let err = session.execute(ESCAPE_PADS, &rejected).unwrap_err().to_string();
        assert!(err.contains("staggered") && err.contains("prohibited") && err.contains("Inner link") && err.contains("span 2:3"), "{err}");
        rejected["via_type_ids"][1] = json!(Uuid::from_u128(405));
        assert!(session.execute(ESCAPE_PADS, &rejected).unwrap_err().to_string().contains("no via type mapping"));
        rejected["via_type_ids"] = json!([base["via_type_ids"][1], base["via_type_ids"][0]]);
        assert!(session.execute(ESCAPE_PADS, &rejected).unwrap_err().to_string().contains("surface"));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
        for mode in ["none", "unspecified", "compare", "enforce"] {
            let mut request = params.clone();
            match mode {
                "none" => {}
                "unspecified" => {
                    request["profile"] = profile();
                    request["profile"]["constraints"] = json!({});
                    request["enforce"] = json!(true);
                }
                "compare" => request["profile"] = blocked.clone(),
                _ => {
                    request["profile"] = profile();
                    request["enforce"] = json!(true);
                }
            }
            request["expected_revision"] = json!(session.revision());
            let result = session.execute(ESCAPE_PADS, &request).unwrap();
            let escape = &result["escape"];
            assert_eq!(escape["applied"], true, "{result}");
            let review = &escape["review"];
            assert_eq!(review["conflicts"].as_array().unwrap().len(), if mode == "compare" { 2 } else { 0 });
            assert_eq!(review["unverified"].as_array().unwrap().len(), if mode == "unspecified" { 3 } else { 0 });
            if mode == "none" {
                links.push(escape["escaped"][0]["tracks"][1].clone());
            }
            session.apply("edit.undo", &Json::Null).unwrap();
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
        }
    }
    assert_ne!(links[0]["start"], links[0]["end"]);
    assert_eq!(links[0]["start"], links[1]["start"]);
    assert_ne!(links[0]["end"], links[1]["end"]);
}

#[test]
fn named_escape_respects_drill_spacing_and_rejects_stale_or_cancelled_work() {
    let (mut s, mut params, _) = fixture_on_six();
    let rules = view(&s).effective_rules().values;
    apply(&mut s, crate::board::rules::SET_RULES, json!({"board":params["board"],"rules":rules,"hole_spacing":{"hole_to_hole_nm":900000}}));
    params["expected_revision"] = json!(s.revision());
    params["dry_run"] = json!(true);
    let reply = s.execute(ESCAPE_PADS, &params).unwrap();
    let vias = &reply["escape"]["escaped"][0]["vias"];
    let delta = |axis: &str| (vias[1]["at"][axis].as_i64().unwrap() - vias[0]["at"][axis].as_i64().unwrap()) as f64;
    assert!(delta("x_nm").hypot(delta("y_nm")) >= 900_000. + 100_000. + 150_000.);
    params["dry_run"] = json!(false);
    for cancel in [true, false] {
        let mut job = s.prepare_copper_edit(ESCAPE_PADS, &params).unwrap();
        while job.progress().stage != "Planning signal escapes" || job.progress().completed == 0 {
            assert!(!job.step(1));
        }
        if cancel {
            job.cancellation().store(true, std::sync::atomic::Ordering::Release);
            assert!(job.step(1));
            assert!(job.take_result().unwrap().is_none());
        } else {
            apply(&mut s, SET_VIA_TYPES, json!({"via_types":[]}));
            while !job.step(64) {}
            let candidate = job.take_result().unwrap().unwrap();
            assert!(s.commit_copper_edit_with_report(candidate).unwrap_err().to_string().contains("stale"));
        }
        assert!(view(&s).vias().is_empty() && view(&s).tracks().is_empty());
    }
}

#[test]
fn named_escape_checks_the_last_layer_and_discards_earlier_picks_on_refusal() {
    let (mut s, mut params, layers) = fixture_on_six();
    let fp = params["pads"][0]["footprint"].clone();
    params["pads"] = json!([{"footprint":fp,"pad":"B16"},{"footprint":fp,"pad":"A20"}]);
    // The second pick can leave the array in several directions. Cover its exit
    // layer only, leaving the surface and the first link unobstructed.
    for layer in [layers[5], layers[2]] {
        apply(
            &mut s,
            crate::ADD_TRACKS,
            json!({"layer":layer,"points":[{"x_nm":3500000,"y_nm":-17000000},{"x_nm":3500000,"y_nm":-14000000}],"width_nm":4400000}),
        );
        params["expected_revision"] = json!(s.revision());
        params["dry_run"] = json!(layer == layers[5]);
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let reply = s.execute(ESCAPE_PADS, &params).unwrap();
        let report = &reply["escape"];
        assert_eq!(report["applied"], false, "{reply}");
        if layer == layers[5] {
            assert_eq!(report["escaped"].as_array().unwrap().len(), 2, "{reply}");
        } else {
            assert_eq!(report["escaped"].as_array().unwrap().len(), 1, "{reply}");
            assert_eq!(report["refused"][0]["pad"], params["pads"][1]);
            assert!(report["refused"][0]["blocked"]["rule"].is_string());
        }
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}
