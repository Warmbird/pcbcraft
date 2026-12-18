use super::*;
use std::collections::BTreeMap;

fn pair(session: &mut Session) -> [SymbolPlacement; 2] {
    place_loose(session, 2, None);
    let a = session.project().unwrap().symbols()[0].clone();
    let owner = a.component_id();
    apply(session, PLACE_UNIT, json!({"component":owner,"unit":"b","x_nm":76_200_000,"y_nm":0}));
    [a, session.project().unwrap().symbols()[2].clone()]
}

fn params(session: &Session, a: &SymbolPlacement, b: &SymbolPlacement) -> Value {
    let slot = |s: &SymbolPlacement| json!({"part_instance":s.component_id(),"unit":s.unit_id()});
    json!({"a":slot(a),"b":slot(b),"expected_revision":session.revision()})
}

type DrawingPin = (String, Point, Option<String>);

/// Identify each net by the drawing ID, position and pin name, independent of owner and pad.
fn wire_signature(project: &Project) -> BTreeMap<String, Vec<DrawingPin>> {
    let graph = project.electrical_connectivity();
    let mut by_net = BTreeMap::<_, Vec<_>>::new();
    for symbol in project.symbols() {
        for (terminal, pin) in symbol.terminals().into_iter().zip(symbol.unit_definition().pins()) {
            if let Some(net) = graph.net_index_for(terminal) {
                by_net.entry(graph.net_name(net)).or_default().push((symbol.id(), symbol.position, pin.name.clone()));
            }
        }
    }
    by_net
}

/// U1A and U1B trade slots and physical pin numbers, not placements, wires or net identities.
#[test]
fn swap_units_keeps_quad_netlist_except_for_ownership() {
    let mut session = quad();
    let [a, b] = pair(&mut session);
    let untouched = session.project().unwrap().symbols()[1].clone();
    for (symbol, input, output) in [(&a, "5", "6"), (&b, "7", "8")] {
        apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbol.id(),"terminal":input},"to":{"symbol":symbol.id(),"terminal":output}}));
    }
    place_quad_footprints(&mut session, &[a.clone(), untouched.clone()]);
    apply(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    let endpoints = wire_signature(&before);
    assert_eq!(endpoints.len(), 2);
    let undo = session.undo.len();
    let revision = session.revision();
    let mut request = params(&session, &a, &b);
    request["dry_run"] = json!(true);
    let preview = session.execute(SWAP_UNITS, &request).unwrap();
    assert_eq!(preview["revision"], revision);
    assert_eq!(preview["changes"].as_array().unwrap().len(), 2);
    assert_eq!(preview["changes"][0]["remapped_terminals"], json!({"5":"7","6":"8"}));
    assert_eq!(preview["changes"][0]["pad_changes"][0], json!({"from_pin":"5","to_pin":"7","from_pads":["5"],"to_pads":["7"]}));
    assert_eq!(preview["changes"][1]["remapped_terminals"], json!({"7":"5","8":"6"}));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.undo.len(), undo);
    request["dry_run"] = json!(false);
    let result = session.execute(SWAP_UNITS, &request).unwrap();
    assert_eq!(result["changes"], preview["changes"]);
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(session.undo.len(), undo + 1);

    let after = session.snapshot().unwrap();
    assert!(Arc::ptr_eq(&before.components, &after.components));
    assert_eq!(after.symbols()[1], untouched);
    for (current, previous, slot) in [(&after.symbols()[0], &a, &b), (&after.symbols()[2], &b, &a)] {
        assert_eq!(current.id(), previous.id());
        assert_eq!(current.position, previous.position);
        assert_eq!(current.component_id(), slot.component_id());
        assert_eq!(current.unit_id(), slot.unit_id());
        assert_eq!(after.units[&(slot.component, slot.unit.clone())], previous.ordinal);
        assert_eq!(current.pins(), previous.pins());
    }
    assert_eq!(wire_signature(&after), endpoints);
    for (old, new) in before.wires().iter().zip(after.wires()) {
        assert_eq!(old.id(), new.id());
        assert_eq!(before.wire_path(old), after.wire_path(new));
    }
    assert_eq!(before.net_registry.records.len(), after.net_registry.records.len());
    for (old, new) in before.net_registry.records.iter().zip(after.net_registry.records.iter()) {
        assert_eq!((old.id, old.generated_number, &old.class_bindings), (new.id, new.generated_number, &new.class_bindings));
    }
    assert!(after.net_registry.has_records_proof(&after));
    assert_eq!(before.board.baseline, after.board.baseline);
    assert_eq!(before.board.footprints(), after.board.footprints());
    apply(&mut session, PREVIEW_UPDATE, json!({}));
    let delta = session.cached_board_update().unwrap();
    assert!(delta.can_apply);
    assert!(delta.changes.components.is_empty());
    assert_eq!(delta.changes.removed_nets.len(), 2);
    assert_eq!(delta.changes.added_nets.len(), 2);
    for old in &delta.changes.removed_nets {
        let new = delta.changes.added_nets.iter().find(|n| n.display_name == old.display_name).unwrap();
        assert_eq!(new.names, old.names);
        assert_eq!(new.terminals.len(), 2);
        if old.terminals[0].terminal == "5" {
            assert!(new.terminals.iter().all(|t| t.component == b.component));
            assert_eq!(new.terminals.iter().map(|t| t.terminal.as_str()).collect::<Vec<_>>(), ["7", "8"]);
        } else {
            assert!(new.terminals.iter().all(|t| t.component == a.component));
            assert_eq!(new.terminals.iter().map(|t| t.terminal.as_str()).collect::<Vec<_>>(), ["5", "6"]);
        }
    }
    let saved = encode_documents(after).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
}

