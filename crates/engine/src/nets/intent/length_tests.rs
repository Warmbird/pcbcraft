//! Authored minimum and maximum net lengths: one shared command with a dry run and one undo step,
//! sparse inspection, strict validation and saved round trips.

use super::{INSPECT, LengthKind, MAX_LENGTH_NM, SET};
use crate::persistence::{CURRENT_PROJECT_FORMAT, Documents, ENTRY_POINT, LENGTH_LIMITS_PROJECT_FORMAT, decode_documents, encode_documents};
use crate::{
    CommandError, Session, net_classes, net_labels,
    nets::{AnchorKind, NetAddress},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Author every fixture object using the existing revision-checked Session path.
fn apply(session: &mut Session, command: &str, mut args: Value) {
    args["expected_revision"] = json!(session.revision());
    session.apply(command, &args).unwrap();
}

/// A schematic-only project with one named net, returning the session and the net's target.
fn named_net() -> (Session, NetAddress, Value) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    apply(&mut session, net_labels::ADD, json!({"name":"CLK","style":"local","x_nm":0,"y_nm":0}));
    let project = session.project().unwrap();
    let label = project.net_labels().iter().find(|label| label.name == "CLK").unwrap();
    let net = project.net_registry.records.iter().find(|r| r.primary.kind == AnchorKind::Label && r.primary.object == label.id).unwrap().id;
    let address = NetAddress { project: project.id(), scope: project.net_scope(), net };
    (session, address, json!({"kind":"net","address":address}))
}

/// Supply a request against the session's current revision.
fn request(session: &Session, target: &Value, intent: &Value) -> Value {
    json!({"version":1,"expected_revision":session.revision(),"target":target,"intent":intent})
}

/// Query authored data through the shared command adapter.
fn inspect(session: &mut Session, target: &Value) -> Value {
    session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap()["intent"].clone()
}

