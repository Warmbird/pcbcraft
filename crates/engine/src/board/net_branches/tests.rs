//! Public command and native storage regressions.
use super::{APPLY, CREATE, INSPECT, REMOVE, UPDATE};
use crate::{
    CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, Session,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        update::INITIALIZE_BASELINE,
    },
    persistence::{Documents, DocumentsEncoder, decode_documents, decode_packed, encode_documents, encode_packed, test_board_path},
    project_merge,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// Use the same revision envelope for every authoring command.
fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap()
}

/// Two independent, registered two-pad nets. Build the candidate records from uncovered pads,
/// without assuming placement IDs or registry ordering.
pub(crate) fn fixture() -> (Session, Vec<Value>) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    for i in 0..4 {
        run(&mut s, PLACE_RESISTOR, json!({"x_nm":i*10_000_000,"y_nm":0}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let def = crate::board::definition::basic_components("resistor-0402").unwrap();
    for (i, (_, component)) in symbols.iter().enumerate() {
        let part = format!("component-{component}");
        run(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({"component":part,"library":def.library,"definition":def.id,"definition_revision":def.revision,"mapping":{"1":"1","2":"2"}}),
        );
        run(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":i*8_000_000,"y_nm":2_000_000}));
    }
    for pair in symbols.as_chunks::<2>().0 {
        run(&mut s, CONNECT_PINS, json!({"from":{"symbol":pair[0].0,"terminal":"2"},"to":{"symbol":pair[1].0,"terminal":"1"}}));
    }
    let pin = crate::Terminal::parse(&json!({"symbol":symbols[0].0,"terminal":"2"})).unwrap();
    let at = s.project().unwrap().terminal_position(pin).unwrap();
    run(&mut s, crate::net_labels::ADD, json!({"name":"SUPPLY","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    run(&mut s, INITIALIZE_BASELINE, json!({}));
    let info = s.execute(INSPECT, &json!({"include_uncovered_pads":true})).unwrap();
    let mut by_net = BTreeMap::<String, Vec<Value>>::new();
    for pad in info["uncovered_pads"].as_array().unwrap() {
        by_net.entry(pad["actual_net"].as_str().unwrap().to_string()).or_default().push(json!({"footprint":pad["footprint"],"pad":pad["pad"]}));
    }
    let branches: Vec<_> = by_net
        .into_iter()
        .filter(|(_, pads)| pads.len() == 2)
        .map(|(net, pads)| json!({"net":net,"name":"Supply","pads":pads,"current_a":"2.5"}))
        .collect();
    assert_eq!(branches.len(), 2, "{info}");
    (s, branches)
}

fn save(s: &Session) -> Documents {
    encode_documents(s.snapshot().unwrap()).unwrap()
}

/// Exercise actual Update PCB preview and acceptance, not an edited snapshot.
fn accept(s: &mut Session) {
    let plan = run(s, crate::PREVIEW_UPDATE, json!({}));
    run(s, crate::APPLY_UPDATE, json!({"plan_token":plan["board_update_preview"]["plan_token"]}));
}

/// Read the one branch and make sure inspection never writes back its diagnostics.
fn only(s: &mut Session) -> Value {
    let before = s.snapshot().unwrap();
    let rows = s.execute(INSPECT, &json!({})).unwrap()["net_branches"].clone();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(rows.as_array().unwrap().len(), 1);
    rows[0].clone()
}

#[test]
fn assigned_class_constrains_width_and_annular_feasibility() {
    let (mut s, rows) = fixture();
    run(&mut s, crate::net_classes::CREATE, json!({"name":"Power","rules":{"min_track_width_nm":400000,"min_annular_ring_nm":200000}}));
    let p = s.project().unwrap();
    let class = p.net_classes().definitions[0].id;
    let target = json!({"kind":"persistent","project":p.id(),"scope":p.net_scope(),"net":rows[0]["net"]});
    run(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    let mut args = rows[0].clone();
    args["expected_revision"] = json!(s.revision());
    args["preferred_width_nm"] = json!(399999);
    assert_eq!(s.execute(CREATE, &args).unwrap_err().details()["reason"], "invalid_width");
    args["preferred_width_nm"] = json!(400000);
    args["min_via_diameter_nm"] = json!(600000);
    args["min_via_drill_nm"] = json!(300000);
    assert_eq!(s.execute(CREATE, &args).unwrap_err().details()["reason"], "annular_ring");
    args["min_via_diameter_nm"] = json!(700000);
    s.execute(CREATE, &args).unwrap();
}

#[test]
fn two_lands_of_one_terminal_have_distinct_addresses() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    run(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let part = &s.project().unwrap().symbols[0];
    let component = format!("component-{}", part.component);
    let pin = crate::Terminal::parse(&json!({"symbol":part.id(),"terminal":"1"})).unwrap();
    let at = s.project().unwrap().terminal_position(pin).unwrap();
    run(&mut s, crate::net_labels::ADD, json!({"name":"POWER","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let package = crate::board::definition::basic_components("header-1x03-254").unwrap();
    run(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":{"1":["1","2"],"2":"3"}}),
    );
    run(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
    run(&mut s, INITIALIZE_BASELINE, json!({}));
    let found = s.execute(INSPECT, &json!({"include_uncovered_pads":true})).unwrap();
    let pads = &found["uncovered_pads"];
    let footprint = &pads[0]["footprint"];
    run(
        &mut s,
        CREATE,
        json!({"name":"Feed","current_a":"1","net":pads[0]["actual_net"],"pads":[{"footprint":footprint,"pad":"1"},{"footprint":footprint,"pad":"2"}]}),
    );
    assert_eq!(only(&mut s)["health"], "active");
}

#[test]
fn imported_board_only_pads_use_stable_local_identity_not_a_matching_name() {
    use crate::board::local_nets::{LocalNets, Row};
    let (mut s, _) = fixture();
    let mut p = s.project().unwrap().clone();
    let id = p.numeric_id_high_water.unwrap() + 1;
    p.numeric_id_high_water = Some(id);
    let board = Arc::make_mut(&mut p.board);
    let mut standalone = board.footprints()[0].clone();
    standalone.id = id;
    standalone.component = 0;
    standalone.board_reference = Some("J42".into());
    standalone.mapping = Some(BTreeMap::new());
    standalone.unconnected_pads = vec!["1".into(), "2".into()];
    standalone.x_nm = 42_000_000;
    board.append(standalone).unwrap();
    let local = vec![
        Row::Net { id: 7, name: "SUPPLY".into() },
        Row::Pad { footprint: id, pad: "1".into(), net: 7 },
        Row::Pad { footprint: id, pad: "2".into(), net: 7 },
    ];
    board.local_nets = Arc::new(LocalNets::from_rows(local, board).unwrap());
    s.open_snapshot(Arc::new(p));
    let info = s.execute(INSPECT, &json!({"include_uncovered_pads":true})).unwrap();
    let first = info["uncovered_pads"].as_array().unwrap().iter().find(|pad| pad["reference"] == "J42").unwrap();
    let net = &first["actual_net"];
    assert!(s.project().unwrap().net_registry.records.iter().all(|record| json!(record.id) != *net));
    let footprint = format!("footprint-{id}");
    run(
        &mut s,
        CREATE,
        json!({"name":"Local","current_a":"1","net":net,"pads":[{"footprint":footprint,"pad":"1"},{"footprint":footprint,"pad":"2"}]}),
    );
    s.open_snapshot(decode_documents(&save(&s)).unwrap());
    let row = only(&mut s);
    assert_eq!(row["health"], "active");
    assert_eq!(row["net"], *net);
    assert_eq!(row["net_name"], "SUPPLY");
}

#[test]
fn names_pose_and_side_are_not_identity_but_deletion_needs_review() {
    let (mut s, rows) = fixture();
    let first = s.project().unwrap().symbols[0].id();
    let pin = crate::Terminal::parse(&json!({"symbol":first,"terminal":"2"})).unwrap();
    let at = s.project().unwrap().terminal_position(pin).unwrap();
    let footprint = format!("footprint-{}", s.project().unwrap().pad_for_terminal(pin).unwrap().footprint);
    let row = rows.iter().find(|row| row["pads"][0]["footprint"] == footprint).unwrap();
    let created = run(&mut s, CREATE, row.clone());
    let label = s.project().unwrap().net_labels()[0].object_id();
    run(&mut s, crate::net_labels::SET, json!({"id":label,"name":"POWER","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    run(&mut s, crate::SET_SYMBOL_FIELDS, json!({"symbol":first,"reference":"R99","value":"R"}));
    accept(&mut s);
    for (rotation, side) in [(0, "front"), (90, "front"), (90, "back")] {
        run(
            &mut s,
            crate::SET_FOOTPRINT_TRANSFORM,
            json!({"footprint":footprint,"x_nm":-10_000_000,"y_nm":3_000_000,"rotation":rotation,"side":side}),
        );
        let info = only(&mut s);
        assert_eq!(info["health"], "active", "{info}");
        assert_eq!(info["net_name"], "POWER");
        assert_eq!(info["pads"][0]["reference"], "R99");
        assert_eq!(info["id"], created["id"]);
    }
    run(&mut s, crate::DELETE_FOOTPRINTS, json!({"footprints":[footprint]}));
    let info = only(&mut s);
    assert_eq!(info["health"], "needs_review");
    assert!(info["review_reasons"].as_array().unwrap().iter().any(|r| r["kind"] == "PadMissing"));
    assert_eq!(encode_documents(decode_documents(&save(&s)).unwrap()).unwrap(), save(&s));
}

#[test]
fn split_and_rewire_keep_authored_addresses_until_confirmed() {
    let (mut s, rows) = fixture();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|p| p.id()).collect();
    let pin = crate::Terminal::parse(&json!({"symbol":symbols[2],"terminal":"2"})).unwrap();
    let at = s.project().unwrap().terminal_position(pin).unwrap();
    run(&mut s, crate::net_labels::ADD, json!({"name":"SUPPLY","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    accept(&mut s);
    let pads = s.execute(INSPECT, &json!({"include_uncovered_pads":true})).unwrap()["uncovered_pads"].clone();
    assert_eq!(pads.as_array().unwrap().len(), 4);
    let mut input = rows[0].clone();
    input["net"] = pads[0]["actual_net"].clone();
    input["pads"] = json!([rows[0]["pads"][0], rows[0]["pads"][1], rows[1]["pads"][0], rows[1]["pads"][1]]);
    let created = run(&mut s, CREATE, input.clone());
    let label = s.project().unwrap().net_labels()[1].object_id();
    run(&mut s, crate::net_labels::SET, json!({"id":label,"name":"SENSE","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    accept(&mut s);
    let info = only(&mut s);
    assert_eq!(info["net"], input["net"]);
    assert_eq!(info["pads"].as_array().unwrap().len(), 4);
    let reasons = info["review_reasons"].as_array().unwrap();
    assert!(reasons.iter().any(|r| r["kind"] == "NetSplit"), "{info}");
    assert_eq!(reasons.iter().filter(|r| r["kind"] == "PadNetChanged" && r["actual_net"].is_string()).count(), 2, "{info}");
    let reopened = decode_documents(&save(&s)).unwrap();
    s.open_snapshot(reopened);
    assert_eq!(only(&mut s), info);
    input["id"] = created["id"].clone();
    input["pads"] = info["pads"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["actual_net"] == info["net"])
        .map(|p| json!({"footprint":p["footprint"],"pad":p["pad"]}))
        .collect();
    run(&mut s, UPDATE, input);
    let confirmed = only(&mut s);
    assert_eq!(confirmed["health"], "active");
    assert!(confirmed["net_splits_seen"].as_u64().unwrap() > 0);
}

#[test]
fn wrong_net_preview_and_atomic_multi_net_history() {
    let (mut s, mut rows) = fixture();
    let initial = s.snapshot().unwrap();
    let revision = s.revision();
    let history = s.undo.len();
    for row in &mut rows {
        row["op"] = json!("create");
    }
    let mut params = json!({"expected_revision":revision,"operations":rows,"dry_run":true});
    let mut bad = params.clone();
    bad["operations"][1]["pads"][0] = rows[0]["pads"][0].clone();
    for dry in [true, false] {
        bad["dry_run"] = json!(dry);
        assert_eq!(s.execute(APPLY, &bad).unwrap_err().details(), json!({"index":1,"reason":"pad_wrong_net"}));
    }
    let preview = s.execute(APPLY, &params).unwrap();
    assert_eq!(preview["operations"][1]["net_branch"]["net"], rows[1]["net"]);
    assert!(Arc::ptr_eq(&initial, &s.snapshot().unwrap()));
    assert_eq!(history, s.undo.len());
    params["dry_run"] = json!(false);
    s.execute(APPLY, &params).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(s.undo.len(), history + 1);
    assert_eq!(s.execute(APPLY, &params).unwrap_err().code().as_str(), "stale_revision");
    let saved = save(&s);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(s.project().unwrap().board.net_branches.is_empty());
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(save(&s), saved);
    let result = s.execute(INSPECT, &json!({"net":rows[0]["net"],"include_uncovered_pads":true})).unwrap();
    assert_eq!(result["uncovered_pads"], json!([]));
    assert_eq!(result["net_branches"].as_array().unwrap().len(), 1);
    assert_eq!(result["net_branches"][0]["health"], "active");
}

#[cfg(feature = "plugin-host")]
#[test]
fn ordered_host_batch_previews_and_commits_branch_commands() {
    let (mut s, rows) = fixture();
    let mut batch = json!({"dry_run":true,"steps":[{"command":CREATE,"args":rows[0]},{"command":INSPECT}]});
    let before = s.snapshot().unwrap();
    let preview = crate::plugin_host::execute_batch(&mut s, &batch).unwrap();
    assert_eq!(preview.to_json()["changes"]["net_branch"]["created"], 1);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    batch["dry_run"] = json!(false);
    let result = crate::plugin_host::execute_batch(&mut s, &batch).unwrap();
    assert!(result.committed);
    assert_eq!(result.steps[0]["result"]["id"], only(&mut s)["id"]);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(s.project().unwrap().board.net_branches.is_empty());
}

#[test]
fn folder_packed_stepped_and_last_removal_restore_bytes() {
    let (mut s, rows) = fixture();
    let plain = save(&s);
    let mut input = rows[0].clone();
    input["pads"].as_array_mut().unwrap().reverse();
    let created = run(&mut s, CREATE, input);
    assert_eq!(created["net_branch"]["revision"], 1);
    assert_eq!(created["net_branch"]["pads"], rows[0]["pads"]);
    assert!(created["net_branch"].get("temp_rise_k").is_none());
    let saved = save(&s);
    let path = test_board_path(&saved);
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/103");
    assert!(board["net_branches"][0].get("net_splits_seen").is_none());
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let packed = encode_packed(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_packed(&packed).unwrap().project).unwrap(), saved);
    let mut encoder = DocumentsEncoder::new(s.snapshot().unwrap());
    loop {
        if let Some(stepped) = encoder.step(1).unwrap() {
            assert_eq!(stepped, saved);
            break;
        }
    }
    for (pointer, value) in [
        ("/format", json!("pcbcraft-board/100")),
        ("/format", json!("pcbcraft-board/101")),
        ("/format", json!("pcbcraft-board/102")),
        ("/net_branches", json!([])),
        ("/net_branches/0", json!([])),
        ("/net_branches/0/pads/0", json!(["footprint-1", "1"])),
        ("/net_branches/0/current_a", Value::Null),
    ] {
        let mut bad = saved.clone();
        let mut doc = board.clone();
        *doc.pointer_mut(pointer).unwrap() = value.clone();
        bad.insert(path.clone(), serde_json::to_vec(&doc).unwrap());
        assert!(decode_documents(&bad).is_err(), "{pointer} = {value}");
    }
    // Coexists with a non-default Update PCB removal_limit (format 102) under format 103, and
    // removing the last branch restores format 102; resetting removal_limit restores plain bytes.
    let mut update = rows[0].clone();
    update["name"] = json!("Renamed");
    update["id"] = created["id"].clone();
    update["min_via_count"] = json!(3);
    update.as_object_mut().unwrap().remove("current_a");
    let updated = run(&mut s, UPDATE, update);
    assert_eq!(updated["branch_revision"], 2);
    assert!(updated["net_branch"].get("current_a").is_none());
    s.apply(crate::SET_REMOVAL_LIMIT, &json!({"limit":4,"expected_revision":s.revision()})).unwrap();
    let with_limit = save(&s);
    let with_limit_doc: Value = serde_json::from_slice(&with_limit[&path]).unwrap();
    assert_eq!(with_limit_doc["format"], "pcbcraft-board/103");
    assert_eq!(with_limit_doc["removal_limit"], 4);
    assert_eq!(encode_documents(decode_documents(&with_limit).unwrap()).unwrap(), with_limit);
    run(&mut s, REMOVE, json!({"id":created["id"]}));
    let limit_only = save(&s);
    let limit_only_doc: Value = serde_json::from_slice(&limit_only[&path]).unwrap();
    assert_eq!(limit_only_doc["format"], "pcbcraft-board/102");
    assert!(limit_only_doc.get("net_branches").is_none());
    s.apply(crate::SET_REMOVAL_LIMIT, &json!({"limit":10,"expected_revision":s.revision()})).unwrap();
    assert_eq!(save(&s), plain);
}

#[test]
fn independent_additions_merge_and_divergent_edits_conflict() {
    let (mut s, rows) = fixture();
    let base = save(&s);
    let id = run(&mut s, CREATE, rows[0].clone())["id"].clone();
    let ours = save(&s);
    let mut second = Session::default();
    second.open_snapshot(decode_documents(&base).unwrap());
    run(&mut second, CREATE, rows[0].clone());
    let merged = project_merge::merge(&base, &ours, &save(&second), None).unwrap();
    assert_eq!(decode_documents(&merged.documents).unwrap().board.net_branches.len(), 2);
    second.open_snapshot(decode_documents(&ours).unwrap());
    for (session, name) in [(&mut s, "Left"), (&mut second, "Right")] {
        let mut edit = rows[0].clone();
        edit["id"] = id.clone();
        edit["name"] = json!(name);
        run(session, UPDATE, edit);
    }
    assert!(matches!(project_merge::merge(&ours, &save(&s), &save(&second), None), Err(project_merge::Refusal::Conflicts(_))));
}

#[test]
fn concurrent_allocation_merge_renumbers_branch_pad_and_keeps_scalars() {
    let (mut s, rows) = fixture();
    let base = save(&s);
    let base_hw = decode_documents(&base).unwrap().numeric_id_high_water.unwrap();
    let def = crate::board::definition::basic_components("resistor-0402").unwrap();
    let add_resistor = |session: &mut Session, reference: &str, x_nm: i64| -> String {
        run(session, PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":0}));
        let symbol = session.project().unwrap().symbols.last().unwrap();
        let (sym_id, component) = (symbol.id(), symbol.component);
        run(session, crate::SET_SYMBOL_FIELDS, json!({"symbol":sym_id,"reference":reference,"value":"R"}));
        let part = format!("component-{component}");
        run(
            session,
            ASSIGN_FOOTPRINT,
            json!({"component":part,"library":def.library,"definition":def.id,"definition_revision":def.revision,"mapping":{"1":"1","2":"2"}}),
        );
        accept(session);
        run(session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":x_nm,"y_nm":2_000_000}));
        sym_id
    };

    // Second copy allocates a new part on SUPPLY and authors a branch whose scalar fields look
    // like moving object IDs.
    let mut second = Session::default();
    second.open_snapshot(decode_documents(&base).unwrap());
    let their_sym = add_resistor(&mut second, "R60", 60_000_000);
    let their_pin = crate::Terminal::parse(&json!({"symbol":their_sym,"terminal":"2"})).unwrap();
    let their_at = second.project().unwrap().terminal_position(their_pin).unwrap();
    run(&mut second, crate::net_labels::ADD, json!({"name":"SUPPLY","style":"local","x_nm":their_at.x_nm,"y_nm":their_at.y_nm}));
    accept(&mut second);
    let their_fp = second.project().unwrap().pad_for_terminal(their_pin).unwrap().footprint;
    assert!(their_fp > base_hw && their_fp <= 64, "base_hw={base_hw} their_fp={their_fp}");
    let their_info = second.execute(INSPECT, &json!({"include_uncovered_pads":true})).unwrap();
    let uncovered = their_info["uncovered_pads"].as_array().unwrap();
    let their_fp_name = format!("footprint-{their_fp}");
    let supply_net = uncovered.iter().find(|pad| pad["footprint"] == their_fp_name && pad["pad"] == "2").unwrap()["actual_net"].clone();
    let existing_supply_pad = uncovered.iter().find(|pad| pad["actual_net"] == supply_net && pad["footprint"] != their_fp_name).unwrap();
    run(
        &mut second,
        CREATE,
        json!({
            "name": "Their Trunk",
            "net": supply_net,
            "pads": [
                {"footprint": existing_supply_pad["footprint"], "pad": existing_supply_pad["pad"]},
                {"footprint": their_fp_name, "pad": "2"}
            ],
            "min_via_count": their_fp,
            "current_a": "2.5",
            "note": their_fp_name,
            "origin": "agent"
        }),
    );
    let theirs = save(&second);

    // First copy concurrently allocates its own part and authors an independent branch.
    add_resistor(&mut s, "R50", 50_000_000);
    let other_row = rows.iter().find(|row| row["net"] != supply_net).unwrap().clone();
    run(&mut s, CREATE, other_row);
    let ours = save(&s);
    let shift = decode_documents(&ours).unwrap().numeric_id_high_water.unwrap() - base_hw;
    assert!(shift > 0);

    let merged = project_merge::merge(&base, &ours, &theirs, None).unwrap();
    assert!(merged.renumbered > 0);
    let mut opened = Session::default();
    opened.open_snapshot(decode_documents(&merged.documents).unwrap());
    let inspected = opened.execute(INSPECT, &json!({})).unwrap();
    let branches = inspected["net_branches"].as_array().unwrap();
    assert_eq!(branches.len(), 2, "{inspected}");
    assert!(branches.iter().all(|b| b["health"] == "active"), "{inspected}");
    let moved = branches.iter().find(|b| b["name"] == "Their Trunk").unwrap();
    let expected_fp = format!("footprint-{}", their_fp + shift);
    assert!(moved["pads"].as_array().unwrap().iter().any(|p| p["footprint"] == expected_fp && p["reference"] == "R60"), "{moved}");
    assert_eq!(moved["min_via_count"], json!(their_fp));
    assert_eq!(moved["note"], json!(their_fp_name));
    assert_eq!(moved["origin"], json!("agent"));
}

#[test]
fn rejects_malformed_provenance_on_reopen_and_in_apply() {
    let (mut s, rows) = fixture();
    let mut create = rows[0].clone();
    create["origin"] = json!("user");
    let created = run(&mut s, CREATE, create);
    assert_eq!(created["net_branch"]["origin"], json!("user"));
    let saved = save(&s);
    let path = test_board_path(&saved);
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    for malformed in [json!({"user": null}), Value::Null, json!("other"), json!(1)] {
        let mut bad = saved.clone();
        let mut doc = board.clone();
        doc["net_branches"][0]["origin"] = malformed.clone();
        bad.insert(path.clone(), serde_json::to_vec(&doc).unwrap());
        assert!(decode_documents(&bad).is_err(), "reopen accepted {malformed}");
    }
    run(&mut s, REMOVE, json!({"id":created["id"]}));

    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let history = s.undo.len();
    let mut op0 = rows[0].clone();
    op0["op"] = json!("create");
    op0["origin"] = json!("import");
    for malformed in [json!({"user": null}), Value::Null, json!("other"), json!(1)] {
        let mut op1 = rows[1].clone();
        op1["op"] = json!("create");
        op1["origin"] = malformed.clone();
        for dry in [true, false] {
            let params = json!({"expected_revision":revision,"dry_run":dry,"operations":[op0, op1]});
            assert_eq!(
                s.execute(APPLY, &params).unwrap_err().details(),
                json!({"index": 1, "reason": "invalid_record"}),
                "apply dry={dry} origin={malformed}"
            );
            assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
            assert_eq!(s.revision(), revision);
            assert_eq!(s.undo.len(), history);
        }
    }
    let mut direct_obj = rows[0].clone();
    direct_obj["expected_revision"] = json!(revision);
    direct_obj["origin"] = json!({"user": null});
    assert!(s.execute(CREATE, &direct_obj).is_err());
    let mut direct_bad = rows[0].clone();
    direct_bad["expected_revision"] = json!(revision);
    direct_bad["origin"] = json!("other");
    assert_eq!(s.execute(CREATE, &direct_bad).unwrap_err().details(), json!({"index": 0, "reason": "invalid_record"}));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    assert_eq!(s.undo.len(), history);
}

#[test]
fn rejects_noncanonical_or_infeasible_intent_without_history() {
    let (mut s, rows) = fixture();
    let before = s.snapshot().unwrap();
    for (field, value, reason) in [
        ("name", json!(" space"), "invalid_name"),
        ("pads", json!([rows[0]["pads"][0]]), "too_few_pads"),
        ("pads", json!([rows[0]["pads"][0], rows[0]["pads"][0]]), "duplicate_pad"),
        ("min_via_count", json!(65), "invalid_via_count"),
        ("current_a", json!("0"), "invalid_current"),
        ("temp_rise_k", json!("2.00"), "invalid_temp_rise"),
        ("max_width_nm", json!(1), "invalid_width"),
        ("preferred_via_diameter_nm", json!(50001), "annular_ring"),
    ] {
        let mut args = rows[0].clone();
        args[field] = value;
        args["expected_revision"] = json!(s.revision());
        assert_eq!(s.execute(CREATE, &args).unwrap_err().details()["reason"], reason, "{args}");
    }
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

#[test]
fn rejects_future_footprint_id_on_reopen_while_keeping_deleted_pad() {
    let (mut s, rows) = fixture();
    run(&mut s, CREATE, rows[0].clone());
    let saved = save(&s);
    let path = test_board_path(&saved);
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    let high_water = s.project().unwrap().allocation_high_water();

    // Future unallocated footprint IDs cannot masquerade as retired pads on reopen.
    for future in [high_water + 1, high_water + 2] {
        let mut bad = saved.clone();
        let mut doc = board.clone();
        let pads = doc["net_branches"][0]["pads"].as_array_mut().unwrap();
        let last = pads.last_mut().unwrap();
        last["footprint"] = json!(format!("footprint-{future}"));
        bad.insert(path.clone(), serde_json::to_vec(&doc).unwrap());
        let error = decode_documents(&bad).unwrap_err();
        assert!(error.contains("numeric ID watermark"), "future={future}: {error}");
    }

    // A genuinely deleted footprint at or below the watermark stays loadable as PadMissing
    // and is never silently reactivated when the same component is placed again in a new session.
    let target_fp = rows[0]["pads"][1]["footprint"].as_str().unwrap().to_owned();
    let target_id = crate::schematic::wiring::parse_id(&target_fp, "footprint-").unwrap();
    let component = s.project().unwrap().board.footprints().iter().find(|f| f.id == target_id).unwrap().component;
    run(&mut s, crate::DELETE_FOOTPRINTS, json!({"footprints":[target_fp]}));
    let deleted_saved = save(&s);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&deleted_saved).unwrap());
    let before_place = only(&mut reopened);
    assert_eq!(before_place["health"], "needs_review");
    assert!(before_place["review_reasons"].as_array().unwrap().iter().any(|r| r["kind"] == "PadMissing" && r["pad"]["footprint"] == target_fp));

    run(&mut reopened, PLACE_ASSIGNED_FOOTPRINT, json!({"component":format!("component-{component}"),"x_nm":40_000_000,"y_nm":2_000_000}));
    let new_id = reopened.project().unwrap().board.footprints().iter().find(|f| f.component == component).unwrap().id;
    assert!(new_id > high_water);
    let after_place = only(&mut reopened);
    assert_eq!(after_place["health"], "needs_review");
    assert!(after_place["review_reasons"].as_array().unwrap().iter().any(|r| r["kind"] == "PadMissing" && r["pad"]["footprint"] == target_fp));
}

#[test]
fn move_items_and_board_delete_preserve_persistent_net_branches() {
    let (mut s, rows) = fixture();
    let created = run(&mut s, CREATE, rows[0].clone());

    let validated = crate::clipboard::validate_candidate(s.project().unwrap().clone()).unwrap();
    assert_eq!(validated.board.net_branches, s.project().unwrap().board.net_branches);

    let moved_fp = rows[0]["pads"][0]["footprint"].as_str().unwrap().to_owned();
    let moved_id = crate::schematic::wiring::parse_id(&moved_fp, "footprint-").unwrap();
    let before_pos = s.project().unwrap().board.footprints().iter().find(|f| f.id == moved_id).map(|f| (f.x_nm, f.y_nm)).unwrap();
    run(&mut s, crate::board::movement::MOVE_ITEMS, json!({"items":{"footprints":[moved_fp]},"dx_nm":2_000_000,"dy_nm":-1_000_000}));
    let after_pos = s.project().unwrap().board.footprints().iter().find(|f| f.id == moved_id).map(|f| (f.x_nm, f.y_nm)).unwrap();
    assert_eq!(after_pos, (before_pos.0 + 2_000_000, before_pos.1 - 1_000_000));
    let moved_info = only(&mut s);
    assert_eq!(moved_info["id"], created["id"]);
    assert_eq!(moved_info["health"], "active", "{moved_info}");
    assert_eq!(moved_info["review_reasons"], json!([]));

    let other_fp = rows[1]["pads"][0]["footprint"].as_str().unwrap().to_owned();
    run(&mut s, crate::board::clipboard::DELETE, json!({"items":{"footprints":[other_fp]}}));
    let after_other_delete = only(&mut s);
    assert_eq!(after_other_delete["id"], created["id"]);
    assert_eq!(after_other_delete["health"], "active", "{after_other_delete}");
    assert_eq!(after_other_delete["review_reasons"], json!([]));

    run(&mut s, crate::board::clipboard::DELETE, json!({"items":{"footprints":[moved_fp]}}));
    let after_branch_delete = only(&mut s);
    assert_eq!(after_branch_delete["id"], created["id"]);
    assert_eq!(after_branch_delete["health"], "needs_review", "{after_branch_delete}");
    assert!(
        after_branch_delete["review_reasons"].as_array().unwrap().iter().any(|r| r["kind"] == "PadMissing" && r["pad"]["footprint"] == moved_fp),
        "{after_branch_delete}"
    );
    let saved = save(&s);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    s.apply("edit.undo", &Value::Null).unwrap();
    let undone = only(&mut s);
    assert_eq!(undone["id"], created["id"]);
    assert_eq!(undone["health"], "active", "{undone}");
    assert_eq!(undone["review_reasons"], json!([]));
}
