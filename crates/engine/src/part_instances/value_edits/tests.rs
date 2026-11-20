use super::*;
use crate::{PLACE_RESISTOR, PLACE_SYMBOL, PLACE_UNIT, error_codes::ErrorCode, library::sources, sheets::CREATE_SHEET};
use std::sync::Arc;

/// Create two authored sheets and resistor rows through ordinary engine commands.
fn fixture(count: usize) -> (Session, Vec<Value>) {
    fixture_on(2, count)
}

/// Spread resistor rows over `sheet_count` authored sheets, one column per sheet.
fn fixture_on(sheet_count: usize, count: usize) -> (Session, Vec<Value>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Value edits"})).unwrap();
    for index in 1..sheet_count {
        let revision = session.revision();
        session.apply(CREATE_SHEET, &json!({"name":format!("Sheet {}", index + 1),"expected_revision":revision})).unwrap();
    }
    let sheets: Vec<_> = session.project().unwrap().sheets().map(|sheet| sheet.target.sheet).collect();
    assert_eq!(sheets.len(), sheet_count);
    for index in 0..count {
        let revision = session.revision();
        let x = index / sheet_count * 2_540_000;
        session.apply(PLACE_RESISTOR, &json!({"sheet":sheets[index % sheet_count],"x_nm":x,"y_nm":0,"expected_revision":revision})).unwrap();
    }
    session.open_snapshot(session.snapshot().unwrap());
    let edits =
        session.inspect()["project"]["components"].as_array().unwrap().iter().map(|part| json!({"part":part["uuid"],"value":" 12k "})).collect();
    (session, edits)
}

/// Build both modes with explicit intent and the same project/revision guards.
fn request(session: &Session, edits: &[Value], dry_run: bool) -> Value {
    json!({"project":session.project().unwrap().id(),"expected_revision":session.revision(),"edits":edits,"dry_run":dry_run})
}

/// Fifty value cells on two sheets can be previewed without touching history, then
/// applied in one commit and all restored by a single Undo. The 51st part is not selected.
#[test]
fn preview_apply_and_undo_fifty_explicit_parts() {
    let (mut session, mut edits) = fixture(51);
    let unselected = edits.pop().unwrap();
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let before = session.inspect();
    let mut params = request(&session, &edits, true);
    let preview = session.execute(EDIT_VALUES, &params).unwrap();
    assert_eq!(preview["count"], json!(50));
    assert_eq!(preview["revision"], revision);
    assert_eq!(preview["changes"].as_array().unwrap().len(), 50);
    for ((change, edit), part) in
        preview["changes"].as_array().unwrap().iter().zip(edits.iter()).zip(before["project"]["components"].as_array().unwrap())
    {
        assert_eq!(*change, json!({"part":edit["part"],"before":part["value"],"after":"12k"}));
    }
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.inspect(), before);

    params["dry_run"] = json!(false);
    let applied = session.execute(EDIT_VALUES, &params).unwrap();
    assert_eq!(applied["changes"], preview["changes"]);
    assert_eq!(applied["count"], json!(50));
    assert_eq!(applied["revision"], revision + 1);
    let inspection = session.inspect();
    let parts = inspection["project"]["components"].as_array().unwrap();
    let originals = before["project"]["components"].as_array().unwrap();
    for (index, part) in parts.iter().enumerate() {
        let mut expected = originals[index].clone();
        if part["uuid"] != unselected["part"] {
            expected["value"] = json!("12k");
        }
        assert_eq!(part, &expected);
    }
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&snapshot, &session.snapshot().unwrap());
    assert_eq!(session.inspect()["can_undo"], json!(false));
}

/// Count whole-project net graph builds made by one value-edit request.
fn graph_builds(session: &mut Session, edits: &[Value], dry_run: bool) -> usize {
    let params = request(session, edits, dry_run);
    let start = crate::nets::graph_builds();
    session.execute(EDIT_VALUES, &params).unwrap();
    crate::nets::graph_builds() - start
}