/// Neither preview nor apply may publish any edit when the same request is refused.
fn refuse(session: &mut Session, mut request: Value, reason: &str) {
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    for dry in [true, false] {
        request["dry_run"] = json!(dry);
        let error = session.execute(SWAP_UNITS, &request).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(revision, session.revision());
        assert_eq!(history, (session.undo.len(), session.redo.len()));
    }
}

/// Changing a numbered wire's anchors requires identities even for nets outside the swap sheet.
#[test]
fn swap_units_refuses_unnumbered_net_on_another_sheet() {
    let mut session = quad();
    let [a, b] = pair(&mut session);
    apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":a.id(),"terminal":"5"},"to":{"symbol":a.id(),"terminal":"6"}}));
    let numbered = add_remote_net(&mut session);
    let mut request = params(&session, &a, &b);
    request["dry_run"] = json!(true);
    let preview = session.execute(SWAP_UNITS, &request).unwrap();
    assert_eq!(preview["changes"][0]["remapped_terminals"], json!({"5":"7","6":"8"}));

    reopen_without_remote_net_identity(&mut session, numbered);
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    assert_eq!(history, (1, 1));
    request["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        request["dry_run"] = json!(dry_run);
        assert_eq!(
            session.execute(SWAP_UNITS, &request),
            Err(CommandError::InvalidParams("Swap Units requires persisted net identities and numbers.".into()))
        );
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }
}

/// A well-formed but absent owner reaches placement lookup; malformed addresses never reach it.
#[test]
fn swap_units_validates_both_slot_addresses_at_the_object_id_limit() {
    let mut session = quad();
    let [a, b] = pair(&mut session);
    for side in ["a", "b"] {
        for (suffix, reason) in [
            ("9223372036854775807", "No placed unit"),
            ("9223372036854775808", "must contain a component-N"),
            ("18446744073709551616", "must contain a component-N"),
            ("01", "must contain a component-N"),
            ("1\n", "must contain a component-N"),
        ] {
            let mut request = params(&session, &a, &b);
            request[side]["part_instance"] = json!(format!("component-{suffix}"));
            refuse(&mut session, request, reason);
        }
        let mut request = params(&session, &a, &b);
        request[side]["unit"] = json!("b\n");
        refuse(&mut session, request, "must contain a component-N");
    }
}

