use super::*;
use crate::{
    ADD_VIA, INITIALIZE_BOARD_SETUP, PREVIEW_BOARD_SETUP, SET_BOARD_SETUP,
    persistence::{decode_documents, encode_documents},
};

fn board() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
    s
}
fn setup(s: &Session) -> &BoardSetup {
    s.project().unwrap().board_setup().unwrap()
}
fn definitions(s: &Session) -> Value {
    let ids = order(setup(s).stackup());
    let make = |id, name, kind, a: usize, b: usize| json!({"id":Uuid::from_u128(id),"name":name,"kind":kind,"start":ids[a],"end":ids[b],"diameter_nm":600000,"drill_nm":300000});
    json!([make(1, "Thru", "through", 0, 3), make(2, "Blind 1:2", "blind", 0, 1), make(3, "Buried 2:3", "buried", 1, 2)])
}
fn run(s: &mut Session, mut p: Value) -> Result<Value, CommandError> {
    p["expected_revision"] = json!(s.revision());
    s.execute(SET_VIA_TYPES, &p)
}
fn process() -> Value {
    json!({"format":"pcbcraft-fabrication-profile/1","id":Uuid::from_u128(99),"revision":1,"name":"Original test process","version_date":"2026-12-01","provenance":{"document":"Test fabrication limits"},"units":{"length":"nm","ratio":"1"},"constraints":{}})
}
fn portable() -> Value {
    let mut p = process();
    p["via_types"] = json!([{"id":Uuid::from_u128(4),"name":"Front escape","kind":"blind","start":{"side":"mounting"},"end":{"side":"inner","index":1},"diameter_nm":450000,"drill_nm":200000,"requirements":"Confirm fill"}]);
    p
}
#[test]
fn named_constructions_round_trip_and_undo_without_touching_custom_vias() {
    let mut s = board();
    s.apply(ADD_VIA, &json!({"at":{"x_nm":3000000,"y_nm":2000000},"via_diameter_nm":740000,"via_drill_nm":340000,"expected_revision":s.revision()}))
        .unwrap();
    let layers = order(setup(&s).stackup());
    s.apply(
        ADD_VIA,
        &json!({"at":{"x_nm":9000000,"y_nm":2000000},"via_diameter_nm":710000,"via_drill_nm":320000,
        "span":{"start":layers[0],"end":layers[1]},"expected_revision":s.revision()}),
    )
    .unwrap();
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/99");
    let mut types = definitions(&s);
    let rev = s.revision();
    let preview = run(&mut s, json!({"via_types":types,"dry_run":true})).unwrap();
    assert_eq!(preview["added"], types);
    assert_eq!(rev, s.revision());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    run(&mut s, json!({"via_types":types})).unwrap();
    assert_eq!(s.revision(), rev + 1);
    assert!(s.apply(SET_VIA_TYPES, &json!({"via_types":[],"expected_revision":rev})).is_err());
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let copy = decode_documents(&saved).unwrap();
    assert_eq!(json!(copy.board_setup().unwrap().stackup().via_types), types);
    assert_eq!(encode_documents(copy).unwrap(), saved);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    types[0]["diameter_nm"] = json!(850000);
    assert_eq!(run(&mut s, json!({"via_types":types})).unwrap()["edited"][0]["after"], types[0]);
    assert_eq!(run(&mut s, json!({"import_profile":portable()})).unwrap()["removed"], types);
    run(&mut s, json!({"via_types":[]})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
}
#[test]
fn invalid_definitions_and_endpoint_removal_are_atomic() {
    let mut s = board();
    let types = definitions(&s);
    let rev = s.revision();
    let technical = setup(&s).layers().iter().find(|l| l.purpose != super::super::LayerPurpose::Copper).unwrap().id;
    for (field, value) in [
        ("start", json!(technical)),
        ("start", types[0]["end"].clone()),
        ("end", types[1]["start"].clone()),
        ("kind", json!("through")),
        ("name", json!(" thru ")),
        ("id", types[0]["id"].clone()),
        ("diameter_nm", json!(300000)),
        ("drill_nm", json!(0)),
    ] {
        let mut bad = types.clone();
        bad[1][field] = value;
        assert!(run(&mut s, json!({"via_types":bad})).is_err(), "{bad}");
        assert_eq!(s.revision(), rev);
    }
    run(&mut s, json!({"via_types":types})).unwrap();
    assert!(setup(&s).with_copper_count(2).is_err());
    let mut more = json!(setup(&s).with_copper_count(6).unwrap());
    more["stackup"].as_object_mut().unwrap().remove("via_types");
    s.apply(SET_BOARD_SETUP, &json!({"setup":more,"expected_revision":s.revision()})).unwrap();
    assert_eq!(json!(setup(&s).stackup().via_types), types);
}

#[test]
fn positional_stackups_cannot_clear_or_replace_named_constructions() {
    let mut s = board();
    let types = definitions(&s);
    run(&mut s, json!({"via_types":types})).unwrap();
    let revision = s.revision();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut proposed = json!(setup(&s));
    let stack = proposed["stackup"].take();
    let omitted = json!([stack["id"], stack["strata"]]);
    let replaced = json!([stack["id"], stack["strata"], [], [types[0]]]);
    for positional in [omitted, replaced] {
        proposed["stackup"] = positional;
        let params = json!({"setup":proposed,"expected_revision":revision});
        for command in [PREVIEW_BOARD_SETUP, SET_BOARD_SETUP] {
            let error = s.execute(command, &params).unwrap_err();
            assert!(error.to_string().contains("setup.stackup must be an object"), "{error}");
            assert_eq!(s.revision(), revision);
            assert_eq!(json!(setup(&s).stackup().via_types), types);
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
        }
    }
}

#[test]
fn portable_copy_rebinds_to_a_different_stack_and_keeps_active_limits() {
    let mut source = board();
    let types = definitions(&source);
    let review = run(&mut source, json!({"via_types":types,"dry_run":true})).unwrap();
    let mut p = process();
    p["via_types"] = review["portable_via_types"].clone();
    let encoded = profile(&p).unwrap().encode().unwrap();
    for layer in order(setup(&source).stackup()) {
        assert!(!std::str::from_utf8(&encoded).unwrap().contains(&layer.to_string()));
    }
    let mut dest = board();
    let six = setup(&dest).with_copper_count(6).unwrap();
    dest.apply(SET_BOARD_SETUP, &json!({"setup":six,"expected_revision":dest.revision()})).unwrap();
    let mut active = process();
    active["id"] = json!(Uuid::from_u128(100));
    active["constraints"] = json!({"holes":{"min_via_land_diameter_nm":700000}});
    let before = encode_documents(dest.snapshot().unwrap()).unwrap();
    let refusal = run(&mut dest, json!({"import_profile":p,"profile":active,"enforce":true})).unwrap_err();
    assert!(refusal.to_string().contains("700000"));
    assert_eq!(encode_documents(dest.snapshot().unwrap()).unwrap(), before);
    let reply = run(&mut dest, json!({"import_profile":p,"profile":active})).unwrap();
    assert_eq!(reply["review"]["conflicts"].as_array().unwrap().len(), 3);
    let ids = order(setup(&dest).stackup());
    assert_eq!(reply["via_types"][0]["end"], json!(ids[5]));
    assert_eq!(reply["via_types"][2]["start"], json!(ids[1]));
    assert_eq!(reply["via_types"][2]["end"], json!(ids[2]));
    assert_eq!(reply["portable_via_types"], p["via_types"]);
}

#[test]
fn portable_selectors_resolve_on_each_board_and_fail_closed() {
    let p = portable();
    let mut a = board();
    let mut b = board();
    for s in [&mut a, &mut b] {
        let reply = run(s, json!({"import_profile":p})).unwrap();
        assert_eq!(reply["via_types"][0]["end"], json!(order(setup(s).stackup())[1]));
    }
    assert_ne!(setup(&a).stackup().via_types[0].end, setup(&b).stackup().via_types[0].end);
    let mut roles = json!(setup(&a));
    for layer in roles["stackup"]["strata"].as_array_mut().unwrap().iter_mut().step_by(2) {
        layer["role"] = json!("signal");
    }
    a.apply(SET_BOARD_SETUP, &json!({"setup":roles,"expected_revision":a.revision()})).unwrap();
    let before = encode_documents(a.snapshot().unwrap()).unwrap();
    for (selector, reason) in
        [(json!({"role":"signal"}), "ambiguous"), (json!({"side":"inner","index":3}), "missing"), (json!({"side":"opposite"}), "incompatible")]
    {
        let mut bad = p.clone();
        bad["via_types"][0]["end"] = selector;
        let r = run(&mut a, json!({"import_profile":bad,"dry_run":true})).unwrap();
        assert_eq!(r["allowed"], false);
        assert!(r["review"]["errors"].to_string().contains(reason));
        for field in ["added", "edited", "removed", "via_types"] {
            assert_eq!(r[field], json!([]), "{r}");
        }
        assert!(run(&mut a, json!({"import_profile":bad})).is_err());
        assert_eq!(encode_documents(a.snapshot().unwrap()).unwrap(), before);
    }
}
#[test]
fn missing_state_reports_the_required_action() {
    let mut s = Session::default();
    assert!(run(&mut s, json!({"via_types":[]})).unwrap_err().to_string().contains("no project is open"));
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    assert!(run(&mut s, json!({"via_types":[]})).unwrap_err().to_string().contains("Initialize Board Setup first"));
}

#[test]
fn bad_mapping_does_not_make_comparison_blocking() {
    let mut s = board();
    let mut p = portable();
    let mut reversed = p["via_types"][0].clone();
    reversed["id"] = json!(Uuid::from_u128(5));
    reversed["name"] = json!("Reversed");
    reversed["start"] = json!({"side":"opposite"});
    p["via_types"].as_array_mut().unwrap().push(reversed);
    p["constraints"] = json!({"holes":{"min_via_land_diameter_nm":700000}});
    let preview = run(&mut s, json!({"import_profile":p,"dry_run":true})).unwrap();
    assert_eq!(preview["added"].as_array().unwrap().len(), 1);
    assert_eq!(preview["via_types"], preview["added"]);
    assert_eq!(preview["review"]["conflicts"].as_array().unwrap().len(), 1);
    for enforce in [false, true] {
        let err = run(&mut s, json!({"import_profile":p,"enforce":enforce})).unwrap_err().to_string();
        assert!(err.contains("Reversed"));
        assert_eq!(err.contains("700000"), enforce);
    }
}

#[test]
fn portable_records_require_keyed_selectors_and_exclude_board_definitions() {
    let decode = |p: &Value| FabricationProfile::decode(&serde_json::to_vec(p).unwrap());
    let mut p = portable();
    p["via_types"][0]["start"] = json!(["signal"]);
    assert!(decode(&p).is_err());
    p["via_types"][0]["start"] = json!({"role":"signal"});
    decode(&p).unwrap();
    let s = board();
    p["offered_stackups"] = json!([{"id":Uuid::from_u128(10),"name":"Four","setup":setup(&s)}]);
    p["offered_stackups"][0]["setup"]["stackup"]["via_types"] = definitions(&s);
    assert!(decode(&p).unwrap_err().contains("portable selectors"));
    p["offered_stackups"][0]["setup"]["stackup"]["via_types"] = json!([]);
    assert!(decode(&p).unwrap_err().contains("omitted when empty"));
    use super::super::profile::SetupProfile;
    let mut physical = json!(SetupProfile::new("Four".into(), setup(&s).clone(), Default::default()).unwrap());
    physical["setup"]["stackup"]["via_types"] = json!([]);
    assert!(SetupProfile::decode(&serde_json::to_vec(&physical).unwrap()).is_err());
}

#[test]
fn finished_hole_proves_tool_minima_at_or_above_the_limit() {
    let mut s = board();
    let types = definitions(&s);
    for (min, unresolved) in [(299999, 0), (300000, 0), (300001, 6)] {
        let mut p = process();
        p["constraints"] = json!({"holes":{"min_tool_drill_plated_nm":min},"via_capabilities":{
            "through":{"supported":true,"min_drill_nm":min,"min_land_diameter_nm":500000},
            "blind_buried":{"supported":true,"min_drill_nm":min,"min_land_diameter_nm":500000,
                "permitted_spans":[{"start_copper_index":1,"end_copper_index":2},{"start_copper_index":2,"end_copper_index":3}]}
        }});
        let reply = run(&mut s, json!({"via_types":types,"profile":p,"enforce":true})).unwrap();
        assert_eq!(reply["review"]["unverified"].as_array().unwrap().len(), unresolved);
        assert_eq!(reply["review"]["not_checked"].as_array().unwrap().len(), 6);
    }
}

#[test]
fn via_kind_requires_a_string_in_commands_boards_and_profiles() {
    let mut s = board();
    let types = definitions(&s);
    let mut p = process();
    let reply = run(&mut s, json!({"via_types":types})).unwrap();
    p["via_types"] = reply["portable_via_types"].clone();
    FabricationProfile::decode(&serde_json::to_vec(&p).unwrap()).unwrap();
    let mut docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = docs.keys().find(|k| k.ends_with("/board.json")).unwrap().clone();
    let mut saved: Value = serde_json::from_slice(&docs[&path]).unwrap();
    assert_eq!(saved["format"], "pcbcraft-board/103");
    decode_documents(&docs).unwrap();

    let tagged = [json!({"through":null}), json!({"blind":[]}), json!({"buried":null})];
    for (i, kind) in tagged.into_iter().enumerate() {
        let mut invalid = types.clone();
        invalid[i]["kind"] = kind.clone();
        assert!(run(&mut s, json!({"via_types":invalid})).is_err());
        saved["setup"]["stackup"]["via_types"] = invalid;
        docs.insert(path.clone(), serde_json::to_vec(&saved).unwrap());
        assert!(decode_documents(&docs).is_err());
        let mut invalid_profile = p.clone();
        invalid_profile["via_types"][i]["kind"] = kind;
        assert!(FabricationProfile::decode(&serde_json::to_vec(&invalid_profile).unwrap()).is_err());
    }
}

#[test]
fn named_types_require_their_own_board_header() {
    let mut s = board();
    let types = definitions(&s);
    let old = s.project().unwrap().board_write_format();
    run(&mut s, json!({"via_types":types})).unwrap();
    let mut docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = docs.keys().find(|k| k.ends_with("/board.json")).unwrap().clone();
    let saved: Value = serde_json::from_slice(&docs[&path]).unwrap();
    assert_eq!(saved["format"], "pcbcraft-board/103");
    for format in [old, "pcbcraft-board/101", "pcbcraft-board/102", "pcbcraft-board/103"] {
        for list in [Some(types.clone()), Some(json!([])), None] {
            let mut value = saved.clone();
            value["format"] = json!(format);
            let stack = value["setup"]["stackup"].as_object_mut().unwrap();
            stack.remove("via_types");
            if let Some(rows) = &list {
                stack.insert("via_types".into(), rows.clone());
            }
            docs.insert(path.clone(), serde_json::to_vec(&value).unwrap());
            let valid = if format == old {
                list.is_none()
            } else if format == "pcbcraft-board/103" {
                list.as_ref() == Some(&types)
            } else {
                false
            };
            assert_eq!(decode_documents(&docs).is_ok(), valid, "{format} {list:?}");
        }
    }
    run(&mut s, json!({"via_types":[]})).unwrap();
    assert_eq!(s.project().unwrap().board_write_format(), old);
}

#[test]
fn named_via_types_keep_the_pad_override_marker_across_a_reopen() {
    let mut s = board();
    let mut project = (*s.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut project.board).pad_override_format = true;
    s.open_snapshot(std::sync::Arc::new(project));
    let flagged = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&flagged);
    assert!(String::from_utf8_lossy(&flagged[&path]).contains("pcbcraft-board/60"));

    let types = definitions(&s);
    run(&mut s, json!({"via_types":types})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let saved_json: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(saved_json["format"], "pcbcraft-board/103");
    assert_eq!(saved_json["pad_override_format"], json!(true));

    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.board.pad_override_format);
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);

    let mut s = Session::default();
    s.open_snapshot(reopened);
    run(&mut s, json!({"via_types":[]})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), flagged);
}