/// A full 256-row batch over eight sheets reconciles nets once per request, not once per
/// row: preview and apply build the whole-project net graphs as often for 256 changed
/// rows as for two, and fewer times than there are rows.
#[test]
fn net_graph_builds_do_not_grow_with_changed_rows() {
    let (mut session, edits) = fixture_on(8, transaction::MAX_STEPS);
    assert_eq!(edits.len(), transaction::MAX_STEPS);
    let revision = session.revision();
    let preview_few = graph_builds(&mut session, &edits[..2], true);
    let preview_all = graph_builds(&mut session, &edits, true);
    assert_eq!(session.revision(), revision);
    assert_eq!(preview_all, preview_few);
    assert!(preview_all < edits.len());

    let apply_few = graph_builds(&mut session, &edits[..2], false);
    assert_eq!(session.revision(), revision + 1);
    let changed: Vec<_> = edits.iter().map(|edit| json!({"part":edit["part"],"value":"22k"})).collect();
    let apply_all = graph_builds(&mut session, &changed, false);
    assert_eq!(session.revision(), revision + 2);
    assert_eq!(apply_all, apply_few);
    assert!(apply_all < edits.len());
    let values: BTreeSet<_> = session.project().unwrap().components().map(|part| part.value().to_owned()).collect();
    assert_eq!(values, BTreeSet::from(["22k".to_owned()]));
}

/// A bad second cell must not publish a valid earlier step. Both modes use the
/// same child validation; stale revisions and the wrong project also refuse safely.
#[test]
fn refusal_leaves_snapshot_and_history_unchanged() {
    let (mut session, mut edits) = fixture(2);
    let snapshot = session.snapshot().unwrap();
    let before = session.inspect();
    edits[1]["value"] = json!("\n");
    for dry_run in [true, false] {
        let params = request(&session, &edits, dry_run);
        let refusal = session.execute(EDIT_VALUES, &params).unwrap_err();
        assert_eq!(refusal.code(), ErrorCode::InvalidParams);
        assert_eq!(refusal.details(), json!({"failed_index":1}));
    }
    let invalid = json!("00000000-0000-4000-8000-000000000001");
    let mut params = request(&session, &edits, false);
    params["project"] = invalid.clone();
    assert_eq!(session.execute(EDIT_VALUES, &params).unwrap_err().code(), ErrorCode::NotFound);
    params["expected_revision"] = json!(session.revision() - 1);
    assert_eq!(session.execute(EDIT_VALUES, &params).unwrap_err().code(), ErrorCode::StaleRevision);
    for batch in [vec![], vec![edits[0].clone(); transaction::MAX_STEPS + 1]] {
        let params = request(&session, &batch, false);
        let refusal = session.execute(EDIT_VALUES, &params).unwrap_err();
        assert_eq!(refusal.code(), ErrorCode::InvalidParams);
        assert!(refusal.details().get("failed_index").is_none());
    }
    for (row, code) in [
        (edits[0].clone(), ErrorCode::InvalidParams),
        (json!({"part":"component-1","value":"22k"}), ErrorCode::InvalidParams),
        (json!({"part":edits[1]["part"],"value":"22k","unexpected":false}), ErrorCode::InvalidParams),
        (json!({"part":invalid,"value":"22k"}), ErrorCode::NotFound),
    ] {
        for dry_run in [true, false] {
            let params = request(&session, &[edits[0].clone(), row.clone()], dry_run);
            let refusal = session.execute(EDIT_VALUES, &params).unwrap_err();
            assert_eq!(refusal.code(), code);
            assert_eq!(refusal.details(), json!({"failed_index":1}));
        }
    }
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.inspect(), before);
}

/// Place an exact authored definition using the same library binding as the editor.
fn place_definition(session: &mut Session, library: &str, id: &str, sheet: Uuid, x: i64, value: &str) {
    let definition = session.libraries().latest_symbol(library, id).unwrap();
    let params = json!({"sheet":sheet,"library":library,"definition":id,"definition_revision":definition.revision(),
        "definition_digest":sources::symbol_digest(&definition).unwrap(),"x_nm":x,"y_nm":0,"value":value,
        "expected_revision":session.revision()});
    session.apply(PLACE_SYMBOL, &params).unwrap();
}