/// Locking either unit protects the whole component.
#[test]
fn swap_units_refuses_owner_locks_and_terminal_intent_without_mutation() {
    let mut session = quad();
    let [a, b] = pair(&mut session);
    let sibling = session.project().unwrap().symbols()[1].clone();
    for (lock_target, reference) in [(&a, "U1"), (&b, "U1")] {
        let fields = |locked| json!({"symbol":lock_target.id(),"reference":reference,"value":"Quad amplifier","designator_locked":locked});
        apply(&mut session, SET_SYMBOL_FIELDS, fields(true));
        let request = params(&session, &a, &b);
        refuse(&mut session, request, "is locked");
        apply(&mut session, SET_SYMBOL_FIELDS, fields(false));
    }
    let mut stale = params(&session, &a, &b);
    stale["expected_revision"] = json!(session.revision() - 1);
    let revision = session.revision();
    assert_eq!(session.execute(SWAP_UNITS, &stale).unwrap_err(), CommandError::StaleRevision { current: revision });
    let same = params(&session, &sibling, &b);
    refuse(&mut session, same, "same part instance");
    let identical = params(&session, &a, &a);
    refuse(&mut session, identical, "two different units");
    let mut unplaced = params(&session, &a, &b);
    unplaced["b"]["unit"] = json!("d");
    refuse(&mut session, unplaced, "No placed unit");
    apply(&mut session, no_connect::SET, json!({"target":{"part":a.component_id(),"terminal":"5"},"marked":true}));
    let request = params(&session, &a, &b);
    refuse(&mut session, request, "no-connect mark");
    apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":b.id(),"terminal":"7"},"to":{"symbol":b.id(),"terminal":"3"}}));
    let request = params(&session, &b, &a);
    refuse(&mut session, request, "connected shared terminal");
}

/// A selected alternate stays with its physical terminal, so a selection on either swapped unit refuses
/// the exchange, while a selection on an unswapped unit of the same part does not.
#[test]
fn swap_units_refuses_selected_alternate_functions_on_swapped_units() {
    for (owner_index, terminal) in [(0, "5"), (1, "7")] {
        let mut session = quad_with_alternates(false, &["5", "7", "9"]);
        let [a, b] = pair(&mut session);
        let unswapped = json!({"target":{"part":a.component_id(),"terminal":"9"},"function":"ADC_IN"});
        apply(&mut session, crate::pin_functions::SET, unswapped);
        let mut dry = params(&session, &a, &b);
        dry["dry_run"] = json!(true);
        session.execute(SWAP_UNITS, &dry).unwrap();
        let owner = [&a, &b][owner_index].component_id();
        apply(&mut session, crate::pin_functions::SET, json!({"target":{"part":owner,"terminal":terminal},"function":"ADC_IN"}));
        let request = params(&session, &a, &b);
        refuse(&mut session, request, "alternate pin function");
    }
}

