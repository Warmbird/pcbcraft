#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::authoring::{Action, Item, Kind as ItemKind, Primitive, Session as AuthoringSession, publishing::new_library};
use crate::erc::{REPORT, RUN, run};
use crate::library::sources;
use crate::nets;
use crate::persistence::{decode_documents, decode_packed, encode, encode_documents, encode_packed};
use crate::pin_functions;
use crate::schematic::{AlternatePinFunction, ElectricalType, Terminal};
use crate::{CONNECT_PINS, DELETE_SYMBOL, DELETE_WIRE, PLACE_SYMBOL, Session};
use serde_json::{Value, json};
use std::sync::Arc;

const LIBRARY: &str = "power-nets-test";

/// Submit a revision-checked command through the shared `Session::apply` path.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// A new project with nothing placed.
fn project() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session
}

/// The terminal numbered `number` on the `index`-th placed symbol.
fn pin_of(session: &Session, index: usize, number: &str) -> Terminal {
    session.project().unwrap().symbols()[index].terminals().into_iter().find(|terminal| terminal.number() == number).unwrap()
}

/// Join two terminals with one wire through the shared command.
fn connect(session: &mut Session, from: (usize, &str), to: (usize, &str)) {
    let (from, to) = (pin_of(session, from.0, from.1), pin_of(session, to.0, to.1));
    apply(session, CONNECT_PINS, json!({"from": from.inspect(), "to": to.inspect()}));
}

/// Place a bundled symbol from the default library.
fn place(session: &mut Session, definition: &str, x_nm: i64) {
    apply(session, PLACE_SYMBOL, json!({"definition": definition, "x_nm": x_nm, "y_nm": 0}));
}

/// Place a bundled power symbol whose Value names its global supply.
fn place_power(session: &mut Session, id: &str, value: &str, x_nm: i64) {
    let definition = session.libraries().latest_symbol("power", id).unwrap();
    apply(
        session,
        PLACE_SYMBOL,
        json!({"library":"power","definition":id,"definition_revision":definition.revision(),"definition_digest":sources::symbol_digest(&definition).unwrap(),"value":value,"x_nm":x_nm,"y_nm":0}),
    );
}