#[test]
fn compare_enforce_and_unknown_are_distinct() {
    let mut s = board();
    let types = definitions(&s);
    let mut p = process();
    let unknown = run(&mut s, json!({"via_types":types,"profile":p,"enforce":true})).unwrap();
    assert_eq!(unknown["review"]["unverified"].as_array().unwrap().len(), 3);
    p["constraints"] = json!({"via_capabilities":{"through":{"supported":false},"blind_buried":{"supported":true,"permitted_spans":[{"start_copper_index":1,"end_copper_index":2}],"min_finished_hole_nm":200000,"min_land_diameter_nm":400000}}});
    let rev = s.revision();
    assert!(run(&mut s, json!({"via_types":types,"profile":p,"enforce":true})).unwrap_err().to_string().contains("permitted_spans"));
    assert_eq!(s.revision(), rev);
    let c = run(&mut s, json!({"via_types":types,"profile":p})).unwrap();
    assert_eq!(c["allowed"], true);
    assert_eq!(c["review"]["conflicts"].as_array().unwrap().len(), 2);
}

#[test]
fn microvia_only_spans_stay_unverified_without_hiding_explicit_conflicts() {
    let mut s = board();
    let ids = order(setup(&s).stackup());
    let blind_1_2 =
        json!([{"id":Uuid::from_u128(20),"name":"Blind 1:2","kind":"blind","start":ids[0],"end":ids[1],"diameter_nm":500000,"drill_nm":200000}]);
    let blind_2_3 = json!({"supported":true,"permitted_spans":[{"start_copper_index":2,"end_copper_index":3}],"min_finished_hole_nm":250000,"min_land_diameter_nm":600000});
    let micro_1_2 = json!({"supported":true,"permitted_spans":[{"start_copper_index":1,"end_copper_index":2}],"min_diameter_nm":100000,"min_land_diameter_nm":250000,"max_aspect_ratio":"1"});

    let mut mixed = process();
    mixed["constraints"] = json!({"via_capabilities":{"blind_buried":blind_2_3,"microvia":micro_1_2}});
    let compare = run(&mut s, json!({"via_types":blind_1_2,"profile":mixed,"dry_run":true})).unwrap();
    assert_eq!(compare["allowed"], true);
    assert_eq!(compare["review"]["conflicts"], json!([]));
    let unverified = compare["review"]["unverified"].as_array().unwrap();
    assert_eq!(unverified.len(), 1);
    assert!(unverified[0].as_str().unwrap().contains("microvias only"));
    let enforced = run(&mut s, json!({"via_types":blind_1_2,"profile":mixed,"enforce":true})).unwrap();
    assert_eq!(enforced["allowed"], true);
    assert_eq!(enforced["review"]["conflicts"], json!([]));
    assert_eq!(enforced["review"]["unverified"], compare["review"]["unverified"]);

    let mut unsupported_blind = process();
    unsupported_blind["constraints"] = json!({"via_capabilities":{"blind_buried":{"supported":false},"microvia":micro_1_2}});
    for enforce in [false, true] {
        let reply = run(&mut s, json!({"via_types":blind_1_2,"profile":unsupported_blind,"dry_run":true,"enforce":enforce})).unwrap();
        assert_eq!(reply["allowed"], true);
        assert_eq!(reply["review"]["conflicts"], json!([]));
        assert_eq!(reply["review"]["unverified"].as_array().unwrap().len(), 1);
    }

    let mut with_hole_conflict = mixed.clone();
    with_hole_conflict["constraints"]["holes"] = json!({"min_via_land_diameter_nm":600000});
    let compare_hole = run(&mut s, json!({"via_types":blind_1_2,"profile":with_hole_conflict,"dry_run":true})).unwrap();
    assert_eq!(compare_hole["allowed"], true);
    let hole_conflicts = compare_hole["review"]["conflicts"].as_array().unwrap();
    assert_eq!(hole_conflicts.len(), 1);
    assert!(hole_conflicts[0].as_str().unwrap().contains("600000"));
    assert_eq!(compare_hole["review"]["unverified"].as_array().unwrap().len(), 1);
    let rev = s.revision();
    let hole_err = run(&mut s, json!({"via_types":blind_1_2,"profile":with_hole_conflict,"enforce":true})).unwrap_err().to_string();
    assert!(hole_err.contains("600000") && !hole_err.contains("permitted_spans"), "{hole_err}");
    assert_eq!(s.revision(), rev);

    let with_companion = json!([
        blind_1_2[0],
        {"id":Uuid::from_u128(21),"name":"Buried 2:3","kind":"buried","start":ids[1],"end":ids[2],"diameter_nm":500000,"drill_nm":200000}
    ]);
    let compare_pair = run(&mut s, json!({"via_types":with_companion,"profile":mixed,"dry_run":true})).unwrap();
    let pair_conflicts = compare_pair["review"]["conflicts"].as_array().unwrap();
    assert_eq!(pair_conflicts.len(), 2);
    assert!(pair_conflicts.iter().all(|c| c.as_str().unwrap().contains("Buried 2:3")));
    assert_eq!(compare_pair["review"]["unverified"].as_array().unwrap().len(), 1);
    let pair_err = run(&mut s, json!({"via_types":with_companion,"profile":mixed,"enforce":true})).unwrap_err().to_string();
    assert!(pair_err.contains("Buried 2:3") && !pair_err.contains("permitted_spans"), "{pair_err}");
    assert_eq!(s.revision(), rev);

    let mut restricted = process();
    restricted["constraints"] = json!({"via_capabilities":{"blind_buried":blind_2_3,"microvia":{"supported":true,"permitted_spans":[{"start_copper_index":3,"end_copper_index":4}],"min_diameter_nm":100000,"min_land_diameter_nm":250000,"max_aspect_ratio":"1"}}});
    let compare_restricted = run(&mut s, json!({"via_types":blind_1_2,"profile":restricted,"dry_run":true})).unwrap();
    assert_eq!(compare_restricted["allowed"], true);
    assert_eq!(compare_restricted["review"]["unverified"], json!([]));
    assert!(compare_restricted["review"]["conflicts"].to_string().contains("permitted_spans"));
    let restricted_err = run(&mut s, json!({"via_types":blind_1_2,"profile":restricted,"enforce":true})).unwrap_err().to_string();
    assert!(restricted_err.contains("permitted_spans"), "{restricted_err}");
    assert_eq!(s.revision(), rev);

    let mut no_micro = process();
    no_micro["constraints"] = json!({"via_capabilities":{"blind_buried":{"supported":false}}});
    let compare_unsupported = run(&mut s, json!({"via_types":blind_1_2,"profile":no_micro,"dry_run":true})).unwrap();
    assert!(compare_unsupported["review"]["conflicts"].to_string().contains("not supported"));
    let unsupported_err = run(&mut s, json!({"via_types":blind_1_2,"profile":no_micro,"enforce":true})).unwrap_err().to_string();
    assert!(unsupported_err.contains("not supported"), "{unsupported_err}");
    assert_eq!(s.revision(), rev);
}