/// A whole-project command can exchange occupied slots across sheets without moving documents.
#[test]
fn swap_units_keeps_cross_sheet_placement_addresses() {
    let mut session = quad();
    let a = session.project().unwrap().symbols()[0].clone();
    let root = session.project().unwrap().sheet_target();
    apply(&mut session, sheets::CREATE_SHEET, json!({"name":"Remote"}));
    let remote = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, PLACE_UNIT, json!({"component":a.component_id(),"unit":"b","sheet":remote.id(),"x_nm":25_400_000,"y_nm":0}));
    let b = session.project().unwrap().for_sheet(remote).unwrap().symbols()[0].clone();
    for (symbol, sheet, input, output) in [(&a, root, "5", "6"), (&b, remote, "7", "8")] {
        apply(
            &mut session,
            CONNECT_PINS,
            json!({"sheet":sheet.id(),
            "from":{"symbol":symbol.id(),"terminal":input},"to":{"symbol":symbol.id(),"terminal":output}}),
        );
    }
    let before = session.snapshot().unwrap();
    let request = params(&session, &a, &b);
    let report = session.execute(SWAP_UNITS, &request).unwrap();
    assert_eq!(report["changes"][0]["sheet"], json!(root.id()));
    assert_eq!(report["changes"][1]["sheet"], json!(remote.id()));
    let after = session.snapshot().unwrap();
    for (sheet, source, target) in [(root, a, b.clone()), (remote, b, before.symbols()[0].clone())] {
        let old = before.for_sheet(sheet).unwrap();
        let new = after.for_sheet(sheet).unwrap();
        assert_eq!(new.symbols()[0].id(), source.id());
        assert_eq!(new.symbols()[0].component_id(), target.component_id());
        assert_eq!(wire_signature(&old), wire_signature(&new));
        assert_eq!(new.symbols()[0].unit_id(), target.unit_id());
        assert_eq!(old.wire_path(&old.wires()[0]), new.wire_path(&new.wires()[0]));
    }
}

/// The same artwork cannot confer electrical equivalence.
#[test]
fn swap_units_requires_matching_explicit_groups() {
    for other in [Value::Null, json!("other")] {
        let mut doc = quad_document(false);
        if other.is_null() {
            for unit in doc["units"].as_array_mut().unwrap() {
                unit.as_object_mut().unwrap().remove("swap_group");
            }
        } else {
            doc["units"][1]["swap_group"] = other;
        }
        let mut session = session_with_symbol(&doc.to_string());
        let [a, b] = pair(&mut session);
        let request = params(&session, &a, &b);
        refuse(&mut session, request, "explicitly declare");
    }
}

/// Equal symbol identity is insufficient if the occupied slots have different pin roles.
#[test]
fn swap_units_refuses_different_pin_roles() {
    let mut doc: Value = serde_json::from_str(SYMBOL).unwrap();
    for unit in doc["units"].as_array_mut().unwrap() {
        unit["swap_group"] = json!("amps");
    }
    let mut session = session_with_symbol(&doc.to_string());
    let [a, b] = pair(&mut session);
    let request = params(&session, &a, &b);
    refuse(&mut session, request, "equivalent pin roles");
}

/// A shared physical terminal that would change pin number reports that shared terminal rather than
/// a role or geometry mismatch, in both directions and whether wired or unwired.
#[test]
fn swap_units_refuses_renumbered_shared_terminal_with_pin_number() {
    let mut doc = quad_document(false);
    let units = doc["units"].as_array_mut().unwrap();
    units.truncate(3);
    units[2]["pins"][0]["terminal"] = json!("5");
    doc["terminals"].as_array_mut().unwrap().retain(|terminal| matches!(terminal["id"].as_str(), Some("3" | "4" | "5" | "6" | "7" | "8" | "10")));
    let mut session = session_with_symbol(&doc.to_string());
    let [a, b] = pair(&mut session);
    apply(&mut session, PLACE_UNIT, json!({"component":a.component_id(),"unit":"c","x_nm":127_000_000,"y_nm":0}));
    for (first, second) in [(&a, &b), (&b, &a)] {
        let request = params(&session, first, second);
        refuse(&mut session, request, "Shared terminal 5");
    }
    apply(&mut session, CONNECT_PINS, json!({"from":{"symbol":a.id(),"terminal":"5"},"to":{"symbol":a.id(),"terminal":"6"}}));
    for (first, second) in [(&a, &b), (&b, &a)] {
        let request = params(&session, first, second);
        refuse(&mut session, request, "Shared terminal 5");
    }
}