/// Both limits are set, previewed, inspected and undone through the one shared command. The
/// reply lists a limit only when it is authored, beside the explicit null working voltage.
#[test]
fn length_limits_set_preview_inspect_and_undo() {
    let (mut session, _, target) = named_net();
    let unset = json!({"working_voltage":null});
    assert_eq!(inspect(&mut session, &target), unset);
    let limits = json!({"min_length_nm":20_000_000,"max_length_nm":25_000_000});
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let undo = session.undo.len();
    let mut preview = request(&session, &target, &limits);
    preview["dry_run"] = json!(true);
    assert_eq!(session.apply(SET, &preview).unwrap(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.undo.len(), undo);

    assert_eq!(session.apply(SET, &request(&session, &target, &limits)).unwrap(), revision + 1);
    assert_eq!(session.undo.len(), undo + 1);
    let both = json!({"working_voltage":null,"min_length_nm":20_000_000,"max_length_nm":25_000_000});
    assert_eq!(inspect(&mut session, &target), both);
    let edited = session.snapshot().unwrap();
    assert_eq!(session.apply(SET, &request(&session, &target, &limits)).unwrap(), revision + 1, "an equal write changes nothing");
    assert!(Arc::ptr_eq(&edited, &session.snapshot().unwrap()));

    let max_only = json!({"max_length_nm":30_000_000,"min_length_nm":null});
    session.apply(SET, &request(&session, &target, &max_only)).unwrap();
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":null,"max_length_nm":30_000_000}));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(inspect(&mut session, &target), both);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(inspect(&mut session, &target), unset);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(inspect(&mut session, &target), both);

    let voltage = json!({"magnitude":{"value":"3.3","unit":"V"},"basis":"dc","reference":{"kind":"earth"}});
    let together = json!({"working_voltage":voltage,"max_length_nm":MAX_LENGTH_NM});
    session.apply(SET, &request(&session, &target, &together)).unwrap();
    assert_eq!(inspect(&mut session, &target)["max_length_nm"], MAX_LENGTH_NM);
    assert_eq!(inspect(&mut session, &target)["working_voltage"]["magnitude"]["value"], "3.3");
    session.apply(SET, &request(&session, &target, &json!({"min_length_nm":null,"max_length_nm":null}))).unwrap();
    assert_eq!(inspect(&mut session, &target), unset);
}

/// Out-of-range, inverted, fractional, textual and class-owned limits are refused without
/// changing the snapshot or either history stack. Equal limits ask for one exact length.
#[test]
fn invalid_length_limits_are_refused_without_mutation() {
    let (mut session, address, target) = named_net();
    apply(&mut session, net_classes::CREATE, json!({"name":"Clock class","rules":{}}));
    let class = session.project().unwrap().net_classes().definitions[0].id;
    let class_target = json!({"kind":"net_class","project":address.project,"class":class});
    let before = session.snapshot().unwrap();
    let history = (session.undo.len(), session.redo.len());
    for (owner, intent) in [
        (&target, json!({"max_length_nm":0})),
        (&target, json!({"min_length_nm":-1})),
        (&target, json!({"max_length_nm":MAX_LENGTH_NM + 1})),
        (&target, json!({"min_length_nm":25_000_001,"max_length_nm":25_000_000})),
        (&target, json!({"max_length_nm":25.5})),
        (&target, json!({"max_length_nm":"25000000"})),
        (&target, json!({"length_nm":25_000_000})),
        (&class_target, json!({"max_length_nm":25_000_000})),
    ] {
        let args = request(&session, owner, &intent);
        assert!(matches!(session.apply(SET, &args), Err(CommandError::InvalidParams(_))), "{intent}");
        let mut preview = args.clone();
        preview["dry_run"] = json!(true);
        assert!(matches!(session.apply(SET, &preview), Err(CommandError::InvalidParams(_))), "{intent}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }
    let exact = json!({"min_length_nm":25_000_000,"max_length_nm":25_000_000});
    session.apply(SET, &request(&session, &target, &exact)).unwrap();
    assert_eq!(inspect(&mut session, &target)["min_length_nm"], 25_000_000);
}

/// A scoped patch validates against the surviving bound and never clears the voltage.
#[test]
fn length_limits_patch_validates_against_the_retained_bound() {
    let (mut session, _, target) = named_net();
    let voltage = json!({"magnitude":{"value":"3.3","unit":"V"},"basis":"dc","reference":{"kind":"earth"}});
    let initial = json!({"working_voltage":voltage,"max_length_nm":25});
    session.apply(SET, &request(&session, &target, &initial)).unwrap();
    let before = session.snapshot().unwrap();
    let mut patch = request(&session, &target, &json!({"min_length_nm":26}));
    patch["only"] = json!("length_limits");
    assert!(session.apply(SET, &patch).is_err());
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    patch["intent"]["min_length_nm"] = json!(25);
    session.apply(SET, &patch).unwrap();
    patch["intent"] = json!({"max_length_nm":null});
    assert!(session.apply(SET, &patch).is_err(), "stale edit");
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":voltage,"min_length_nm":25,"max_length_nm":25}));
    patch["expected_revision"] = json!(session.revision());
    session.apply(SET, &patch).unwrap();
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":voltage,"min_length_nm":25}));
}

/// The net's saved registry record, in the schematic-only project's entry document.
fn saved_record(docs: &Documents, net: uuid::Uuid) -> Value {
    let document: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    document["schematic_instances"]["net_registry"]["records"].as_array().unwrap().iter().find(|record| record["id"] == json!(net)).unwrap().clone()
}

/// Replace one saved value and return the altered documents.
fn altered(docs: &Documents, change: impl FnOnce(&mut Value)) -> Documents {
    let mut document: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    change(&mut document);
    let mut result = docs.clone();
    result.insert(ENTRY_POINT.into(), serde_json::to_vec(&document).unwrap());
    result
}

/// Check the named failure, not merely that decoding failed.
fn refused(docs: &Documents, reason: &str) {
    let error = decode_documents(docs).unwrap_err();
    assert!(error.contains(reason), "expected {reason:?}, got {error:?}");
}

/// Limits are saved as named integers on the net's record and reopen byte for byte. Saved
/// nulls, out-of-range or inverted limits and limits on a class are refused.
#[test]
fn saved_length_limits_round_trip_and_refuse_invalid_values() {
    let (mut session, address, target) = named_net();
    apply(&mut session, net_classes::CREATE, json!({"name":"Clock class","rules":{}}));
    let without = encode_documents(session.snapshot().unwrap()).unwrap();
    session.apply(SET, &request(&session, &target, &json!({"min_length_nm":1,"max_length_nm":25_000_000}))).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(saved_record(&saved, address.net)["authored_intent"], json!({"min_length_nm":1,"max_length_nm":25_000_000}));
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(inspect(&mut reader, &target), json!({"working_voltage":null,"min_length_nm":1,"max_length_nm":25_000_000}));

    let record = |change: fn(&mut Value)| {
        altered(&saved, |document| {
            let records = document["schematic_instances"]["net_registry"]["records"].as_array_mut().unwrap();
            change(&mut records.iter_mut().find(|record| record["id"] == json!(address.net)).unwrap()["authored_intent"]);
        })
    };
    refused(&record(|intent| intent["max_length_nm"] = Value::Null), "invalid type");
    refused(&record(|intent| intent["max_length_nm"] = json!("25000000")), "invalid type");
    refused(&record(|intent| intent["max_length_nm"] = json!(0)), "canonical");
    refused(&record(|intent| intent["max_length_nm"] = json!(MAX_LENGTH_NM + 1)), "canonical");
    refused(&record(|intent| intent["min_length_nm"] = json!(25_000_001)), "canonical");
    refused(
        &altered(&saved, |document| document["net_classes"]["definitions"][0]["authored_intent"] = json!({"max_length_nm":25_000_000})),
        "belong to a net",
    );

    session.apply(SET, &request(&session, &target, &json!({"min_length_nm":null,"max_length_nm":null}))).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), without, "clearing the limits restores the earlier bytes");
}

/// The rule kinds catalogue lists both limits with their authoring command and range.
#[test]
fn rule_kinds_list_both_length_limits() {
    let (mut session, _, _) = named_net();
    let reply = session.execute(crate::design_rules::KINDS, &json!({})).unwrap();
    for kind in [LengthKind::Minimum, LengthKind::Maximum] {
        let row = reply["kinds"].as_array().unwrap().iter().find(|row| row["kind"] == kind.as_str()).unwrap();
        assert_eq!(
            row,
            &json!({"kind":kind.as_str(),"owner":"electrical_intent","targets":["net"],"unit":"nm","minimum":1,
                "maximum":MAX_LENGTH_NM,"authoring_command":SET})
        );
    }
}

/// Place unnamed resistor terminals through the shared command path.
fn pin_circuit(count: usize) -> (Session, Vec<Value>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let mut pins = Vec::new();
    for index in 0..count {
        apply(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":index as i64 * 25_400_000,"y_nm":0}));
        pins.push(json!({"symbol":session.project().unwrap().symbols().last().unwrap().id(),"terminal":"1"}));
    }
    (session, pins)
}

/// Connect two terminals and return the new wire ID.
fn wire(session: &mut Session, a: &Value, b: &Value) -> String {
    apply(session, crate::CONNECT_PINS, json!({"from":a,"to":b}));
    session.project().unwrap().wires().last().unwrap().id()
}

/// Promote one terminal's network and return its persistent net target.
fn promoted(session: &mut Session, pin: &Value) -> Value {
    apply(session, crate::nets::PROMOTE, json!({"anchor":pin}));
    let project = session.project().unwrap();
    let graph = crate::nets::graph::Graph::build(project).unwrap();
    let network = graph.network(&graph.target(project.sheet_target(), pin).unwrap());
    let net = project
        .net_registry
        .records
        .iter()
        .find(|record| matches!(record.state, crate::nets::State::Active {}) && graph.network(&record.primary) == network)
        .unwrap()
        .id;
    json!({"kind":"net","address":NetAddress { project: project.id(), scope: project.net_scope(), net }})
}

/// Length limits follow the same split, ambiguous-split and merge review rules as working
/// voltage: splits that keep the net's UUID flag `net_split`, merges retire the net and flag
/// `net_merged`, ambiguous splits flag `net_ambiguous`, reaffirming clears a split review in
/// one undo step, and saved `length_splits_seen` cannot exceed registry lineage or appear
/// without limits.
#[test]
fn length_limits_follow_split_ambiguous_and_merge_review_rules() {
    let report = |session: &mut Session, target: &Value| session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap();
    let review = |reasons: Value| json!({"source":"authored_on_net","verification":"unverified","review":"needs_review","reasons":reasons});
    let current = json!({"source":"authored_on_net","verification":"unverified","review":"current","reasons":[]});
    let limits = json!({"max_length_nm":25_000_000});

    let (mut session, pins) = pin_circuit(4);
    wire(&mut session, &pins[0], &pins[1]);
    let middle = wire(&mut session, &pins[1], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    let target = promoted(&mut session, &pins[0]);
    let net: uuid::Uuid = serde_json::from_value(target["address"]["net"].clone()).unwrap();
    session.apply(SET, &request(&session, &target, &limits)).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], current);
    let unsplit = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(!saved_record(&unsplit, net)["authored_intent"].to_string().contains("splits_seen"));

    let with_splits = |docs: &Documents, splits: u32| {
        altered(docs, |document| {
            let records = document["schematic_instances"]["net_registry"]["records"].as_array_mut().unwrap();
            let record = records.iter_mut().find(|record| record["id"] == json!(net)).unwrap();
            record["authored_intent"]["length_splits_seen"] = json!(splits);
        })
    };
    refused(&with_splits(&unsplit, 1), "more net splits than the local net registry");
    refused(
        &altered(&unsplit, |document| {
            let records = document["schematic_instances"]["net_registry"]["records"].as_array_mut().unwrap();
            let record = records.iter_mut().find(|record| record["id"] == json!(net)).unwrap();
            record["authored_intent"] = json!({"length_splits_seen":1});
        }),
        "canonical",
    );

    apply(&mut session, crate::DELETE_WIRE, json!({"wire":middle}));
    assert!(matches!(session.project().unwrap().net_registry.record(net).unwrap().state, crate::nets::State::Active {}));
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_split"])));
    let split = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&split).unwrap());
    assert_eq!(report(&mut reader, &target)["requirement"], review(json!(["net_split"])));
    refused(&with_splits(&split, 2), "more net splits than the local net registry");

    let revision = session.revision();
    session.apply(SET, &request(&session, &target, &limits)).unwrap();
    assert_eq!(session.revision(), revision + 1, "reaffirming after split is one undo step");
    assert_eq!(report(&mut session, &target)["requirement"], current);
    session.apply(SET, &request(&session, &target, &limits)).unwrap();
    assert_eq!(session.revision(), revision + 1, "an already reviewed limit is a no-op");
    let reviewed = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&reviewed).unwrap());
    assert_eq!(report(&mut reader, &target)["requirement"], current);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_split"])));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], current);

    wire(&mut session, &pins[1], &pins[2]);
    assert!(matches!(session.project().unwrap().net_registry.record(net).unwrap().state, crate::nets::State::Retired { .. }));
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_merged"])));
    assert!(matches!(session.apply(SET, &request(&session, &target, &limits)), Err(CommandError::Unavailable(_))));
    assert!(matches!(session.apply(SET, &request(&session, &target, &json!({}))), Err(CommandError::Unavailable(_))));
    session.apply(SET, &request(&session, &target, &json!({"min_length_nm":null,"max_length_nm":null}))).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], Value::Null);

    let (mut session, pins) = pin_circuit(6);
    wire(&mut session, &pins[0], &pins[1]);
    let target = promoted(&mut session, &pins[0]);
    wire(&mut session, &pins[0], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    wire(&mut session, &pins[0], &pins[4]);
    wire(&mut session, &pins[4], &pins[5]);
    session.apply(SET, &request(&session, &target, &limits)).unwrap();
    let selected = crate::selection::Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Default::default()
    };
    apply(&mut session, crate::DELETE_ITEMS, json!({"items":selected}));
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_ambiguous"])));
    assert!(matches!(session.apply(SET, &request(&session, &target, &limits)), Err(CommandError::Unavailable(_))));
    assert!(matches!(session.apply(SET, &request(&session, &target, &json!({}))), Err(CommandError::Unavailable(_))));
    session.apply(SET, &request(&session, &target, &json!({"min_length_nm":null,"max_length_nm":null}))).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], Value::Null);
}