#[test]
fn named_via_types_coexist_with_outline_tied_plane_zones() {
    use crate::board::plane_zone::{APPLY_PLANE_ZONE, PREVIEW_PLANE_ZONE, PlaneZoneReview};
    use crate::board::setup::LayerPurpose;
    use crate::{ADD_DRAWING, CONNECT_PINS, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_RESISTOR};

    let mut s = board();
    for x in [2_000_000, 12_000_000] {
        s.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|sym| sym.id().to_owned()).collect();
    for (sym, x) in [(&symbols[0], 4_000_000), (&symbols[1], 14_000_000)] {
        s.apply(
            PLACE_FOOTPRINT,
            &json!({"symbol":sym,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":10_000_000,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(
        CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    let (board_id, outline, copper, net) = {
        let project = s.project().unwrap();
        let target = project.board_target().unwrap();
        let view = project.board_view(target).unwrap();
        let layers = view.layers();
        let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let copper = order(setup(&s).stackup())[0];
        let net = project.net_registry.records.iter().find(|r| matches!(r.state, crate::nets::State::Active {})).unwrap().id;
        (target.board, outline, copper, net)
    };
    let stock = json!([{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0},{"x_nm":20_000_000,"y_nm":20_000_000},{"x_nm":0,"y_nm":20_000_000}]);
    s.apply(ADD_DRAWING, &json!({"layer":outline,"points":stock,"closed":true,"expected_revision":s.revision()})).unwrap();
    let preview_args = json!({
        "board": board_id,
        "layer": copper,
        "net": net,
        "options": crate::board::zones::Options::default(),
        "pullback_nm": 500_000,
        "tie_to_outline": true,
        "expected_revision": s.revision(),
    });
    let review: PlaneZoneReview = serde_json::from_value(s.execute(PREVIEW_PLANE_ZONE, &preview_args).unwrap()).unwrap();
    let mut apply_args = preview_args;
    apply_args["acceptance"] = json!(review.acceptance);
    s.execute(APPLY_PLANE_ZONE, &apply_args).unwrap();
    let tied_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&tied_only);
    assert_eq!(serde_json::from_slice::<Value>(&tied_only[&path]).unwrap()["format"], "pcbcraft-board/101");

    let types = definitions(&s);
    run(&mut s, json!({"via_types":types})).unwrap();
    let both = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&both[&path]).unwrap()["format"], "pcbcraft-board/103");
    let reopened = decode_documents(&both).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), both);
    assert!(reopened.board.zones[0].outline_tie.is_some());
    assert_eq!(json!(reopened.board_setup().unwrap().stackup().via_types), types);

    // Format 103 must still validate stored outline ties against the Board Outline.
    let mut tampered = both.clone();
    let mut raw: Value = serde_json::from_slice(&tampered[&path]).unwrap();
    raw["zones"][0]["points"][0]["x_nm"] = json!(1_234_567);
    tampered.insert(path.clone(), serde_json::to_vec(&raw).unwrap());
    assert!(decode_documents(&tampered).unwrap_err().contains("outline_tie"));

    // Placed provenance outranks both features without relaxing the outline check.
    s.execute(ADD_VIA, &json!({"at":{"x_nm":8_000_000,"y_nm":3_000_000},"via_type_id":types[1]["id"],"expected_revision":s.revision()})).unwrap();
    let mut typed = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut raw: Value = serde_json::from_slice(&typed[&path]).unwrap();
    assert_eq!(raw["format"], "pcbcraft-board/104");
    assert_eq!(encode_documents(decode_documents(&typed).unwrap()).unwrap(), typed);
    raw["zones"][0]["points"][0]["x_nm"] = json!(1_234_567);
    typed.insert(path.clone(), serde_json::to_vec(&raw).unwrap());
    assert!(decode_documents(&typed).unwrap_err().contains("outline_tie"));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), both);

    // Clearing via types reverts to format 101 byte-for-byte.
    run(&mut s, json!({"via_types":[]})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), tied_only);
}

