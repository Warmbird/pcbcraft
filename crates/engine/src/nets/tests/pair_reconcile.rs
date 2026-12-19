use super::*;

/// Store a relationship between the persistent nets at the given terminals through the shared command.
fn pair_at(session: &mut Session, positive: &Value, negative: &Value, name: &str) -> Uuid {
    let positive = promote(session, positive);
    let negative = promote(session, negative);
    let pair = new_pair_id().unwrap();
    apply(session, CREATE_PAIR, json!({"pair":pair,"name":name,"positive":positive,"negative":negative}));
    pair
}

/// Retrieve the stored relationship, not the current resolution of its historical member IDs.
fn by_id(project: &crate::Project, id: Uuid) -> &Arc<Pair> {
    project.differential_pairs().iter().find(|pair| pair.id == id).unwrap()
}

/// Splitting N keeps the anchored net's ID and creates a second meaningful branch, but the
/// relationship stays intact and enters review in the same transaction, in either instance home.
#[test]
fn pair_member_split_marks_review_without_retargeting() {
    for board in [false, true] {
        let (mut session, pins) = circuit(10, board);
        connect(&mut session, &pins[0], &pins[1]);
        let bridge = connect(&mut session, &pins[1], &pins[2]);
        connect(&mut session, &pins[2], &pins[3]);
        for group in pins[4..].as_chunks::<2>().0 {
            connect(&mut session, &group[0], &group[1]);
        }
        let id = pair_at(&mut session, &pins[4], &pins[0], "Signal");
        let other = pair_at(&mut session, &pins[6], &pins[8], "Unaffected");
        apply(&mut session, crate::net_classes::SET_PAIR_CLASS, json!({"class":Uuid::from_u128(1),"name":"Links","priority":0,"pairs":[id,other]}));
        let before = session.snapshot().unwrap();
        let mut expected = (**by_id(&before, id)).clone();
        assert_eq!(expected.state, PairState::Active {});
        expected.state = PairState::NeedsReview { reason: "A pair member net split.".into() };

        let (revision, undo, redo) = (session.revision(), session.undo.len(), session.redo.len());
        let err = session.apply(crate::DELETE_WIRE, &json!({"wire":bridge,"expected_revision":revision-1})).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::StaleRevision);
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (revision, undo, redo));
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

        let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
        reader.open_snapshot(before.clone());
        let read_rev = reader.revision();
        let err = reader.apply(crate::DELETE_WIRE, &json!({"wire":bridge,"expected_revision":read_rev})).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::OutOfScope);
        assert_eq!((reader.revision(), reader.undo.len(), reader.redo.len()), (read_rev, 0, 0));
        assert!(Arc::ptr_eq(&before, &reader.snapshot().unwrap()));
        assert_eq!(by_id(reader.project().unwrap(), id).state, PairState::Active {});

        apply(&mut session, crate::DELETE_WIRE, json!({"wire":bridge}));
        let split = session.snapshot().unwrap();
        assert_eq!(id_for(&session, &pins[0]), expected.negative);
        assert_ne!(id_for(&session, &pins[2]), expected.negative);
        assert_eq!(id_for(&session, &pins[4]), expected.positive);
        assert_eq!(**by_id(&split, id), expected);
        assert!(Arc::ptr_eq(by_id(&split, other), by_id(&before, other)));
        assert_eq!(split.net_classes().pair_classes, before.net_classes().pair_classes);
        let inspection = split.inspect_net_registry().unwrap();
        assert!(inspection["pairs"].as_array().unwrap().contains(&json!(expected)));
        round_trip(&session);
        apply(&mut session, "edit.undo", json!({}));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());
        apply(&mut session, "edit.redo", json!({}));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encode_documents(split.clone()).unwrap());

        // Rejoining the branches is itself a merge; it must not erase or overwrite the old reason.
        connect(&mut session, &pins[1], &pins[2]);
        assert_ne!(id_for(&session, &pins[0]), expected.negative);
        assert!(Arc::ptr_eq(by_id(session.project().unwrap(), id), by_id(&split, id)));
    }
}

/// Joining both polarities, or joining one to a third meaningful net, creates a new net ID
/// without changing the pair's two historical references.
#[test]
fn pair_member_merge_keeps_original_members() {
    for third_net in [false, true] {
        let (mut session, pins) = circuit(6, true);
        for group in pins.as_chunks::<2>().0 {
            connect(&mut session, &group[0], &group[1]);
        }
        let id = pair_at(&mut session, &pins[0], &pins[2], "Signal");
        let mut expected = (**by_id(session.project().unwrap(), id)).clone();
        expected.state = PairState::NeedsReview { reason: "A pair member net merged.".into() };
        let (left, right) = if third_net { (3, 4) } else { (1, 2) };
        connect(&mut session, &pins[left], &pins[right]);
        let merged = id_for(&session, &pins[left]);
        assert_eq!(merged, id_for(&session, &pins[right]));
        assert!(![expected.positive, expected.negative].contains(&merged));
        assert_eq!(**by_id(session.project().unwrap(), id), expected);
        round_trip(&session);
    }
}