/// A newer revision with otherwise identical drawings is not the same pinned definition.
#[test]
fn swap_units_refuses_different_pinned_revision() {
    let mut session = quad();
    let [a, b] = pair(&mut session);
    let mut revised = quad_document(false);
    revised["revision"] = json!(2);
    session
        .execute(
            library::sources::LOAD,
            &json!({"source":"units-next", "documents": {
                "library.json":r#"{"format":"pcbcraft-library/1","id":"units","name":"Unit tests","license":"MIT OR Apache-2.0"}"#,
                "symbols/dual-next.json":revised.to_string(),
            }}),
        )
        .unwrap();
    let digest = library::sources::symbol_digest(&session.libraries.symbol("units", "dual-amplifier", 2).unwrap()).unwrap();
    apply(
        &mut session,
        PLACE_SYMBOL,
        json!({"library":"units","definition":"dual-amplifier","definition_revision":2,
        "definition_digest":digest,"x_nm":127_000_000,"y_nm":0}),
    );
    let other = session.project().unwrap().symbols().last().unwrap().clone();
    let request = params(&session, &a, &other);
    refuse(&mut session, request, "same part instance");
    let mut same = params(&session, &a, &b);
    same["dry_run"] = json!(true);
    let preview = session.execute(SWAP_UNITS, &same).unwrap();
    same["dry_run"] = json!(false);
    assert_eq!(session.execute(SWAP_UNITS, &same).unwrap()["changes"], preview["changes"]);
}