/// Named via types (format 103) and a non-default Update PCB removal limit (format 102) each save
/// and reopen alone, coexist together in format 103, refuse the default limit on decode, and
/// survive independently when the other is removed.
#[test]
fn named_via_types_coexist_with_non_default_removal_limit() {
    let mut s = board();
    let baseline = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&baseline);
    let types = definitions(&s);

    // 1. Named via types alone: save as format 103 (no removal_limit), reopen, and verify round-trip.
    run(&mut s, json!({"via_types":types})).unwrap();
    let types_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let raw_types_only: Value = serde_json::from_slice(&types_only[&path]).unwrap();
    assert_eq!(raw_types_only["format"], "pcbcraft-board/103");
    assert!(raw_types_only.get("removal_limit").is_none());
    let reopened_types = decode_documents(&types_only).unwrap();
    assert_eq!(reopened_types.board.removal_limit, None);
    assert_eq!(json!(reopened_types.board_setup().unwrap().stackup().via_types), types);
    assert_eq!(encode_documents(reopened_types).unwrap(), types_only);

    // Clear back to baseline before testing removal_limit alone.
    run(&mut s, json!({"via_types":[]})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), baseline);

    // 2. Non-default removal_limit alone: save as format 102, reopen, and verify round-trip.
    s.apply(crate::SET_REMOVAL_LIMIT, &json!({"limit":4,"expected_revision":s.revision()})).unwrap();
    let limit_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let raw_limit_only: Value = serde_json::from_slice(&limit_only[&path]).unwrap();
    assert_eq!(raw_limit_only["format"], "pcbcraft-board/102");
    assert_eq!(raw_limit_only["removal_limit"], 4);
    assert!(raw_limit_only["setup"]["stackup"].get("via_types").is_none());
    let reopened_limit = decode_documents(&limit_only).unwrap();
    assert_eq!(reopened_limit.board.removal_limit, Some(4));
    assert!(reopened_limit.board_setup().unwrap().stackup().via_types.is_empty());
    assert_eq!(encode_documents(reopened_limit).unwrap(), limit_only);

    // 3. Both features together: save as format 103 with both present, reopen, and verify round-trip.
    run(&mut s, json!({"via_types":types})).unwrap();
    let both = encode_documents(s.snapshot().unwrap()).unwrap();
    let raw_both: Value = serde_json::from_slice(&both[&path]).unwrap();
    assert_eq!(raw_both["format"], "pcbcraft-board/103");
    assert_eq!(raw_both["removal_limit"], 4);
    let reopened = decode_documents(&both).unwrap();
    assert_eq!(reopened.board.removal_limit, Some(4));
    assert_eq!(json!(reopened.board_setup().unwrap().stackup().via_types), types);
    assert_eq!(encode_documents(reopened.clone()).unwrap(), both);

    // A placed type reference moves the board to format 104, which keeps the limit and still refuses its default.
    s.execute(ADD_VIA, &json!({"at":{"x_nm":8_000_000,"y_nm":3_000_000},"via_type_id":types[1]["id"],"expected_revision":s.revision()})).unwrap();
    let mut typed = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut raw: Value = serde_json::from_slice(&typed[&path]).unwrap();
    assert_eq!((&raw["format"], &raw["removal_limit"]), (&json!("pcbcraft-board/104"), &json!(4)));
    assert_eq!(encode_documents(decode_documents(&typed).unwrap()).unwrap(), typed);
    raw["removal_limit"] = json!(crate::board::update::DEFAULT_REMOVAL_LIMIT);
    typed.insert(path.clone(), serde_json::to_vec(&raw).unwrap());
    assert!(decode_documents(&typed).unwrap_err().contains("removal_limit"));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), both);

    // Format 103 still refuses an explicitly stored default removal_limit.
    let mut default_limit = both.clone();
    let mut raw: Value = serde_json::from_slice(&default_limit[&path]).unwrap();
    raw["removal_limit"] = json!(crate::board::update::DEFAULT_REMOVAL_LIMIT);
    default_limit.insert(path.clone(), serde_json::to_vec(&raw).unwrap());
    assert!(decode_documents(&default_limit).unwrap_err().contains("removal_limit"));

    // 4a. Remove via types while keeping removal_limit: reverts byte-for-byte to format 102 and reopens.
    let mut remove_types = Session::default();
    remove_types.open_snapshot(reopened.clone());
    run(&mut remove_types, json!({"via_types":[]})).unwrap();
    let after_types_removed = encode_documents(remove_types.snapshot().unwrap()).unwrap();
    assert_eq!(after_types_removed, limit_only);
    let reopened_after_types_removed = decode_documents(&after_types_removed).unwrap();
    assert_eq!(reopened_after_types_removed.board.removal_limit, Some(4));
    assert!(reopened_after_types_removed.board_setup().unwrap().stackup().via_types.is_empty());

    // Restoring the default removal limit returns to the original baseline bytes.
    remove_types
        .apply(crate::SET_REMOVAL_LIMIT, &json!({"limit":crate::board::update::DEFAULT_REMOVAL_LIMIT,"expected_revision":remove_types.revision()}))
        .unwrap();
    assert_eq!(encode_documents(remove_types.snapshot().unwrap()).unwrap(), baseline);

    // 4b. Remove removal_limit while keeping via types: reverts byte-for-byte to format 103 without removal_limit and reopens.
    let mut remove_limit = Session::default();
    remove_limit.open_snapshot(reopened);
    remove_limit
        .apply(crate::SET_REMOVAL_LIMIT, &json!({"limit":crate::board::update::DEFAULT_REMOVAL_LIMIT,"expected_revision":remove_limit.revision()}))
        .unwrap();
    let after_limit_removed = encode_documents(remove_limit.snapshot().unwrap()).unwrap();
    assert_eq!(after_limit_removed, types_only);
    let reopened_after_limit_removed = decode_documents(&after_limit_removed).unwrap();
    assert_eq!(reopened_after_limit_removed.board.removal_limit, None);
    assert_eq!(json!(reopened_after_limit_removed.board_setup().unwrap().stackup().via_types), types);

    // Clearing via types afterward also returns to the original baseline bytes.
    run(&mut remove_limit, json!({"via_types":[]})).unwrap();
    assert_eq!(encode_documents(remove_limit.snapshot().unwrap()).unwrap(), baseline);
}