/// Section-scoped updates (`only: "working_voltage"` / `"length_limits"`) preserve the other
/// section's values and split-review baseline across save/reopen, permit clearing one section on
/// retired and ambiguous nets without allowing new historical values, and refuse cross-section
/// or invalid section parameters without mutation.
#[test]
fn section_scoped_updates_preserve_review_baselines_and_allow_partial_historical_clears() {
    let report = |session: &mut Session, target: &Value| session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap();
    let review = |reasons: Value| json!({"source":"authored_on_net","verification":"unverified","review":"needs_review","reasons":reasons});
    let current = json!({"source":"authored_on_net","verification":"unverified","review":"current","reasons":[]});
    let voltage = json!({"magnitude":{"value":"3.3","unit":"V"},"basis":"dc","reference":{"kind":"earth"}});
    let only_req = |session: &Session, target: &Value, only: &str, intent: &Value| json!({"version":1,"expected_revision":session.revision(),"target":target,"only":only,"intent":intent});

    // 1. Length-only split survivor: adding voltage with `only: "working_voltage"` must preserve
    //    `length_splits_seen` and keep `net_split` across save/reopen until length limits are
    //    explicitly reviewed.
    let (mut session, pins) = pin_circuit(4);
    wire(&mut session, &pins[0], &pins[1]);
    let middle = wire(&mut session, &pins[1], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    let target = promoted(&mut session, &pins[0]);
    session.apply(SET, &request(&session, &target, &json!({"min_length_nm":10_000_000,"max_length_nm":25_000_000}))).unwrap();
    apply(&mut session, crate::DELETE_WIRE, json!({"wire":middle}));
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_split"])));

    let revision = session.revision();
    let mut preview = only_req(&session, &target, "working_voltage", &json!({"working_voltage":voltage}));
    preview["dry_run"] = json!(true);
    assert_eq!(session.apply(SET, &preview).unwrap(), revision);
    assert_eq!(inspect(&mut session, &target)["working_voltage"], Value::Null);

    assert_eq!(session.apply(SET, &only_req(&session, &target, "working_voltage", &json!({"working_voltage":voltage}))).unwrap(), revision + 1);
    let after = report(&mut session, &target);
    assert_eq!(after["intent"], json!({"working_voltage":voltage,"min_length_nm":10_000_000,"max_length_nm":25_000_000}));
    assert_eq!(after["requirement"], review(json!(["net_split"])), "voltage-only update must not silently reaffirm split length limits");
    assert_eq!(session.project().unwrap().inspect_working_voltage_requirement(&target).unwrap(), current);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let reopened_report = report(&mut reopened, &target);
    assert_eq!((&reopened_report["intent"], &reopened_report["requirement"]), (&after["intent"], &after["requirement"]));

    // Explicitly reviewing length limits clears `net_split` while keeping working voltage intact.
    session.apply(SET, &only_req(&session, &target, "length_limits", &json!({"min_length_nm":10_000_000,"max_length_nm":25_000_000}))).unwrap();
    assert_eq!(report(&mut session, &target)["requirement"], current);
    assert_eq!(inspect(&mut session, &target)["working_voltage"], voltage);

    // 2. Cross-section keys, class-owned length-only updates, and invalid `only` values are
    //    refused without changing snapshot or history.
    apply(&mut session, net_classes::CREATE, json!({"name":"Class","rules":{}}));
    let project = session.project().unwrap();
    let class_target = json!({"kind":"net_class","project":project.id(),"class":project.net_classes().definitions[0].id});
    let before = session.snapshot().unwrap();
    let history = (session.undo.len(), session.redo.len());
    for bad in [
        only_req(&session, &target, "working_voltage", &json!({"working_voltage":null,"max_length_nm":null})),
        only_req(&session, &target, "working_voltage", &json!({"max_length_nm":25_000_000})),
        only_req(&session, &target, "length_limits", &json!({"working_voltage":null,"max_length_nm":25_000_000})),
        only_req(&session, &target, "length_limits", &json!({"working_voltage":voltage})),
        only_req(&session, &class_target, "length_limits", &json!({})),
        json!({"version":1,"expected_revision":session.revision(),"target":target,"only":null,"intent":{}}),
        json!({"version":1,"expected_revision":session.revision(),"target":target,"only":"all","intent":{}}),
    ] {
        assert!(matches!(session.apply(SET, &bad), Err(CommandError::InvalidParams(_))), "{bad}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }

    // 3. Retired (merged) net with mixed intent: clearing only voltage retains unchanged
    //    historical length limits and review state; declaring any new value is refused.
    wire(&mut session, &pins[1], &pins[2]);
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_merged"])));
    assert!(matches!(
        session.apply(SET, &only_req(&session, &target, "working_voltage", &json!({"working_voltage":voltage}))),
        Err(CommandError::Unavailable(_))
    ));
    assert!(matches!(
        session.apply(SET, &only_req(&session, &target, "length_limits", &json!({"max_length_nm":25_000_000}))),
        Err(CommandError::Unavailable(_))
    ));
    let rev = session.revision();
    assert_eq!(session.apply(SET, &only_req(&session, &target, "working_voltage", &json!({"working_voltage":null}))).unwrap(), rev + 1);
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":null,"min_length_nm":10_000_000,"max_length_nm":25_000_000}));
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_merged"])));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(inspect(&mut session, &target)["working_voltage"], voltage);
    session.apply(SET, &only_req(&session, &target, "length_limits", &json!({}))).unwrap();
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":voltage}));
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_merged"])));

    // 4. Ambiguous net with mixed intent: clearing only voltage retains unchanged historical
    //    length limits and `net_ambiguous` review state, and Undo restores both.
    let (mut session, pins) = pin_circuit(6);
    wire(&mut session, &pins[0], &pins[1]);
    let target = promoted(&mut session, &pins[0]);
    wire(&mut session, &pins[0], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    wire(&mut session, &pins[0], &pins[4]);
    wire(&mut session, &pins[4], &pins[5]);
    session.apply(SET, &request(&session, &target, &json!({"working_voltage":voltage,"max_length_nm":25_000_000}))).unwrap();
    let selected = crate::selection::Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Default::default()
    };
    apply(&mut session, crate::DELETE_ITEMS, json!({"items":selected}));
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_ambiguous"])));
    assert!(matches!(
        session.apply(SET, &only_req(&session, &target, "working_voltage", &json!({"working_voltage":voltage}))),
        Err(CommandError::Unavailable(_))
    ));
    let rev = session.revision();
    assert_eq!(session.apply(SET, &only_req(&session, &target, "working_voltage", &json!({"working_voltage":null}))).unwrap(), rev + 1);
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":null,"max_length_nm":25_000_000}));
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_ambiguous"])));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":voltage,"max_length_nm":25_000_000}));
}