/// A shared local name connects remote terminals; renaming one occurrence can split one net
/// and merge the departing branch into a second net in a single command.
#[test]
fn pair_member_label_rename_records_both_split_and_merge() {
    let (mut session, pins) = circuit(5, false);
    connect(&mut session, &pins[3], &pins[4]);
    let mut labels = Vec::new();
    for (pin, name) in pins.iter().zip(["LEFT", "LEFT", "RIGHT"]) {
        let at = session.project().unwrap().terminal_position(crate::Terminal::parse(pin).unwrap()).unwrap();
        let y_nm = at.y_nm + 25_400_000;
        apply(&mut session, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":at.x_nm,"y_nm":y_nm}));
        let label = session.project().unwrap().net_labels().last().unwrap().object_id();
        apply(&mut session, crate::DRAW_WIRE, json!({"from":{"net_label":label},"to":pin,"bends":[]}));
        labels.push((label, at.x_nm, y_nm));
    }
    let pair = pair_at(&mut session, &pins[3], &pins[0], "Signal");
    let right = id_for(&session, &pins[2]);
    let mut expected = (**by_id(session.project().unwrap(), pair)).clone();
    assert_eq!(id_for(&session, &pins[1]), expected.negative);
    assert_ne!(right, expected.negative);

    let (id, x_nm, y_nm) = &labels[1];
    apply(&mut session, crate::net_labels::SET, json!({"id":id,"name":"RIGHT","style":"local","x_nm":x_nm,"y_nm":y_nm}));
    let joined = id_for(&session, &pins[1]);
    assert_eq!(joined, id_for(&session, &pins[2]));
    assert_ne!(joined, id_for(&session, &pins[0]));
    assert!(![right, expected.negative].contains(&joined));
    expected.state = PairState::NeedsReview { reason: "Pair members were affected by a net split and merge.".into() };
    assert_eq!(**by_id(session.project().unwrap(), pair), expected);
}

/// A label rename keeps active intent and shares the pair list. Attaching a bare terminal is
/// no split or merge, but the member's endpoints changed while its ID survived, so the pair needs
/// review; detaching it again keeps that reason, and Undo/Redo and save/reopen restore both.
#[test]
fn pair_member_rename_keeps_intent_and_endpoint_edits_need_review() {
    let (mut session, pins) = circuit(5, false);
    connect(&mut session, &pins[0], &pins[1]);
    connect(&mut session, &pins[2], &pins[3]);
    let at = session.project().unwrap().terminal_position(crate::Terminal::parse(&pins[2]).unwrap()).unwrap();
    apply(&mut session, crate::net_labels::ADD, json!({"name":"Original_N","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let label = format!("net-label-{}", session.project().unwrap().net_labels()[0].id);
    let id = pair_at(&mut session, &pins[0], &pins[2], "Signal");
    let before = session.snapshot().unwrap();
    apply(&mut session, crate::net_labels::SET, json!({"id":label,"name":"Renamed","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    assert_eq!(id_for(&session, &pins[2]), by_id(&before, id).negative);
    assert!(Arc::ptr_eq(&session.project().unwrap().net_registry.pairs, &before.net_registry.pairs));
    let renamed = session.snapshot().unwrap();

    let stub = connect(&mut session, &pins[3], &pins[4]);
    assert_eq!(id_for(&session, &pins[4]), by_id(&before, id).negative);
    let mut expected = (**by_id(&before, id)).clone();
    expected.state = PairState::NeedsReview { reason: "Member net endpoints changed; review endpoints.".into() };
    assert_eq!(**by_id(session.project().unwrap(), id), expected);
    let attached = session.snapshot().unwrap();
    round_trip(&session);
    // Undo keeps the allocation watermark, so compare the relationships rather than whole bytes.
    apply(&mut session, "edit.undo", json!({}));
    assert_eq!(session.project().unwrap().net_registry, renamed.net_registry);
    assert_eq!(by_id(session.project().unwrap(), id).state, PairState::Active {});
    apply(&mut session, "edit.redo", json!({}));
    assert_eq!(session.project().unwrap().net_registry, attached.net_registry);

    apply(&mut session, crate::DELETE_WIRE, json!({"wire":stub}));
    assert_eq!(id_for(&session, &pins[3]), expected.negative);
    assert!(Arc::ptr_eq(by_id(session.project().unwrap(), id), by_id(&attached, id)));
}

/// Resolving an ambiguous net onto a provisional branch preserves an existing review reason
/// on any pair already flagged for review without cloning the pair list.
#[test]
fn pair_resolve_ambiguity_preserves_existing_review_reason() {
    let (mut session, pins) = circuit(8, false);
    connect(&mut session, &pins[0], &pins[1]);
    let source = promote(&mut session, &pins[0]);
    connect(&mut session, &pins[0], &pins[2]);
    connect(&mut session, &pins[2], &pins[3]);
    connect(&mut session, &pins[0], &pins[4]);
    connect(&mut session, &pins[4], &pins[5]);
    let bridge = connect(&mut session, &pins[5], &pins[6]);
    connect(&mut session, &pins[6], &pins[7]);
    let selected = Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Selection::default()
    };
    apply(&mut session, crate::DELETE_ITEMS, json!({"items":selected}));
    let provisional = id_for(&session, &pins[2]);
    let other = id_for(&session, &pins[4]);
    let pair = new_pair_id().unwrap();
    apply(&mut session, CREATE_PAIR, json!({"pair":pair,"name":"BRANCH","positive":provisional,"negative":other}));

    apply(&mut session, crate::DELETE_WIRE, json!({"wire":bridge}));
    let split_reason = PairState::NeedsReview { reason: "A pair member net split.".into() };
    assert_eq!(by_id(session.project().unwrap(), pair).state, split_reason);
    let before_resolve = session.snapshot().unwrap();

    apply(&mut session, RESOLVE_AMBIGUITY, json!({"net":source,"anchor":pins[2]}));
    assert!(matches!(
        session.project().unwrap().net_registry.record(provisional).unwrap().state,
        State::Retired { reason: Retirement::Resolution, .. }
    ));
    assert!(Arc::ptr_eq(&session.project().unwrap().net_registry.pairs, &before_resolve.net_registry.pairs));
    assert_eq!(by_id(session.project().unwrap(), pair).state, split_reason);
}