/// Publish a synthetic symbol into `source` through the ordinary preparation and load commands,
/// then place it on the schematic.
fn publish_and_place(session: &mut Session, source: &str, symbol: Item, x_nm: i64) {
    let id = symbol.id.clone();
    let manifest = new_library(source, "Synthetic power nets", "MIT OR Apache-2.0").unwrap();
    let mut documents = sources::Documents::from([("library.json".into(), manifest)]);
    let editor = AuthoringSession::new(symbol, false).unwrap();
    let prepared = session.execute(sources::PREPARE_PUBLICATION, &json!({"item":editor.snapshot().as_ref(),"documents":&documents})).unwrap();
    documents.extend(serde_json::from_value::<sources::Documents>(prepared["documents"].clone()).unwrap());
    let loaded = session.execute(sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    let report = loaded.as_array().unwrap().iter().find(|entry| entry["source"] == source).unwrap();
    assert_eq!(report["problems"], json!([]));
    let definition = session.libraries().symbol(source, &id, 1).unwrap();
    apply(
        session,
        PLACE_SYMBOL,
        json!({"library":source,"definition":id,"definition_revision":1,"definition_digest":sources::symbol_digest(&definition).unwrap(),"x_nm":x_nm,"y_nm":0}),
    );
}

/// Publish a synthetic regulator symbol (pin 1 `VIN` power_in, pin 2 `VOUT` power_out) through
/// the ordinary preparation and load commands, then place it. No bundled symbol has a
/// power_out pin, so the fixture authors one.
fn place_regulator(session: &mut Session, x_nm: i64) {
    let mut symbol = Item::new(ItemKind::Symbol).unwrap();
    symbol.id = "regulator".into();
    symbol.name = "Synthetic regulator".into();
    let Some(Primitive::Pin { name, electrical_type, .. }) = symbol.objects.get_mut(&1) else { panic!("fixture needs pin 1") };
    *name = Some("VIN".into());
    *electrical_type = ElectricalType::PowerIn;
    let Some(Primitive::Pin { name, electrical_type, .. }) = symbol.objects.get_mut(&3) else { panic!("fixture needs pin 2") };
    *name = Some("VOUT".into());
    *electrical_type = ElectricalType::PowerOut;
    publish_and_place(session, LIBRARY, symbol, x_nm);
    let definition = session.libraries().symbol(LIBRARY, "regulator", 1).unwrap();
    assert_eq!(definition.pins().iter().map(|pin| pin.electrical_type).collect::<Vec<_>>(), [ElectricalType::PowerIn, ElectricalType::PowerOut]);
}

/// The power-net report of a fresh run on the current revision.
fn report(session: &Session) -> Report {
    run(session.project().unwrap(), session.revision()).power_nets().unwrap().clone()
}

/// Done test: multiple `power_in` pins on a rail with only passives and ordinary power symbols
/// produce one navigable warning naming the rail and explaining the explicit external-supply
/// marker remedy; wiring a `power_out` pin onto that rail clears it.
#[test]
fn power_inputs_on_rail_with_passives_and_power_symbols_warn_until_driven() {
    let mut session = project();
    place(&mut session, "op-amp", 0);
    place(&mut session, "op-amp", 50_800_000);
    place(&mut session, "resistor", 101_600_000);
    place_power(&mut session, "3v3", "+3V3", 152_400_000);
    connect(&mut session, (0, "V+"), (1, "V+"));
    connect(&mut session, (1, "V+"), (2, "1"));
    connect(&mut session, (3, "1"), (0, "V+"));

    let undriven = report(&session);
    assert_eq!(undriven.nets_checked, 1, "unwired V- pins are left to the no-connect rule");
    assert_eq!((undriven.total_findings, undriven.error_count, undriven.warning_count), (1, 0, 1));
    assert!(!undriven.truncated);
    let finding = &undriven.findings[0];
    assert_eq!(finding.rule, RULE_ID);
    assert_eq!(finding.kind, Kind::PowerInputNotDriven);
    assert_eq!(finding.severity, Severity::Warning);
    assert_eq!(finding.net, "+3V3");
    assert!(finding.message.contains("+3V3"), "{}", finding.message);
    assert!(finding.message.contains("external-supply marker"), "{}", finding.message);
    assert_eq!((finding.total_members, finding.members_truncated), (2, false));
    assert_eq!(finding.members.iter().map(|member| member.terminal.as_str()).collect::<Vec<_>>(), ["V+", "V+"]);
    assert_ne!(finding.members[0].part, finding.members[1].part);
    assert!(finding.members.iter().all(|member| member.appearances.len() == 1));
    assert!(finding.key.starts_with("power_nets/power_input_not_driven/"), "{}", finding.key);

    place_regulator(&mut session, 203_200_000);
    connect(&mut session, (4, "2"), (0, "V+"));
    let driven = report(&session);
    assert_eq!(driven.nets_checked, 1);
    assert_eq!((driven.total_findings, driven.error_count, driven.warning_count), (0, 0, 0));
    assert!(driven.findings.is_empty());
}

/// Ordinary power symbols label a rail without supplying it: a bare power symbol on a passive
/// net does not self-flag as a consumer, while `power_in` pins wired only to ordinary `+3V3`
/// and `GND` power symbols produce one warning per undriven rail naming that rail.
#[test]
fn ordinary_power_symbols_label_rails_without_supplying_them() {
    let mut session = project();
    place(&mut session, "resistor", 0);
    place_power(&mut session, "gnd", "GND", 25_400_000);
    connect(&mut session, (1, "1"), (0, "2"));
    let alone = report(&session);
    assert_eq!((alone.nets_checked, alone.total_findings), (1, 0), "a power symbol's own terminal is not a consumer");

    place(&mut session, "op-amp", 50_800_000);
    place_power(&mut session, "3v3", "+3V3", 76_200_000);
    connect(&mut session, (3, "1"), (2, "V+"));
    connect(&mut session, (1, "1"), (2, "V-"));
    let undriven = report(&session);
    assert_eq!((undriven.nets_checked, undriven.total_findings, undriven.error_count, undriven.warning_count), (2, 2, 0, 2));
    let mut nets = undriven.findings.iter().map(|finding| finding.net.as_str()).collect::<Vec<_>>();
    nets.sort_unstable();
    assert_eq!(nets, ["+3V3", "GND"]);
    for finding in &undriven.findings {
        assert_eq!(finding.severity, Severity::Warning);
        assert!(finding.message.contains(&finding.net), "{}", finding.message);
        assert!(finding.message.contains("external-supply marker"), "{}", finding.message);
        assert_eq!(finding.total_members, 1, "power symbol terminal is excluded from members");
        assert!(finding.names.is_empty() && finding.members.iter().all(|member| member.supply.is_none()));
        assert!(serde_json::to_value(finding).unwrap().get("names").is_none());
    }
}

#[test]
fn shorted_supplies_name_both_supplies_and_both_symbols() {
    let mut session = project();
    place_power(&mut session, "5v", "+5V", 0);
    place_power(&mut session, "3v3", "+3V3", 25_400_000);
    assert_eq!(report(&session).total_findings, 0);
    connect(&mut session, (0, "1"), (1, "1"));
    let first = report(&session);
    assert_eq!((first.nets_checked, first.total_findings, first.error_count, first.warning_count), (1, 1, 1, 0));
    let finding = &first.findings[0];
    assert_eq!(finding.kind, Kind::ShortedSupplies);
    assert_eq!(finding.severity, Severity::Error);
    assert!(finding.key.starts_with("power_nets/shorted_supplies/"), "{}", finding.key);
    assert_eq!(finding.names, ["+3V3", "+5V"]);
    assert!(finding.names.iter().all(|name| finding.message.contains(name)));
    assert_eq!((finding.total_members, finding.members_truncated), (2, false));
    let mut supplies = finding.members.iter().map(|member| member.supply.as_deref()).collect::<Vec<_>>();
    supplies.sort();
    assert_eq!(supplies, [Some("+3V3"), Some("+5V")]);
    assert_ne!(finding.members[0].part, finding.members[1].part);
    assert!(finding.members.iter().all(|member| member.terminal == "1" && member.appearances.len() == 1));
    assert_eq!(report(&session).findings[0].key, finding.key);
    let json = serde_json::to_value(finding).unwrap();
    assert_eq!(json["kind"], "shorted_supplies");
    assert_eq!(json["names"], json!(["+3V3", "+5V"]));

    place(&mut session, "op-amp", 50_800_000);
    connect(&mut session, (1, "1"), (2, "V+"));
    let both = report(&session);
    assert_eq!((both.error_count, both.warning_count), (1, 1));
    let target = json!({"kind":"pin", "part":both.findings[1].members[0].part, "terminal":"V+"});
    apply(&mut session, SET_EXTERNAL_SOURCE, json!({"target":target, "reason":"bench supply"}));
    let driven = report(&session);
    assert_eq!((driven.error_count, driven.warning_count), (1, 0));
    assert_eq!(driven.findings[0].kind, Kind::ShortedSupplies);
}

#[test]
fn shorted_supplies_follow_parameter_edits_on_a_wired_pair() {
    let mut session = project();
    let set_signal = |session: &mut Session, value: &str| {
        apply(session, crate::parameters::SET, json!({"scope":"project","name":"SIGNAL","value":value}));
    };
    set_signal(&mut session, "VDD");
    place_power(&mut session, "vcc", "${SIGNAL}", 0);
    place_power(&mut session, "vcc", "VDD", 25_400_000);
    connect(&mut session, (0, "1"), (1, "1"));
    assert_eq!(report(&session).total_findings, 0);

    set_signal(&mut session, "VCC");
    let changed = report(&session);
    assert_eq!(changed.total_findings, 1);
    let finding = &changed.findings[0];
    assert_eq!(finding.kind, Kind::ShortedSupplies);
    assert_eq!(finding.names, ["VCC", "VDD"]);
    assert!(finding.message.contains("VCC, VDD"));
    assert!(!finding.message.contains("${SIGNAL}"));
    assert_eq!(finding.members[0].supply.as_deref(), Some("VCC"));
    assert_eq!(finding.members[1].supply.as_deref(), Some("VDD"));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(report(&session).total_findings, 0);
    session.apply("edit.redo", &Value::Null).unwrap();
    let reopened = decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(reopened.check_power_nets(0).findings[0].names, finding.names);
}

#[test]
fn shorted_supplies_resolve_the_same_expression_on_each_sheet() {
    let mut session = project();
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Child"}));
    let sheets = session.project().unwrap().sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    for sheet in &sheets {
        let definition = session.libraries().latest_symbol("power", "vcc").unwrap();
        apply(
            &mut session,
            PLACE_SYMBOL,
            json!({"sheet":sheet.id(),"library":"power","definition":"vcc","definition_revision":definition.revision(),
                "definition_digest":sources::symbol_digest(&definition).unwrap(),"value":"P${#}","x_nm":0,"y_nm":0}),
        );
        apply(&mut session, crate::net_labels::ADD, json!({"sheet":sheet.id(),"name":"BRIDGE","style":"global","x_nm":0,"y_nm":0}));
    }
    let result = report(&session);
    assert_eq!(result.error_count, 1);
    let finding = &result.findings[0];
    assert_eq!(finding.names, ["P1", "P2"]);
    assert_eq!(finding.members.len(), 2);
    for (member, (sheet, name)) in finding.members.iter().zip(sheets.into_iter().zip(["P1", "P2"])) {
        assert_eq!(member.appearances[0].sheet, sheet);
        assert_eq!(member.supply.as_deref(), Some(name));
    }
}

#[test]
fn one_supply_name_on_a_net_is_not_a_short() {
    let mut session = project();
    place_power(&mut session, "5v", "+5V", 0);
    place_power(&mut session, "5v", "+5V", 25_400_000);
    connect(&mut session, (0, "1"), (1, "1"));
    let same = report(&session);
    assert_eq!((same.nets_checked, same.total_findings), (1, 0));
}

/// Several unsupplied power inputs on one unnamed net give one warning listing all of them,
/// with a key that does not depend on report order.
#[test]
fn power_inputs_without_any_source_are_one_finding() {
    let mut session = project();
    place(&mut session, "op-amp", 0);
    place(&mut session, "op-amp", 50_800_000);
    connect(&mut session, (0, "V+"), (1, "V+"));
    let first = report(&session);
    assert_eq!((first.nets_checked, first.total_findings, first.error_count, first.warning_count), (1, 1, 0, 1));
    let finding = &first.findings[0];
    assert_eq!(finding.severity, Severity::Warning);
    assert_eq!(finding.total_members, 2);
    assert_eq!(finding.members.iter().map(|member| member.terminal.as_str()).collect::<Vec<_>>(), ["V+", "V+"]);
    assert_ne!(finding.members[0].part, finding.members[1].part);

    place(&mut session, "resistor", 101_600_000);
    let again = report(&session);
    assert_eq!(again.findings[0].key, finding.key, "an unrelated edit keeps the finding key");
}

/// Selected alternate pin functions govern both a pin's effective electrical type (`PowerIn` /
/// `PowerOut`) and the effective pin name reported in finding members.
#[test]
fn alternate_pin_functions_govern_power_role_and_member_name() {
    let mut session = project();
    let item = Item::new(ItemKind::Symbol).unwrap();
    let mut pin1 = item.objects[&1].clone();
    let Primitive::Pin { name, electrical_type, alternates, .. } = &mut pin1 else { panic!("fixture needs pin 1") };
    *name = Some("GPIO1".into());
    *electrical_type = ElectricalType::Bidirectional;
    *alternates = vec![AlternatePinFunction { name: "VDD_ALT".into(), electrical_type: ElectricalType::PowerIn }];
    let mut pin2 = item.objects[&3].clone();
    let Primitive::Pin { name, electrical_type, alternates, .. } = &mut pin2 else { panic!("fixture needs pin 2") };
    *name = Some("AUX_OUT".into());
    *electrical_type = ElectricalType::Passive;
    *alternates = vec![AlternatePinFunction { name: "VREG_OUT".into(), electrical_type: ElectricalType::PowerOut }];
    let mut editor = AuthoringSession::new(item, false).unwrap();
    editor.execute(0, Action::Replace { object: 1, primitive: pin1 }).unwrap();
    editor.execute(1, Action::Replace { object: 3, primitive: pin2 }).unwrap();
    let mut symbol = (*editor.snapshot()).clone();
    symbol.id = "mux-power".into();
    symbol.name = "Alternate power pin test".into();

    publish_and_place(&mut session, "alt-power-test", symbol, 0);
    place(&mut session, "resistor", 50_800_000);
    connect(&mut session, (0, "1"), (1, "1"));

    let part = session.project().unwrap().symbols()[0].component_id();
    let before = report(&session);
    assert_eq!((before.nets_checked, before.total_findings), (0, 0), "primary bidirectional pin is not power_in");

    apply(&mut session, pin_functions::SET, json!({"target":{"part":part,"terminal":"1"},"function":"VDD_ALT"}));
    let as_power_in = report(&session);
    assert_eq!((as_power_in.nets_checked, as_power_in.total_findings, as_power_in.warning_count), (1, 1, 1));
    assert_eq!(as_power_in.findings[0].members[0].terminal, "1");
    assert_eq!(as_power_in.findings[0].members[0].name.as_deref(), Some("VDD_ALT"));

    connect(&mut session, (0, "2"), (0, "1"));
    assert_eq!(report(&session).total_findings, 1, "primary passive pin 2 does not supply the rail");

    apply(&mut session, pin_functions::SET, json!({"target":{"part":part,"terminal":"2"},"function":"VREG_OUT"}));
    let driven = report(&session);
    assert_eq!((driven.nets_checked, driven.total_findings), (1, 0), "alternate power_out pin supplies the rail");

    apply(&mut session, pin_functions::SET, json!({"target":{"part":part,"terminal":"2"},"function":null}));
    assert_eq!(report(&session).total_findings, 1, "clearing the power_out alternate restores the warning");

    apply(&mut session, pin_functions::SET, json!({"target":{"part":part,"terminal":"1"},"function":null}));
    let cleared = report(&session);
    assert_eq!((cleared.nets_checked, cleared.total_findings), (0, 0), "clearing the power_in alternate stops checking the rail");
}

/// Unconnected stacked `power_in` pins on a version-7 symbol share a connectivity net without
/// any wire or net name; they belong to `no_connect` and must not be double-reported by
/// `power_nets` until a wire or authored net label connects them.
#[test]
fn unconnected_v7_stacked_power_in_pins_are_not_double_reported() {
    let mut session = project();
    let source = "stacked-power-test";
    let symbol_doc = json!({
        "format": crate::library::SYMBOL_FORMAT_V7,
        "id": "stacked-power",
        "revision": 1,
        "name": "Stacked power pins",
        "reference_prefix": "U",
        "default_value": "Stacked",
        "terminals": [
            {"id": "1", "name": "VDD1", "electrical_type": "power_in"},
            {"id": "2", "name": "VDD2", "electrical_type": "power_in"}
        ],
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-5_080_000, -5_080_000], "max_nm": [5_080_000, 5_080_000]}],
            "pins": [
                {"terminal": "1", "at_nm": [-10_160_000, 0]},
                {"terminal": "2", "at_nm": [-10_160_000, 0]}
            ]
        }]
    });
    let documents = sources::Documents::from([
        ("library.json".into(), new_library(source, "Synthetic stacked power", "MIT OR Apache-2.0").unwrap()),
        ("symbols/stacked-power.json".into(), symbol_doc.to_string()),
    ]);
    let loaded = session.execute(sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    let load_report = loaded.as_array().unwrap().iter().find(|entry| entry["source"] == source).unwrap();
    assert_eq!(load_report["problems"], json!([]));
    let definition = session.libraries().symbol(source, "stacked-power", 1).unwrap();
    apply(
        &mut session,
        PLACE_SYMBOL,
        json!({"library":source,"definition":"stacked-power","definition_revision":1,"definition_digest":sources::symbol_digest(&definition).unwrap(),"x_nm":0,"y_nm":0}),
    );

    let proj = session.project().unwrap();
    assert_eq!(proj.symbols()[0].definition.format_version, 7);
    let graph = proj.borrowed_electrical_connectivity();
    assert!(graph.net_index_for(pin_of(&session, 0, "1")).is_some(), "v7 stacked pins form a shared-contact net in connectivity");
    let nc = proj.check_no_connects(session.revision());
    assert_eq!(nc.total_findings, 2, "bare stacked pins stay unconnected in no_connect");
    let bare = report(&session);
    assert_eq!((bare.nets_checked, bare.total_findings), (0, 0), "bare stacked power_in pins must not be double-reported by power_nets");

    place(&mut session, "resistor", 50_800_000);
    connect(&mut session, (0, "1"), (1, "1"));
    let nc_wired = session.project().unwrap().check_no_connects(session.revision());
    assert!(
        !nc_wired.findings.iter().any(|finding| finding.target.part == session.project().unwrap().symbols()[0].component_id()),
        "wiring one stacked pin connects both"
    );
    let wired = report(&session);
    assert_eq!((wired.nets_checked, wired.total_findings, wired.warning_count), (1, 1, 1));
    assert_eq!(wired.findings[0].total_members, 2);
}