/// Current and temperature-rise sizing targets share the electrical intent record with length
/// limits: scoped length edits preserve sizing and its split-review baseline, scoped
/// voltage/sizing edits preserve length limits and their split-review baseline, and cross-section
/// sizing keys are refused on length-only updates.
#[test]
fn length_limits_preserve_sizing_targets_and_review_baselines() {
    let report = |session: &mut Session, target: &Value| session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap();
    let review = |reasons: Value| json!({"source":"authored_on_net","verification":"unverified","review":"needs_review","reasons":reasons});
    let current = json!({"source":"authored_on_net","verification":"unverified","review":"current","reasons":[]});
    let only_req = |session: &Session, target: &Value, only: &str, intent: &Value| json!({"version":1,"expected_revision":session.revision(),"target":target,"only":only,"intent":intent});

    let (mut session, pins) = pin_circuit(4);
    wire(&mut session, &pins[0], &pins[1]);
    let middle = wire(&mut session, &pins[1], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    let target = promoted(&mut session, &pins[0]);

    let current_a = json!({"value":"2.5","unit":"A"});
    let rise_k = json!({"value":"10","unit":"K"});
    let initial = json!({
        "working_voltage": null,
        "maximum_continuous_current": current_a,
        "allowed_temperature_rise": rise_k,
        "max_length_nm": 25_000_000
    });
    session.apply(SET, &request(&session, &target, &initial)).unwrap();
    assert_eq!(inspect(&mut session, &target), initial);

    // Cross-section sizing keys are refused on a `length_limits`-only update without mutation.
    let bad = only_req(&session, &target, "length_limits", &json!({"maximum_continuous_current":current_a,"max_length_nm":20_000_000}));
    assert!(matches!(session.apply(SET, &bad), Err(CommandError::InvalidParams(_))));
    assert_eq!(inspect(&mut session, &target), initial);

    // Split the owning net so both sizing and length limits need review.
    apply(&mut session, crate::DELETE_WIRE, json!({"wire":middle}));
    assert_eq!(report(&mut session, &target)["requirement"], review(json!(["net_split"])));

    // Updating length limits via `only: "length_limits"` preserves sizing and keeps `net_split`
    // active for sizing until sizing is reviewed too.
    session.apply(SET, &only_req(&session, &target, "length_limits", &json!({"min_length_nm":10_000_000,"max_length_nm":20_000_000}))).unwrap();
    let after_lengths = report(&mut session, &target);
    assert_eq!(
        after_lengths["intent"],
        json!({
            "working_voltage": null,
            "maximum_continuous_current": current_a,
            "allowed_temperature_rise": rise_k,
            "min_length_nm": 10_000_000,
            "max_length_nm": 20_000_000
        })
    );
    assert_eq!(after_lengths["requirement"], review(json!(["net_split"])));
    assert_eq!(after_lengths["length_requirement"], current);
    assert_eq!(session.project().unwrap().inspect_working_voltage_requirement(&target).unwrap(), review(json!(["net_split"])));

    // Reaffirming sizing via `only: "working_voltage"` clears the remaining split review while
    // keeping both length limits intact across save and reopen.
    let sizing = json!({"working_voltage":null,"maximum_continuous_current":current_a,"allowed_temperature_rise":rise_k});
    session.apply(SET, &only_req(&session, &target, "working_voltage", &sizing)).unwrap();
    let after_sizing = report(&mut session, &target);
    assert_eq!(after_sizing["intent"], after_lengths["intent"]);
    assert_eq!(after_sizing["requirement"], current);
    assert_eq!(after_sizing["length_requirement"], current);

    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let reopened_report = report(&mut reopened, &target);
    assert_eq!((&reopened_report["intent"], &reopened_report["requirement"]), (&after_sizing["intent"], &after_sizing["requirement"]));
}

/// Without `only`, a v1 voltage-only edit that omits both length keys preserves authored length
/// limits and their split-review baseline, matching sizing-target compatibility: replaying only
/// voltage is a strict no-op, reaffirming voltage after a split restores `declared_voltage` while
/// leaving length limits flagged, supplying either length key replaces the pair, and a historical
/// owner still requires an explicit complete clear.
#[test]
fn legacy_voltage_resubmit_preserves_length_limits_and_split_review() {
    use crate::erc::voltage_rating::Declared;
    let report = |session: &mut Session, target: &Value| session.execute(INSPECT, &json!({"version":1,"target":target})).unwrap();
    let current = json!({"source":"authored_on_net","verification":"unverified","review":"current","reasons":[]});
    let split_review = json!({"source":"authored_on_net","verification":"unverified","review":"needs_review","reasons":["net_split"]});
    let voltage = json!({"magnitude":{"value":"12","unit":"V"},"basis":"dc","reference":{"kind":"earth"}});
    let expected_voltage = Declared::Voltage { volts: "12".into(), peak: false, reference: None };

    let (mut session, pins) = pin_circuit(4);
    wire(&mut session, &pins[0], &pins[1]);
    let middle = wire(&mut session, &pins[1], &pins[2]);
    wire(&mut session, &pins[2], &pins[3]);
    let target = promoted(&mut session, &pins[0]);
    let net: uuid::Uuid = serde_json::from_value(target["address"]["net"].clone()).unwrap();
    let full = json!({"working_voltage":voltage,"min_length_nm":10_000_000,"max_length_nm":25_000_000});
    session.apply(SET, &request(&session, &target, &full)).unwrap();

    // Unscoped voltage-only replay before any split is a strict no-op and preserves both bounds.
    let before_replay = session.snapshot().unwrap();
    let rev = session.revision();
    assert_eq!(session.apply(SET, &request(&session, &target, &json!({"working_voltage":voltage}))).unwrap(), rev);
    assert!(Arc::ptr_eq(&before_replay, &session.snapshot().unwrap()));
    assert_eq!(inspect(&mut session, &target), full);

    // Splitting the active net flags both voltage and length limits for review.
    apply(&mut session, crate::DELETE_WIRE, json!({"wire":middle}));
    assert_eq!(session.project().unwrap().declared_voltage(net), Declared::Unclear);
    assert_eq!(report(&mut session, &target)["requirement"], split_review);
    assert_eq!(report(&mut session, &target)["length_requirement"], split_review);

    // An unscoped v1 voltage-only resubmit restores declared_voltage for ERC while keeping length
    // limits and their pending split review intact across save/reopen and Undo/Redo.
    let rev_before = session.revision();
    assert_eq!(session.apply(SET, &request(&session, &target, &json!({"working_voltage":voltage}))).unwrap(), rev_before + 1);
    let after_resubmit = session.snapshot().unwrap();
    assert_eq!(after_resubmit.declared_voltage(net), expected_voltage);
    let inspected = report(&mut session, &target);
    assert_eq!(inspected["intent"], full);
    assert_eq!(inspected["requirement"], split_review);
    assert_eq!(inspected["length_requirement"], split_review);
    assert_eq!(session.project().unwrap().inspect_working_voltage_requirement(&target).unwrap(), current);

    // Replaying the same voltage-only payload is now a strict no-op.
    assert_eq!(session.apply(SET, &request(&session, &target, &json!({"working_voltage":voltage}))).unwrap(), rev_before + 1);
    assert!(Arc::ptr_eq(&after_resubmit, &session.snapshot().unwrap()));

    let saved = encode_documents(after_resubmit.clone()).unwrap();
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(reader.project().unwrap().declared_voltage(net), expected_voltage);
    assert_eq!(report(&mut reader, &target)["intent"], full);
    assert_eq!(report(&mut reader, &target)["length_requirement"], split_review);

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().declared_voltage(net), Declared::Unclear);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().declared_voltage(net), expected_voltage);

    // Unscoped `{}` on an active net clears voltage while keeping length limits intact.
    session.apply(SET, &request(&session, &target, &json!({}))).unwrap();
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":null,"min_length_nm":10_000_000,"max_length_nm":25_000_000}));
    assert_eq!(report(&mut session, &target)["length_requirement"], split_review);

    // Supplying either length key without `only` replaces the pair (omitted partner is unset).
    session.apply(SET, &request(&session, &target, &json!({"max_length_nm":30_000_000}))).unwrap();
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":null,"max_length_nm":30_000_000}));
    assert_eq!(report(&mut session, &target)["length_requirement"], current);

    // Passing explicit null for either length key without `only` clears both bounds.
    session.apply(SET, &request(&session, &target, &json!({"min_length_nm":null}))).unwrap();
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":null}));
    assert_eq!(report(&mut session, &target)["length_requirement"], Value::Null);

    // On a retired net, unscoped `{}` would retain saved length limits and is therefore refused;
    // an explicit complete clear removes voltage and length limits together.
    session.apply(SET, &request(&session, &target, &full)).unwrap();
    wire(&mut session, &pins[1], &pins[2]);
    let retired_snapshot = session.snapshot().unwrap();
    assert!(matches!(session.apply(SET, &request(&session, &target, &json!({}))), Err(CommandError::Unavailable(_))));
    assert!(Arc::ptr_eq(&retired_snapshot, &session.snapshot().unwrap()));
    session.apply(SET, &request(&session, &target, &json!({"working_voltage":null,"min_length_nm":null,"max_length_nm":null}))).unwrap();
    assert_eq!(inspect(&mut session, &target), json!({"working_voltage":null}));
    assert_eq!(report(&mut session, &target)["requirement"], Value::Null);
}