/// The same placed pair is refused before baseline adoption and succeeds immediately after it.
#[test]
fn swap_units_requires_accepted_baseline_for_placed_footprints() {
    let mut session = quad();
    let [a, b] = pair(&mut session);
    let untouched = session.project().unwrap().symbols()[1].clone();
    place_quad_footprints(&mut session, &[a.clone(), untouched]);
    let request = params(&session, &a, &b);
    refuse(&mut session, request, "Initialize the board update baseline");
    apply(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let mut request = params(&session, &a, &b);
    request["dry_run"] = json!(true);
    let before = session.snapshot().unwrap();
    let preview = session.execute(SWAP_UNITS, &request).unwrap();
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    request["dry_run"] = json!(false);
    assert_eq!(session.execute(SWAP_UNITS, &request).unwrap()["changes"], preview["changes"]);
}

/// A worker's result cannot commit after edits, Undo or replacing the session with the same file.
#[test]
fn swap_units_prepared_result_requires_its_original_session_and_revision() {
    let mut session = quad();
    let [a, b] = pair(&mut session);
    let before = session.snapshot().unwrap();
    let mut foreign = Session::default();
    foreign.open_snapshot(before);
    let request = params(&session, &a, &b);
    let ready = session.unit_swap_job(&request).unwrap().prepare().unwrap();
    let second_ready = session.unit_swap_job(&request).unwrap().prepare().unwrap();
    let foreign_root = foreign.snapshot().unwrap();
    assert_eq!(foreign.finish_unit_swap(ready, true), Err(CommandError::StaleRevision { current: foreign.revision() }));
    assert!(Arc::ptr_eq(&foreign_root, &foreign.snapshot().unwrap()));
    let third_ready = session.unit_swap_job(&request).unwrap().prepare().unwrap();
    session.finish_unit_swap(second_ready, true).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let root = session.snapshot().unwrap();
    assert_eq!(session.finish_unit_swap(third_ready, true), Err(CommandError::StaleRevision { current: session.revision() }));
    assert!(Arc::ptr_eq(&root, &session.snapshot().unwrap()));
}

/// A read-only session refuses a valid swap, including its dry run and the detached preparation
/// used by the desktop editor, without changing the open project.
#[test]
fn swap_units_is_refused_in_a_read_only_session() {
    let mut editor = quad();
    let [a, b] = pair(&mut editor);
    let project = editor.snapshot().unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let before = reader.inspect();
    let mut request = params(&reader, &a, &b);
    for dry_run in [true, false] {
        request["dry_run"] = json!(dry_run);
        let executed = reader.execute(SWAP_UNITS, &request).unwrap_err();
        let applied = reader.apply(SWAP_UNITS, &request).unwrap_err();
        let Err(prepared) = reader.unit_swap_job(&request) else { panic!("read-only session prepared a unit swap") };
        for error in [executed, applied, prepared] {
            assert_eq!(error.code(), error_codes::ErrorCode::OutOfScope, "{error}");
            assert_eq!(error.details(), json!({"command":SWAP_UNITS,"scope":"read_only"}));
        }
    }
    assert_eq!(reader.inspect(), before);
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
}

/// Both unchanged-registry paths in `rekey_nets` (unwired swaps and label-anchored wired swaps)
/// refresh `net_records_proof` on the published snapshot so differential-pair commands stay live.
#[test]
fn swap_units_preserves_net_records_proof_for_pair_edits() {
    for wired in [false, true] {
        let mut session = quad();
        let [a, b] = pair(&mut session);
        let pin = |symbol: &SymbolPlacement, number: &str| symbol.terminals().into_iter().find(|t| t.number() == number).unwrap();
        let p_a = session.project().unwrap().terminal_position(pin(&a, "5")).unwrap();
        let p_b = session.project().unwrap().terminal_position(pin(&b, "7")).unwrap();
        apply(&mut session, crate::net_labels::ADD, json!({"name":"SIG_P","style":"local","x_nm":p_a.x_nm,"y_nm":p_a.y_nm + 50_800_000}));
        apply(&mut session, crate::net_labels::ADD, json!({"name":"SIG_N","style":"local","x_nm":p_b.x_nm,"y_nm":p_b.y_nm + 50_800_000}));
        if wired {
            let labels: Vec<u64> = session.project().unwrap().net_labels().iter().map(|label| label.id).collect();
            assert_eq!(labels.len(), 2);
            apply(
                &mut session,
                DRAW_WIRE,
                json!({"from":{"net_label":format!("net-label-{}", labels[0])},"to":{"symbol":a.id(),"terminal":"5"},"bends":[]}),
            );
            apply(
                &mut session,
                DRAW_WIRE,
                json!({"from":{"net_label":format!("net-label-{}", labels[1])},"to":{"symbol":b.id(),"terminal":"7"},"bends":[]}),
            );
        }
        let before = session.snapshot().unwrap();
        assert_eq!(before.net_registry.records.len(), 2);
        assert!(before.net_registry.records.iter().all(|record| record.primary.kind == nets::AnchorKind::Label && record.fallbacks.is_empty()));
        let graph = before.electrical_connectivity();
        assert_eq!(graph.net_index_for(pin(&a, "5")).is_some(), wired);
        assert_eq!(graph.net_index_for(pin(&b, "7")).is_some(), wired);

        let mut request = params(&session, &a, &b);
        request["dry_run"] = json!(false);
        session.execute(SWAP_UNITS, &request).unwrap();

        let after = session.snapshot().unwrap();
        assert!(Arc::ptr_eq(&before.net_registry, &after.net_registry));
        assert!(!Arc::ptr_eq(&before.sheets, &after.sheets));
        assert!(!Arc::ptr_eq(&before.units, &after.units));
        assert!(after.net_registry.has_records_proof(&after));

        let pair_id = nets::new_pair_id().unwrap();
        let mut create = json!({
            "pair": pair_id,
            "name": "USB_D",
            "positive": after.net_registry.records[0].id,
            "negative": after.net_registry.records[1].id,
            "expected_revision": session.revision(),
            "dry_run": true,
        });
        session.execute(nets::CREATE_PAIR, &create).unwrap();
        create["dry_run"] = json!(false);
        session.execute(nets::CREATE_PAIR, &create).unwrap();
        let paired = session.snapshot().unwrap();
        assert_eq!(paired.differential_pairs().len(), 1);
        assert_eq!(paired.differential_pairs()[0].id, pair_id);
    }
}