/// The report names the revision it ran on, and running it through the shared command never
/// changes the project, its revision or its undo history. Two runs give identical bytes.
#[test]
fn erc_run_leaves_revision_and_undo_untouched() {
    let mut session = project();
    place(&mut session, "op-amp", 0);
    place(&mut session, "resistor", 50_800_000);
    connect(&mut session, (0, "V+"), (1, "1"));

    let before = session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = session.inspect();
    let revision = session.revision();
    let ran = session.execute(RUN, &json!({})).unwrap();
    let again = session.execute(RUN, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&ran).unwrap(), serde_json::to_vec(&again).unwrap());
    assert_eq!(session.execute(REPORT, &json!({})).unwrap(), ran);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(session.inspect(), inspected, "running ERC must not edit the project or its undo history");

    let entry = ran["erc_report"]["rules"].as_array().unwrap().iter().find(|entry| entry["rule"] == RULE_ID).unwrap();
    assert_eq!(entry["title"], "Power and ground nets");
    assert_eq!(entry["total_findings"], 1);
    let result = &entry["result"]["power_nets_check"];
    assert_eq!(result["revision"], revision);
    assert_eq!(result["project"], json!(before.id()));
    assert_eq!(result["error_count"], 0);
    assert_eq!(result["warning_count"], 1);
    assert_eq!(result["findings"][0]["kind"], "power_input_not_driven");
    assert_eq!(result["findings"][0]["severity"], "warning");
    assert!(result["findings"][0]["message"].as_str().unwrap().contains("external-supply marker"));
    assert_eq!(result["findings"][0]["members"][0]["terminal"], "V+");
    assert_eq!(result["external_sources"], json!([]));
    assert_eq!(result["total_external_sources"], 0);
}