/// A power-marker row after a resistor is refused by its terminal role, so this value-only
/// preview cannot silently split a global net or publish the earlier resistor edit.
#[test]
fn power_marker_refusal_preserves_shared_global_net() {
    let (mut session, mut edits) = fixture(1);
    let sheet = session.project().unwrap().sheet_target().id();
    place_definition(&mut session, "power", "gnd", sheet, 12_700_000, "QUIET_RETURN");
    place_definition(&mut session, "power", "gnd", sheet, 25_400_000, "QUIET_RETURN");
    let before = session.snapshot().unwrap();
    let power = &before.symbols()[1];
    let part = before.object_uuid(identity::Kind::PartInstance, power.component).unwrap();
    let graph = before.electrical_connectivity();
    let net = graph.net_index_for(power.terminals()[0]).unwrap();
    assert_eq!(graph.net_index_for(before.symbols()[2].terminals()[0]), Some(net));
    assert_eq!(graph.net_name(net), "QUIET_RETURN");
    edits.push(json!({"part":part,"value":"ANOTHER_RETURN"}));
    let revision = session.revision();
    let undo = session.undo.len();
    for dry_run in [true, false] {
        let params = request(&session, &edits, dry_run);
        let refusal = session.execute(EDIT_VALUES, &params).unwrap_err();
        assert_eq!(refusal.code(), ErrorCode::InvalidParams);
        assert_eq!(refusal.details(), json!({"failed_index":1}));
        assert!(refusal.to_string().contains("power-marker values name global nets"));
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        assert_eq!(session.undo.len(), undo);
    }
}

/// One part can have two placements but must only produce one change and one Undo.
#[test]
fn multiunit_part_across_two_sheets_is_one_row() {
    let (mut session, _) = fixture(0);
    let sheets: Vec<_> = session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    let source = json!({"source":"units","documents":{
        "library.json":r#"{"format":"pcbcraft-library/1","id":"units","name":"Unit tests","license":"MIT OR Apache-2.0"}"#,
        "symbols/dual.json":include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json")
    }});
    session.execute(sources::LOAD, &source).unwrap();
    place_definition(&mut session, "units", "dual-amplifier", sheets[0].id(), 0, "Original");
    let project = session.project().unwrap();
    let component = project.object_uuid(identity::Kind::PartInstance, project.symbols()[0].component).unwrap();
    let params = json!({"sheet":sheets[1].id(),"component":component,"unit":"b","x_nm":0,"y_nm":0,"expected_revision":session.revision()});
    session.apply(PLACE_UNIT, &params).unwrap();
    session.open_snapshot(session.snapshot().unwrap());
    let before = session.snapshot().unwrap();
    assert_eq!(before.components().count(), 1);
    assert_eq!(before.all_symbols().count(), 2);
    let part = session.inspect()["project"]["components"][0]["uuid"].clone();
    let edits = [json!({"part":part,"value":"Updated"})];
    let mut params = request(&session, &edits, true);
    let preview = session.execute(EDIT_VALUES, &params).unwrap();
    assert_eq!(preview["count"], 1);
    assert_eq!(preview["changes"], json!([{"part":part,"before":"Original","after":"Updated"}]));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    params["dry_run"] = json!(false);
    let applied = session.execute(EDIT_VALUES, &params).unwrap();
    assert_eq!(applied["changes"], preview["changes"]);
    for sheet in sheets {
        let project = session.project().unwrap().for_sheet(sheet).unwrap();
        assert_eq!(project.value(&project.symbols()[0]), "Updated");
    }
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &session.snapshot().unwrap());
    assert!(session.undo.is_empty());
}

/// The first valid batch may also be a no-op, which does not erase Redo or advance the revision.
#[test]
fn unchanged_value_keeps_redo() {
    let (mut session, mut edits) = fixture(1);
    let snapshot = session.snapshot().unwrap();
    let original = snapshot.components().next().unwrap().value();
    let params = request(&session, &edits, false);
    session.apply(EDIT_VALUES, &params).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    edits[0]["value"] = json!(original);
    let before = session.inspect();
    let params = request(&session, &edits, false);
    let no_op = session.execute(EDIT_VALUES, &params).unwrap();
    assert_eq!(no_op["count"], json!(0));
    assert_eq!(no_op["changes"], json!([]));
    assert_eq!(session.inspect(), before);
    assert_eq!(before["can_redo"], json!(true));
}
