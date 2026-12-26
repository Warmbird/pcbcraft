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
fn fixture() -> (Session, Vec<Value>) {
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
    for pair in symbols.chunks_exact(2) {
        run(&mut s, CONNECT_PINS, json!({"from":{"symbol":pair[0].0,"terminal":"2"},"to":{"symbol":pair[1].0,"terminal":"1"}}));
    }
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
    assert_eq!(board["format"], "pcbcraft-board/101");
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
        ("/net_branches", json!([])),
        ("/net_branches/0", json!([])),
        ("/net_branches/0/pads/0", json!(["footprint-1", "1"])),
        ("/net_branches/0/current_a", Value::Null),
    ] {
        let mut bad = saved.clone();
        let mut doc = board.clone();
        *doc.pointer_mut(pointer).unwrap() = value;
        bad.insert(path.clone(), serde_json::to_vec(&doc).unwrap());
        assert!(decode_documents(&bad).is_err(), "{pointer}");
    }
    let mut update = rows[0].clone();
    update["name"] = json!("Renamed");
    update["id"] = created["id"].clone();
    update["min_via_count"] = json!(3);
    update.as_object_mut().unwrap().remove("current_a");
    let updated = run(&mut s, UPDATE, update);
    assert_eq!(updated["branch_revision"], 2);
    assert!(updated["net_branch"].get("current_a").is_none());
    run(&mut s, REMOVE, json!({"id":created["id"]}));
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