/// Every record that selects an earlier project format stays optional in project/91: Simulation
/// setup, comments, class drill limits, matching groups, sizing targets and schematic directives
/// are kept beside length limits, omitted-byte accounting stays exact, and clearing the limits
/// restores the exact format and bytes from before them.
#[test]
fn length_limits_keep_the_records_of_earlier_project_formats() {
    use crate::directives::{Directive, Entry};
    use crate::net_classes::Property;
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let add_net = |session: &mut Session, name: &str, y_nm: i64| {
        apply(session, net_labels::ADD, json!({"name":name,"style":"local","x_nm":0,"y_nm":y_nm}));
        let project = session.project().unwrap();
        let label = project.net_labels().iter().find(|label| label.name == name).unwrap();
        let net = project.net_registry.records.iter().find(|r| r.primary.kind == AnchorKind::Label && r.primary.object == label.id).unwrap().id;
        NetAddress { project: project.id(), scope: project.net_scope(), net }
    };
    let first = add_net(&mut session, "CLK_A", 0);
    let second = add_net(&mut session, "CLK_B", 25_400_000);
    let target = json!({"kind":"net","address":first});
    let check = |session: &mut Session, format: &str, comments: bool, setup: bool| {
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let before_entry: Value = serde_json::from_slice(&before[ENTRY_POINT]).unwrap();
        assert_eq!(before_entry["format"], format);
        let args = json!({"version":1,"expected_revision":session.revision(),"target":target,"only":"length_limits","intent":{"max_length_nm":25_000_000}});
        session.apply(SET, &args).unwrap();
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        // Clipboard validation drops the registry and its length limits before encoding.
        let project = session.snapshot().unwrap();
        let mut stripped = (*project).clone();
        stripped.net_registry = Default::default();
        if project.schematic_matching_groups().is_empty() && project.schematic_directives().is_empty() {
            let entry_bytes = crate::persistence::omitted_entry_bytes(&project, &stripped).unwrap();
            let registry_bytes = crate::persistence::omitted_instances_bytes(&project, &stripped).unwrap();
            let stripped_docs = encode_documents(Arc::new(stripped)).unwrap();
            assert_eq!(entry_bytes + registry_bytes, saved[ENTRY_POINT].len() - stripped_docs[ENTRY_POINT].len());
        }
        let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], LENGTH_LIMITS_PROJECT_FORMAT);
        assert_eq!(entry["comments"], if comments { json!(true) } else { Value::Null });
        assert_eq!(entry["simulation_setup"], if setup { json!(true) } else { Value::Null });
        assert_eq!(crate::persistence::project_owns_comments(&saved[ENTRY_POINT]), comments);
        assert_eq!(crate::persistence::project_owns_simulation_setup(&saved[ENTRY_POINT]), setup);
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
        let clear = json!({"version":1,"expected_revision":session.revision(),"target":target,"only":"length_limits","intent":{}});
        session.apply(SET, &clear).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    };
    check(&mut session, CURRENT_PROJECT_FORMAT, false, false);
    let sheet = session.project().unwrap().sheet_target();
    apply(&mut session, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet.id(),"configuration":{"playback_speed":2.0}}));
    check(&mut session, "pcbcraft-project/74", false, true);
    let comment = json!({"expected_revision":session.revision(),"at":{"x_nm":0,"y_nm":0},"text":"Check length","author":"Ada"});
    session.execute(crate::review_comments::ADD, &comment).unwrap();
    check(&mut session, "pcbcraft-project/79", true, true);
    apply(&mut session, net_classes::CREATE, json!({"name":"Power","rules":{"min_plated_drill_nm":300_000}}));
    check(&mut session, "pcbcraft-project/84", true, true);
    let member = |net: uuid::Uuid| json!({"kind":"net","net":net});
    let group = json!({
        "expected_revision":session.revision(), "name":"Pair",
        "members":[member(first.net), member(second.net)], "reference":member(first.net),
        "tolerance":{"kind":"relative_to_reference","length_nm":1_000_000},
    });
    session.execute(crate::board::matching_groups::CREATE, &group).unwrap();
    check(&mut session, "pcbcraft-project/85", true, true);
    let sizing = json!({"version":1,"expected_revision":session.revision(),"target":target,"only":"working_voltage","intent":{"maximum_continuous_current":{"value":"2","unit":"A"}}});
    session.apply(SET, &sizing).unwrap();
    check(&mut session, "pcbcraft-project/86", true, true);
    let project_id = session.project().unwrap().id();
    let directive = Directive {
        id: uuid::Uuid::from_u128(0x91),
        net: first.net,
        topology_changed: false,
        entries: vec![Entry::Rule { property: Property::ClearanceNm, value_nm: 150_000, priority: 1 }],
    };
    session.set_schematic_directives(project_id, session.revision(), vec![directive]).unwrap();
    check(&mut session, "pcbcraft-project/89", true, true);
}