/// Done test (net target): a passive connector and ordinary power symbol alone still warn;
/// declaring the connector net as external with reason "bench supply" clears the finding, lists
/// the declaration in the report, saves and restores verbatim on split and packed reopen, and
/// undoes/redoes in a single undo step.
#[test]
fn external_source_on_connector_net_clears_warning_roundtrips_and_undoes_in_one_step() {
    let mut session = project();
    place(&mut session, "op-amp", 0);
    place(&mut session, "header-4", 50_800_000);
    place_power(&mut session, "3v3", "+3V3", 101_600_000);
    connect(&mut session, (0, "V+"), (1, "1"));
    connect(&mut session, (2, "1"), (0, "V+"));

    // Promote the connector rail so it has a persistent net UUID.
    let sheet = session.project().unwrap().sheets().next().unwrap().target.sheet;
    let anchor = pin_of(&session, 1, "1").inspect();
    apply(&mut session, nets::PROMOTE, json!({"sheet": sheet, "anchor": anchor}));

    let undriven = report(&session);
    assert_eq!((undriven.nets_checked, undriven.total_findings, undriven.warning_count), (1, 1, 1));
    assert_eq!(undriven.total_external_sources, 0);
    let net_id = undriven.findings[0].net_id.expect("promoted rail carries net_id");
    assert_eq!(undriven.findings[0].net, "+3V3");

    let rev_before = session.revision();
    let target = json!({"kind": "net", "net": net_id});
    apply(&mut session, SET_EXTERNAL_SOURCE, json!({"target": target, "reason": "bench supply"}));
    assert_eq!(session.revision(), rev_before + 1);

    // Identical declaration is a no-op (no revision bump, no extra undo step).
    apply(&mut session, SET_EXTERNAL_SOURCE, json!({"target": target, "reason": "bench supply"}));
    assert_eq!(session.revision(), rev_before + 1);

    let cleared = report(&session);
    assert_eq!((cleared.nets_checked, cleared.total_findings, cleared.warning_count), (1, 0, 0));
    assert_eq!(cleared.total_external_sources, 1);
    assert!(!cleared.truncated);
    let entry = &cleared.external_sources[0];
    assert_eq!(entry.target, ExternalSourceTarget::Net { net: net_id });
    assert_eq!(entry.reason, "bench supply");
    assert!(entry.active);
    assert_eq!(entry.net_id, Some(net_id));
    assert_eq!(entry.net.as_deref(), Some("+3V3"));
    assert_eq!(entry.appearances.len(), 1);
    assert_eq!(entry.key, format!("power_nets/external_source/net/{net_id}"));
    assert_eq!(session.inspect()["project"]["external_power_sources"], json!([{"target": target, "reason": "bench supply"}]));

    // Running ERC through the shared command is read-only and deterministic.
    let rev_after = session.revision();
    let ran = session.execute(RUN, &json!({})).unwrap();
    let again = session.execute(RUN, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&ran).unwrap(), serde_json::to_vec(&again).unwrap());
    assert_eq!(session.revision(), rev_after);

    // Split folder save & reopen preserves the declaration verbatim and keeps the rail cleared.
    let saved = session.snapshot().unwrap();
    let documents = encode_documents(saved.clone()).unwrap();
    let project_doc: Value = serde_json::from_slice(&documents["project.json"]).unwrap();
    assert_eq!(project_doc["external_power_sources"], json!([{"target": target, "reason": "bench supply"}]));
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(reopened.external_power_sources(), saved.external_power_sources());
    let reopened_report = reopened.check_power_nets(0);
    assert_eq!((reopened_report.total_findings, reopened_report.total_external_sources), (0, 1));
    assert_eq!(reopened_report.external_sources[0].reason, "bench supply");
    assert!(reopened_report.external_sources[0].active);

    // Packed .pc archive save & reopen preserves it too.
    let packed = encode_packed(saved.clone()).unwrap();
    let unpacked = decode_packed(&packed).unwrap();
    assert_eq!(unpacked.project.external_power_sources(), saved.external_power_sources());
    assert_eq!(unpacked.project.check_power_nets(0).total_findings, 0);

    // Legacy single-file encoder refuses rather than silently dropping the declaration.
    assert!(encode(saved).is_err());

    // One undo step removes the declaration and restores the warning; one redo restores it.
    session.apply("edit.undo", &json!({})).unwrap();
    assert!(session.project().unwrap().external_power_sources().is_empty());
    assert!(session.inspect()["project"].get("external_power_sources").is_none());
    let undone_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let undone_doc: Value = serde_json::from_slice(&undone_docs["project.json"]).unwrap();
    assert!(undone_doc.get("external_power_sources").is_none(), "omitted when empty");
    assert_eq!(report(&session).total_findings, 1);

    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(report(&session).total_findings, 0);
    assert_eq!(report(&session).total_external_sources, 1);
}