#[test]
fn omitted_limits_and_unproven_aspect_ratios_never_become_conflicts() {
    let mut s = board();
    let mut thick = json!(setup(&s));
    thick["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    s.apply(SET_BOARD_SETUP, &json!({"setup":thick,"expected_revision":s.revision()})).unwrap();
    let types = definitions(&s);
    let spans = json!([{"start_copper_index":1,"end_copper_index":2},{"start_copper_index":2,"end_copper_index":3}]);
    let mut p = process();
    p["constraints"] = json!({"via_capabilities":{"through":{"supported":true},
        "blind_buried":{"supported":true,"permitted_spans":spans,"min_finished_hole_nm":200000,"min_land_diameter_nm":400000}}});
    let review = run(&mut s, json!({"via_types":types,"profile":p,"dry_run":true,"enforce":true})).unwrap()["review"].clone();
    assert_eq!(review["conflicts"], json!([]));
    assert_eq!(review["unverified"], json!([]));
    let rows: Vec<_> = review["not_checked"].as_array().unwrap().iter().map(|row| row.as_str().unwrap()).collect();
    assert_eq!(rows.iter().filter(|row| row.contains("holes.min_annular_ring_nm")).count(), 3);
    let through = rows.iter().find(|row| row.contains("through via capability")).unwrap();
    for limit in ["min_finished_hole_nm", "min_land_diameter_nm", "min_annular_ring_nm", "min_drill_nm", "max_aspect_ratio"] {
        assert!(through.contains(limit), "{through}");
    }
    let blind: Vec<_> = rows.iter().filter(|row| row.contains("blind_buried via capability")).collect();
    assert_eq!(blind.len(), 2);
    assert!(blind.iter().all(|row| row.contains("min_drill_nm") && !row.contains("min_finished_hole_nm")));

    // 1.6 mm through a 0.3 mm finished hole is 5.33:1.
    for (limit, unresolved) in [("6", 2), ("5", 3)] {
        p["constraints"]["via_capabilities"]["through"]["max_aspect_ratio"] = json!(limit);
        p["constraints"]["via_capabilities"]["blind_buried"]["max_aspect_ratio"] = json!("0.1");
        let review = run(&mut s, json!({"via_types":types,"profile":p,"dry_run":true,"enforce":true})).unwrap()["review"].clone();
        assert_eq!(review["conflicts"], json!([]));
        assert_eq!(review["unverified"].as_array().unwrap().len(), unresolved, "{review}");
    }
}

#[test]
fn portable_selectors_reject_unknown_or_conflicting_keys() {
    let decode = |p: &Value| FabricationProfile::decode(&serde_json::to_vec(p).unwrap());
    for bad in [json!({"side": "opposite", "index": 2}), json!({"side": "mounting", "role": "plane"})] {
        let mut p = portable();
        p["via_types"][0]["start"] = bad;
        assert!(decode(&p).is_err());
    }
}

#[test]
fn reordering_identical_via_types_is_a_noop_preserving_saved_order() {
    let mut s = board();
    let types = definitions(&s);
    run(&mut s, json!({"via_types": types})).unwrap();
    let rev = s.revision();
    let mut reordered = types.as_array().unwrap().clone();
    reordered.reverse();

    let preview = run(&mut s, json!({"via_types": reordered, "dry_run": true})).unwrap();
    assert_eq!(preview["added"], json!([]));
    assert_eq!(preview["edited"], json!([]));
    assert_eq!(preview["removed"], json!([]));
    assert_eq!(preview["via_types"], types);

    let applied = run(&mut s, json!({"via_types": reordered})).unwrap();
    assert_eq!(s.revision(), rev);
    assert_eq!(applied["via_types"], types);
    assert_eq!(json!(setup(&s).stackup().via_types), types);
}

#[test]
fn via_types_change_without_disturbing_a_teardrop_board() {
    let (mut s, _) = crate::board::teardrop::tests::regeneration::checked_site();
    let ids = order(setup(&s).stackup());
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    let physical = |s: &Session| {
        let board = &s.project().unwrap().board;
        json!([board.vias, board.tracks, board.teardrops])
    };
    let copper = physical(&s);
    let mut types =
        json!([{"id":Uuid::from_u128(1),"name":"Thru","kind":"through","start":ids[0],"end":ids[1],"diameter_nm":600000,"drill_nm":300000}]);
    let preview = run(&mut s, json!({"via_types":types,"dry_run":true})).unwrap();
    assert_eq!(preview["added"], types);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    assert_eq!(run(&mut s, json!({"via_types":types})).unwrap()["added"], preview["added"]);
    types[0]["name"] = json!("Through main");
    run(&mut s, json!({"via_types":types})).unwrap();
    assert_eq!(json!(setup(&s).stackup().via_types), types);
    assert_eq!(physical(&s), copper);
    run(&mut s, json!({"via_types":[]})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(json!(setup(&s).stackup().via_types), types);
    assert_eq!(physical(&s), copper);
}

/// Detaching placed vias from a removed type changes no copper, so stored teardrops do not block it.
#[test]
fn removing_a_used_via_type_detaches_without_disturbing_a_teardrop_board() {
    let (mut s, intent) = crate::board::teardrop::tests::regeneration::checked_site();
    let ids = order(setup(&s).stackup());
    let via = |s: &Session| s.project().unwrap().board.vias.iter().find(|via| via.id == intent.via).unwrap().clone();
    let copper = |s: &Session| {
        let board = &s.project().unwrap().board;
        json!([board.tracks, board.teardrops])
    };
    let custom = via(&s);
    let (untyped, original_copper) = (encode_documents(s.snapshot().unwrap()).unwrap(), copper(&s));
    let type_id = Uuid::from_u128(1);
    let types = json!([{"id":type_id,"name":"Thru","kind":"through","start":ids[0],"end":ids[ids.len() - 1],
        "diameter_nm":custom.diameter_nm,"drill_nm":custom.drill_nm}]);
    run(&mut s, json!({"via_types":types})).unwrap();
    s.execute(crate::APPLY_VIA_TYPE, &json!({"vias":[intent.via],"via_type_id":type_id,"expected_revision":s.revision()})).unwrap();
    let typed_via = via(&s);
    assert_eq!(typed_via, crate::board::track::Via { via_type_id: Some(type_id), ..custom.clone() });
    assert_eq!(copper(&s), original_copper);

    let (typed, revision) = (encode_documents(s.snapshot().unwrap()).unwrap(), s.revision());
    let preview = run(&mut s, json!({"via_types":[],"detach_in_use":true,"dry_run":true})).unwrap();
    assert_eq!(preview["allowed"], true);
    assert_eq!(preview["affected_vias"][0]["detached"], true);
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), typed);

    let applied = run(&mut s, json!({"via_types":[],"detach_in_use":true})).unwrap();
    assert_eq!(applied["affected_vias"], preview["affected_vias"]);
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(via(&s), custom);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), untyped);

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(via(&s), typed_via);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), typed);

    // Clearing a type does not hide a geometry change on the same via from the teardrop guard.
    let mut resized = (*s.snapshot().unwrap()).clone();
    let changed = std::sync::Arc::make_mut(&mut resized.board).vias.iter_mut().find(|via| via.id == intent.via).unwrap();
    changed.via_type_id = None;
    changed.diameter_nm += 10_000;
    let refused = s.prepare_change(resized).err().unwrap();
    assert!(matches!(&refused, CommandError::Unavailable(text) if text == crate::board::teardrop::UNSUPPORTED), "{refused:?}");
}
