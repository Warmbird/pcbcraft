use super::*;

fn shared(value: i64) -> Value {
    json!({"name":"Isolation","values":{"clearance_nm":value,"min_track_width_nm":250_000}})
}

fn add_set(session: &mut Session) -> Uuid {
    edit(session, CREATE, json!({"definition":shared(300_000)})).unwrap();
    let listed = session.execute(INSPECT, &json!({})).unwrap();
    serde_json::from_value(listed["sets"][0]["id"].clone()).unwrap()
}

fn reference(set: Uuid, scope: Value) -> Value {
    json!({"name":"Spacing","kind":"clearance_nm","scope":scope,"rule_set":set,"priority":1,"enabled":{"live":true,"full":true}})
}

#[test]
fn one_set_edit_updates_two_cells_and_a_unary_scope_with_one_undo() {
    let mut s = board_fixture();
    let board = s.project().unwrap().board_target().unwrap();
    let a = class(&mut s, "A");
    let b = class(&mut s, "B");
    let c = class(&mut s, "C");
    let set = add_set(&mut s);
    let ab = create(&mut s, reference(set, json!({"class_pair":[b,a]})));
    let ac = create(&mut s, reference(set, json!({"class_pair":[a,c]})));
    let query = json!({"resolve":{"board":board.board,"kind":"clearance_nm","mode":"live"}});
    assert!(s.execute(INSPECT, &query).unwrap()["winner"].is_null());
    let unary = create(&mut s, reference(set, json!({"boards":[board.board]})));
    let check = |s: &mut Session, value: i64, revision: u32| {
        let result = s.execute(INSPECT, &query).unwrap();
        assert_eq!(result["winner"]["id"], json!(unary));
        assert_eq!(result["winner"]["value_nm"], value);
        assert_eq!(result["rule_set"]["name"], "Isolation");
        assert_eq!(result["level"], "board");
        let pair = s.execute(crate::net_classes::RESOLVE, &json!({"classes":[a],"other_classes":[b]})).unwrap();
        assert_eq!(pair["resolution"]["cells"][0]["rule"]["id"], json!(ab));
        assert_eq!(pair["resolution"]["cells"][0]["rule_set"]["id"], json!(set));
        assert_eq!(pair["resolution"]["clearance_nm"], value);
        let project = s.project().unwrap();
        for (other, id) in [(b, ab), (c, ac)] {
            let pair = project.resolve_class_clearance(&[a], &[other], Some(board)).unwrap();
            assert_eq!(pair, project.resolve_class_clearance(&[other], &[a], Some(board)).unwrap());
            assert_eq!(pair.clearance_nm, value);
            assert_eq!(pair.cells.len(), 1);
            let cell = &pair.cells[0];
            assert_eq!((cell.rule.id, cell.rule.revision, cell.value_nm), (id, 1, value));
            let source = cell.rule_set.as_ref().unwrap();
            assert_eq!((source.id, source.revision, source.name.as_str()), (set, revision, "Isolation"));
        }
        assert!(project.resolve_class_clearance(&[b], &[c], None).unwrap().cells.is_empty());
        assert_eq!(project.resolve_class_clearance(&[a, b], &[a, b], None).unwrap().cells.len(), 1);
    };
    check(&mut s, 300_000, 1);
    let before = s.revision();
    edit(&mut s, UPDATE, json!({"rule":set,"definition":shared(500_000)})).unwrap();
    assert_eq!(s.revision(), before + 1);
    check(&mut s, 500_000, 2);
    s.apply("edit.undo", &json!({})).unwrap();
    check(&mut s, 300_000, 1);
    s.apply("edit.redo", &json!({})).unwrap();
    check(&mut s, 500_000, 2);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap());
    check(&mut reopened, 500_000, 2);
    assert_eq!(reopen(&s), rules(&s));

    // A more specific cell can lower its inherited value but not a separate hard minimum.
    let local = create(&mut s, definition("Local", "clearance_nm", json!({"class_pair":[a,b],"boards":[board.board]}), 350_000));
    let project = s.project().unwrap();
    let pair = project.resolve_class_clearance(&[a], &[b], Some(board)).unwrap();
    assert_eq!(pair.cells[0].rule.id, local);
    assert_eq!(pair.clearance_nm, 350_000);
    assert_eq!(project.resolve_class_clearance(&[a], &[b], None).unwrap().clearance_nm, 500_000);
    assert_eq!(project.resolve_class_clearance(&[a], &[c], Some(board)).unwrap().clearance_nm, 500_000);
    assert_eq!(project.rule_sets()[0].values[&Property::ClearanceNm], 500_000);
    edit(&mut s, crate::net_classes::UPDATE, json!({"class":a,"name":"A","rules":{},"clearance_to":{(b.to_string()):600_000}})).unwrap();
    let pair = s.project().unwrap().resolve_class_clearance(&[a], &[b], Some(board)).unwrap();
    assert_eq!(pair.clearance_nm, 600_000);
    assert_eq!(pair.cells[0].value_nm, 350_000);
}

#[test]
fn reject_dangling_or_ambiguous_sources_before_publication_and_on_open() {
    let mut s = board_fixture();
    let a = class(&mut s, "A");
    let b = class(&mut s, "B");
    let set = add_set(&mut s);
    let cell = create(&mut s, reference(set, json!({"class_pair":[a,b]})));
    let before = s.snapshot().unwrap();
    let mut both = reference(set, json!({}));
    both["value_nm"] = json!(1);
    let mut disabled = reference(set, json!({"class_pair":[a,b]}));
    disabled["enabled"]["live"] = json!(false);
    for invalid in [
        both,
        disabled,
        shared(-1),
        json!({"name":"Empty","values":{}}),
        reference(set, json!({"class_pair":[a,a]})),
        reference(set, json!({"class_pair":[a,b],"net_classes":[a]})),
        reference(set, json!({"class_pair":[a,Uuid::from_u128(1)]})),
        reference(cell, json!({})),
    ] {
        assert!(edit(&mut s, CREATE, json!({"definition":invalid})).is_err(), "{invalid}");
    }
    assert!(edit(&mut s, REMOVE, json!({"rule":set})).is_err());
    assert!(edit(&mut s, UPDATE, json!({"rule":set,"definition":{"name":"Changed","values":{"min_track_width_nm":250_000}}})).is_err());
    assert!(edit(&mut s, crate::net_classes::REMOVE, json!({"class":b})).is_err());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let mut docs = encode_documents(before).unwrap();
    let entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    for (path, value) in [
        ("/rules/0/rule_set", json!(cell)),
        ("/sets/0/id", json!(cell)),
        ("/sets/0/revision", json!(0)),
        ("/sets/0/values/clearance_nm", json!(-1)),
        ("/format", json!(FORMAT)),
        ("/sets", Value::Null),
    ] {
        let mut bad = entry.clone();
        *bad["design_rules"].pointer_mut(path).unwrap() = value;
        docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&bad).unwrap());
        assert!(decode_documents(&docs).is_err(), "{path}");
    }
    edit(&mut s, REMOVE, json!({"rule":cell})).unwrap();
    assert!(reopen(&s).is_empty());
    edit(&mut s, REMOVE, json!({"rule":set})).unwrap();
    assert!(s.project().unwrap().rule_sets().is_empty());
}