/// Done test (connector pin target): works directly on a passive connector pin without net
/// promotion, updates reason and removes in single undo steps, and handles disconnection/deletion
/// cleanly as an unresolved declaration that never supplies any rail.
#[test]
fn external_source_on_connector_pin_clears_warning_and_tracks_unresolved_lifecycle() {
    let mut session = project();
    place(&mut session, "op-amp", 0);
    place(&mut session, "header-4", 50_800_000);
    connect(&mut session, (0, "V+"), (1, "1"));

    // Passive connector pin alone does not clear the warning.
    let before = report(&session);
    assert_eq!((before.nets_checked, before.total_findings), (1, 1));

    let connector_part = session.project().unwrap().symbols()[1].component_id();
    let pin_target = json!({"kind": "pin", "part": connector_part, "terminal": "1"});
    apply(&mut session, SET_EXTERNAL_SOURCE, json!({"target": pin_target, "reason": "bench supply"}));

    let active = report(&session);
    assert_eq!((active.nets_checked, active.total_findings, active.total_external_sources), (1, 0, 1));
    let entry = &active.external_sources[0];
    assert_eq!(entry.target, ExternalSourceTarget::Pin { part: connector_part.clone(), terminal: "1".into() });
    assert_eq!(entry.reason, "bench supply");
    assert!(entry.active);
    assert_eq!(entry.reference.as_deref(), Some("J1"));
    assert!(entry.net.is_some());
    assert_eq!(entry.appearances.len(), 1);

    // Updating the reason takes one undo step.
    apply(&mut session, SET_EXTERNAL_SOURCE, json!({"target": pin_target, "reason": "5V USB-C input"}));
    assert_eq!(report(&session).external_sources[0].reason, "5V USB-C input");
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(report(&session).external_sources[0].reason, "bench supply");

    // Round-trip through split and packed storage.
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    assert_eq!(reopened.check_power_nets(0).total_findings, 0);
    assert_eq!(reopened.check_power_nets(0).external_sources[0].reason, "bench supply");
    let unpacked = decode_packed(&encode_packed(session.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(unpacked.project.check_power_nets(0).total_findings, 0);
    assert!(encode(session.snapshot().unwrap()).unwrap_err().contains("external power sources"));

    // Disconnecting the connector pin makes the declaration unresolved (still navigable, does not
    // supply the rail); the op-amp V+ pin is now unwired so power_nets checks 0 nets.
    let wire_id = session.project().unwrap().wires()[0].id();
    apply(&mut session, DELETE_WIRE, json!({"wire": wire_id}));
    let disconnected = report(&session);
    assert_eq!(disconnected.total_external_sources, 1);
    assert!(!disconnected.external_sources[0].active);
    assert!(disconnected.external_sources[0].net.is_none());
    assert_eq!(disconnected.external_sources[0].appearances.len(), 1, "still navigable to the placed connector pin");

    // Deleting the connector leaves the project saveable and openable, reports the declaration
    // unresolved with empty appearances, and allows explicit removal.
    let connector_symbol = session.project().unwrap().symbols()[1].id();
    apply(&mut session, DELETE_SYMBOL, json!({"symbol": connector_symbol}));
    let deleted_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened_deleted = decode_documents(&deleted_docs).unwrap();
    let deleted_report = reopened_deleted.check_power_nets(0);
    assert_eq!(deleted_report.total_external_sources, 1);
    assert!(!deleted_report.external_sources[0].active);
    assert!(deleted_report.external_sources[0].reference.is_none());
    assert!(deleted_report.external_sources[0].appearances.is_empty());

    // The same terminal on the next allocatable header must not inherit the deleted supply.
    let mut entry: Value = serde_json::from_slice(&deleted_docs["project.json"]).unwrap();
    let next = entry["numeric_id_high_water"].as_u64().unwrap() + 1;
    entry["external_power_sources"][0]["target"]["part"] = json!(format!("component-{next}"));
    let mut future_docs = deleted_docs;
    future_docs.insert("project.json".into(), serde_json::to_vec(&entry).unwrap());
    let error = decode_documents(&future_docs).unwrap_err();
    assert!(error.contains("below a retained object ID"), "{error}");

    // Removing the stale declaration succeeds in one step; removing again is a no-op.
    let rev_before_remove = session.revision();
    apply(&mut session, SET_EXTERNAL_SOURCE, json!({"target": pin_target, "reason": null}));
    assert_eq!(session.revision(), rev_before_remove + 1);
    assert_eq!(report(&session).total_external_sources, 0);
    apply(&mut session, SET_EXTERNAL_SOURCE, json!({"target": pin_target, "reason": null}));
    assert_eq!(session.revision(), rev_before_remove + 1, "removing an absent declaration is a no-op");
}

/// Ordinary power symbols, no-connect pins, malformed reasons/targets, older project formats,
/// positional arrays, empty/null arrays, duplicates and legacy encoders are refused cleanly.
#[test]
fn external_source_rejects_power_symbols_invalid_inputs_and_malformed_storage() {
    let mut session = project();
    place(&mut session, "op-amp", 0);
    place(&mut session, "header-4", 50_800_000);
    place_power(&mut session, "3v3", "+3V3", 101_600_000);
    connect(&mut session, (0, "V+"), (1, "1"));
    connect(&mut session, (2, "1"), (0, "V+"));

    let rev = session.revision();
    let power_part = session.project().unwrap().symbols()[2].component_id();
    let err = session
        .apply(
            SET_EXTERNAL_SOURCE,
            &json!({"target":{"kind":"pin","part":power_part,"terminal":"1"},"reason":"bench supply","expected_revision":rev}),
        )
        .unwrap_err();
    assert!(err.to_string().contains("Ordinary power symbols"), "{err}");

    let connector_part = session.project().unwrap().symbols()[1].component_id();
    let valid_pin = json!({"kind":"pin","part":connector_part,"terminal":"1"});
    for bad_reason in [json!(""), json!("   "), json!(" bench "), json!("line1\nline2"), json!("a".repeat(MAX_REASON_LEN + 1))] {
        assert!(
            session.apply(SET_EXTERNAL_SOURCE, &json!({"target":valid_pin,"reason":bad_reason,"expected_revision":rev})).is_err(),
            "bad reason should fail: {bad_reason}"
        );
    }
    for bad_target in [
        json!({"kind":"net","net":Uuid::nil()}),
        json!({"kind":"net","net":Uuid::from_u128(1)}),
        json!({"kind":"pin","part":"component-999","terminal":"1"}),
        json!({"kind":"pin","part":connector_part,"terminal":"99"}),
        json!(["pin", connector_part, "1"]),
        json!({"kind":"pin","part":connector_part,"terminal":"1","extra":1}),
    ] {
        assert!(
            session.apply(SET_EXTERNAL_SOURCE, &json!({"target":bad_target,"reason":"bench supply","expected_revision":rev})).is_err(),
            "bad target should fail: {bad_target}"
        );
    }

    // A NoConnect pin cannot declare an external power source.
    let mut nc_sym = Item::new(ItemKind::Symbol).unwrap();
    nc_sym.id = "nc-part".into();
    nc_sym.name = "No-connect pin part".into();
    let Some(Primitive::Pin { electrical_type, .. }) = nc_sym.objects.get_mut(&1) else { panic!("pin 1") };
    *electrical_type = ElectricalType::NoConnect;
    publish_and_place(&mut session, "nc-ext-test", nc_sym, 152_400_000);
    let nc_part = session.project().unwrap().symbols()[3].component_id();
    let nc_err = session
        .apply(
            SET_EXTERNAL_SOURCE,
            &json!({"target":{"kind":"pin","part":nc_part,"terminal":"1"},"reason":"bench","expected_revision":session.revision()}),
        )
        .unwrap_err();
    assert!(nc_err.to_string().contains("no-connect pin"), "{nc_err}");

    // Storage decode checks: older format, empty array, null, positional arrays, duplicates, bad reason.
    apply(&mut session, SET_EXTERNAL_SOURCE, json!({"target":valid_pin,"reason":"bench supply"}));
    let valid_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let base: Value = serde_json::from_slice(&valid_docs["project.json"]).unwrap();

    let mut older = base.clone();
    older["format"] = json!("pcbcraft-project/63");
    let mut docs = valid_docs.clone();
    docs.insert("project.json".into(), serde_json::to_vec(&older).unwrap());
    assert!(decode_documents(&docs).unwrap_err().contains("external_power_sources requires"));

    for bad_field in [
        json!([]),
        json!(null),
        json!([[{"kind":"pin","part":connector_part,"terminal":"1"}, "bench"]]),
        json!([{"target":valid_pin,"reason":"bench"},{"target":valid_pin,"reason":"again"}]),
        json!([{"target":valid_pin,"reason":" padded "}]),
        json!([{"target":{"kind":"net","net":Uuid::nil()},"reason":"bench"}]),
        json!([{"target":valid_pin,"reason":"bench","extra":true}]),
    ] {
        let mut mutated = base.clone();
        mutated["external_power_sources"] = bad_field.clone();
        let mut docs = valid_docs.clone();
        docs.insert("project.json".into(), serde_json::to_vec(&mutated).unwrap());
        assert!(decode_documents(&docs).is_err(), "malformed external_power_sources should fail: {bad_field}");
    }
}

/// The project enforces the bounded declaration cap (`MAX_EXTERNAL_SOURCES`) on both storage
/// decode and live command edits.
#[test]
fn external_source_enforces_declaration_cap() {
    let records: Vec<ExternalPowerSource> = (1..=MAX_EXTERNAL_SOURCES + 1)
        .map(|i| ExternalPowerSource { target: ExternalSourceTarget::Net { net: Uuid::from_u128(i as u128) }, reason: "bench".into() })
        .collect();
    assert!(read_external_sources(records).unwrap_err().contains("at most 256"));
    let exact: Vec<ExternalPowerSource> = (1..=MAX_EXTERNAL_SOURCES)
        .map(|i| ExternalPowerSource { target: ExternalSourceTarget::Net { net: Uuid::from_u128(i as u128) }, reason: "bench".into() })
        .collect();
    assert_eq!(read_external_sources(exact).unwrap().len(), MAX_EXTERNAL_SOURCES);
}
