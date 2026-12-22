//! Group bus labels and cross-sheet bus entries: grammar, netlist resolution, mismatch reporting,
//! wire refusals, current sheet storage and dry-run previews.
use super::*;
use crate::net_labels::bus;

/// Build a two-sheet fixture matching a parent group bus `USB{DP DM}` placed on a child bus sheet
/// entry `USB{DP DM}` with local labels `USB.DP`/`USB.DM` on the parent and `DP`/`DM` on the
/// child. Returns `(session, parent, child, child_bus_id, parent_bus_id, [p_dp, p_dm, c_dp, c_dm])`.
fn usb_sheet_fixture() -> (Session, SheetTarget, SheetTarget, String, String, [Terminal; 4]) {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"UsbPort","x_nm":20*G,"y_nm":10*G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;

    let p_dp = resistor(&mut s, parent, 0);
    let p_dm = resistor(&mut s, parent, -20 * G);
    label(&mut s, parent, p_dp, "USB.DP", "local");
    label(&mut s, parent, p_dm, "USB.DM", "local");

    let c_dp = resistor(&mut s, child, 0);
    let c_dm = resistor(&mut s, child, 20 * G);
    label(&mut s, child, c_dp, "DP", "local");
    label(&mut s, child, c_dm, "DM", "local");

    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"USB{DP DM}","direction":"bidirectional","x_nm":0,"y_nm":-10*G,"bus":true}));
    let child_bus_id = format!("label-{}", s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id);
    let pin_at = s
        .project()
        .unwrap()
        .for_sheet(parent)
        .unwrap()
        .sheet_pins(&s.project().unwrap().for_sheet(parent).unwrap().sheet_symbols()[0])
        .next()
        .unwrap()
        .at;
    apply(&mut s, ADD, json!({"sheet":parent.id(),"name":"USB{DP DM}","style":"bus","x_nm":pin_at.x_nm,"y_nm":pin_at.y_nm}));
    let parent_bus_id = s.project().unwrap().for_sheet(parent).unwrap().net_labels().last().unwrap().object_id();
    (s, parent, child, child_bus_id, parent_bus_id, [p_dp, p_dm, c_dp, c_dm])
}

/// Net names of the exported netlist, sorted for deterministic comparison.
fn sorted_net_names(s: &Session) -> Vec<String> {
    let mut names: Vec<_> = s.project().unwrap().netlist().unwrap().netlist.nets.into_iter().map(|net| net.name).collect();
    names.sort();
    names
}

/// Parent `USB{DP DM}` placed on a child bus sheet entry `USB{DP DM}` with local `DP`/`DM` inside
/// the child yields exactly two nets, `USB.DP` and `USB.DM`, each joining parent and child pins.
/// Removing `DM` from the child's bus label reports the mismatch and splits `USB.DM` from child
/// `DM`; one undo restores both connectivity and clean inspection.
#[test]
fn group_bus_through_sheet_entry_and_mismatch_undo() {
    let (mut s, parent, child, child_bus_id, parent_bus_id, [p_dp, p_dm, c_dp, c_dm]) = usb_sheet_fixture();

    assert_eq!(sorted_net_names(&s), ["USB.DM", "USB.DP"]);
    let graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(graph.net_for(p_dp).unwrap(), graph.net_for(c_dp).unwrap());
    assert_eq!(graph.net_for(p_dm).unwrap(), graph.net_for(c_dm).unwrap());
    assert_ne!(graph.net_for(p_dp).unwrap(), graph.net_for(p_dm).unwrap());
    assert!(s.project().unwrap().netlist().unwrap().netlist.nets.iter().all(|net| !net.names.iter().any(|name| name.contains('{'))));

    let documents = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = persistence::decode_documents(&documents).unwrap();
    let restored = reopened.electrical_connectivity();
    assert_eq!(restored.net_for(p_dp), restored.net_for(c_dp));
    assert_eq!(restored.net_for(p_dm), restored.net_for(c_dm));
    assert_ne!(restored.net_for(p_dp), restored.net_for(p_dm));
    assert_eq!(persistence::encode_documents(reopened).unwrap(), documents);

    let parent_view = s.project().unwrap().for_sheet(parent).unwrap().inspect_schematic();
    let parent_bus = s.execute(bus::INSPECT, &json!({"sheet":parent.id(),"id":parent_bus_id})).unwrap();
    assert!(parent_bus.get("mismatches").is_none());
    let pin = &parent_view["sheet_symbols"][0]["pins"][0];
    assert_eq!(pin["bus"], json!(true));
    assert!(pin.get("members").is_none());
    assert!(pin.get("endpoint").is_none());
    assert!(pin.get("mismatches").is_none());

    // Remove DM from the child's bus hierarchical label.
    apply(
        &mut s,
        hierarchy::EDIT_LABEL,
        json!({"sheet":child.id(),"id":child_bus_id,"name":"USB{DP}","direction":"bidirectional","x_nm":0,"y_nm":-10*G,"bus":true}),
    );

    assert_eq!(sorted_net_names(&s), ["DM", "USB.DM", "USB.DP"]);
    let graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(graph.net_for(p_dp).unwrap(), graph.net_for(c_dp).unwrap());
    assert_ne!(graph.net_for(p_dm).unwrap(), graph.net_for(c_dm).unwrap());

    let parent_bus = s.execute(bus::INSPECT, &json!({"sheet":parent.id(),"id":parent_bus_id})).unwrap();
    let label_mismatches = parent_bus["mismatches"].as_array().unwrap();
    assert_eq!(label_mismatches.len(), 1);
    assert_eq!(label_mismatches[0]["member"], "DM");
    assert_eq!(label_mismatches[0]["reason"], "missing_in_child");

    let pin_detail = s.execute(bus::INSPECT_ENTRY, &json!({"sheet":parent.id(),"id":child_bus_id})).unwrap();
    let pin_mismatches = pin_detail["mismatches"].as_array().unwrap();
    assert_eq!(pin_mismatches.len(), 1);
    assert_eq!(pin_mismatches[0]["member"], "DM");
    assert_eq!(pin_mismatches[0]["reason"], "missing_in_child");

    let child_detail = s.execute(bus::INSPECT_ENTRY, &json!({"sheet":child.id(),"id":child_bus_id})).unwrap();
    let child_mismatches = child_detail["mismatches"].as_array().unwrap();
    assert_eq!(child_mismatches.len(), 1);
    assert_eq!(child_mismatches[0]["member"], "DM");
    assert_eq!(child_mismatches[0]["reason"], "missing_in_child");

    let report = s.execute(crate::erc::RUN, &json!({})).unwrap();
    let pairing = &report["erc_report"]["rules"][2];
    assert_eq!(pairing["total_findings"], 1);
    assert_eq!(pairing["result"]["hierarchy_pairing"]["findings"][0]["rule"], "bus_member_mismatch");

    // One undo restores the member, clears every mismatch and rejoins USB.DM.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(sorted_net_names(&s), ["USB.DM", "USB.DP"]);
    let graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(graph.net_for(p_dm).unwrap(), graph.net_for(c_dm).unwrap());
    let pin = s.execute(bus::INSPECT_ENTRY, &json!({"sheet":parent.id(),"id":child_bus_id})).unwrap();
    assert!(pin.get("mismatches").is_none());
    assert_eq!(crate::erc::hierarchy_pairing::check(s.project().unwrap(), s.revision()).total_findings, 0);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(sorted_net_names(&s), ["DM", "USB.DM", "USB.DP"]);
    assert_eq!(crate::erc::hierarchy_pairing::check(s.project().unwrap(), s.revision()).total_findings, 1);
}

/// Accepting a missing DM must not hide a different mismatch at the same child port.
#[test]
fn bus_waiver_tracks_parent_members_and_undo() {
    use crate::erc::{self, waivers};

    let (mut s, parent, _, _, id, [p_dp, p_dm, c_dp, c_dm]) = usb_sheet_fixture();
    let at = s.project().unwrap().for_sheet(parent).unwrap().net_labels().iter().find(|l| l.object_id() == id).unwrap().at;
    let params = |name: &str| json!({"sheet":parent.id(),"id":id,"name":name,"style":"bus","x_nm":at.x_nm,"y_nm":at.y_nm});
    apply(&mut s, SET, params("USB{DP}"));
    let report = erc::run(s.project().unwrap(), s.revision());
    let pairing = report.hierarchy_pairing().unwrap();
    assert_eq!(pairing.total_findings, 1);
    let key = &pairing.findings[0].key;
    apply(&mut s, waivers::WAIVE, json!({"finding":{"key":key},"reason":"DM intentionally absent"}));
    let assert_waived = |s: &Session| {
        let report = erc::run(s.project().unwrap(), s.revision());
        assert_eq!(report.hierarchy_pairing().unwrap().total_findings, 0);
        assert_eq!(report.waived.len(), 1);
        assert_eq!(&report.waived[0].id.key, key);
        assert!(report.stale_waivers.is_empty());
    };
    assert_waived(&s);

    apply(&mut s, SET, params("USB{XX DM}"));
    let graph = s.project().unwrap().electrical_connectivity();
    assert_ne!(graph.net_for(p_dp).unwrap(), graph.net_for(c_dp).unwrap());
    assert_eq!(graph.net_for(p_dm).unwrap(), graph.net_for(c_dm).unwrap());
    let changed = erc::run(s.project().unwrap(), s.revision());
    let pairing = changed.hierarchy_pairing().unwrap();
    assert_eq!(pairing.total_findings, 1);
    assert_eq!(&pairing.findings[0].key, key);
    assert!(changed.waived.is_empty());
    assert_eq!(changed.stale_waivers.len(), 1);
    assert_eq!(changed.stale_waivers[0].status, waivers::Stale::Changed);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_waived(&s);
}

/// Parent pin inspection uses the colocated parent's qualified name and ignores the unrelated
/// scalar `USB.DP` that would have matched the child's spelling instead.
#[test]
fn bus_pin_inspects_the_paired_parent_prefix() {
    let (mut s, parent, _, port_id, parent_bus_id, [unrelated, _, child_dp, _]) = usb_sheet_fixture();
    let host_dp = resistor(&mut s, parent, 40 * G);
    label(&mut s, parent, host_dp, "HOST.DP", "local");
    let at = s.project().unwrap().for_sheet(parent).unwrap().net_labels().iter().find(|l| l.object_id() == parent_bus_id).unwrap().at;
    apply(&mut s, SET, json!({"sheet":parent.id(),"id":parent_bus_id,"name":"HOST{DP}","style":"bus","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let p = s.project().unwrap();
    let graph = p.electrical_connectivity();
    assert_eq!(graph.net_for(host_dp).unwrap(), graph.net_for(child_dp).unwrap());
    assert_ne!(graph.net_for(unrelated).unwrap(), graph.net_for(child_dp).unwrap());
    let pin = s.execute(bus::INSPECT_ENTRY, &json!({"sheet":parent.id(),"id":port_id})).unwrap();
    assert_eq!(
        pin["members"],
        json!([
            {"name":"HOST.DP","local":"DP","net":"HOST.DP"},
            {"name":null,"local":"DM","net":null}
        ])
    );
}

/// Distinct parent names at the same pin do not short through a child member. A nonambiguous
/// sibling member still bridges without a false `missing_in_parent`, and inspection reports only
/// the ambiguous member across both parent labels.
#[test]
fn coincident_parent_bus_labels_do_not_short_distinct_nets() {
    let (mut s, parent, child, port_id, usb_bus_id, [usb_dp, usb_dm, child_dp, child_dm]) = usb_sheet_fixture();
    let host_dp = resistor(&mut s, parent, 40 * G);
    label(&mut s, parent, host_dp, "HOST.DP", "local");
    let own = s.project().unwrap().for_sheet(parent).unwrap();
    let sheet_symbol_id = format!("sheet-symbol-{}", own.sheet_symbols()[0].id);
    let at = own.sheet_pins(&own.sheet_symbols()[0]).next().unwrap().at;
    apply(&mut s, ADD, json!({"sheet":parent.id(),"name":"HOST{DP}","style":"bus","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let host_bus_id = s.project().unwrap().for_sheet(parent).unwrap().net_labels().last().unwrap().object_id();
    let p = s.project().unwrap();
    let graph = p.electrical_connectivity();
    let dp_nets = [usb_dp, host_dp, child_dp].map(|end| graph.net_for(end).unwrap());
    assert_eq!(BTreeSet::from(dp_nets).len(), 3);
    assert_eq!(graph.net_for(usb_dm).unwrap(), graph.net_for(child_dm).unwrap());

    let expected_entry_mismatches = json!([
        {"bus_label": usb_bus_id, "member": "DP", "reason": "ambiguous_in_parent"},
        {"bus_label": host_bus_id, "member": "DP", "reason": "ambiguous_in_parent"}
    ]);
    let pin = s.execute(bus::INSPECT_ENTRY, &json!({"sheet":parent.id(),"id":port_id})).unwrap();
    assert_eq!(
        pin["members"],
        json!([
            {"name": null, "local": "DP", "net": null},
            {"name": "USB.DM", "local": "DM", "net": "USB.DM"}
        ])
    );
    assert_eq!(pin["mismatches"], expected_entry_mismatches);

    let child_port = s.execute(bus::INSPECT_ENTRY, &json!({"sheet":child.id(),"id":port_id})).unwrap();
    assert_eq!(child_port["mismatches"], expected_entry_mismatches);

    let expected_label_mismatches = json!([
        {"sheet_symbol": sheet_symbol_id, "pin": port_id, "member": "DP", "reason": "ambiguous_in_parent"}
    ]);
    let usb_bus = s.execute(bus::INSPECT, &json!({"sheet":parent.id(),"id":usb_bus_id})).unwrap();
    assert_eq!(usb_bus["mismatches"], expected_label_mismatches);
    let host_bus = s.execute(bus::INSPECT, &json!({"sheet":parent.id(),"id":host_bus_id})).unwrap();
    assert_eq!(host_bus["mismatches"], expected_label_mismatches);
}

/// Split same-group parent bus labels (`USB{DP}` + `USB{DM}`) paired with a combined child bus
/// entry (`USB{DP DM}`) bridge all members with zero mismatches. Adding an unmatched child member
/// reports only that unmatched member as `missing_in_parent`.
#[test]
fn split_same_group_parent_bus_labels_bridge_without_false_mismatches() {
    let (mut s, parent, child, port_id, first_bus_id, [p_dp, p_dm, c_dp, c_dm]) = usb_sheet_fixture();
    let own = s.project().unwrap().for_sheet(parent).unwrap();
    let sheet_symbol_id = format!("sheet-symbol-{}", own.sheet_symbols()[0].id);
    apply(&mut s, SET, json!({"sheet":parent.id(),"id":first_bus_id,"name":"USB{DP}","style":"bus","x_nm":0,"y_nm":-10*G}));
    apply(&mut s, ADD, json!({"sheet":parent.id(),"name":"USB{DM}","style":"bus","x_nm":10*G,"y_nm":-10*G}));
    let second_bus_id = s.project().unwrap().for_sheet(parent).unwrap().net_labels().last().unwrap().object_id();

    assert_eq!(sorted_net_names(&s), ["USB.DM", "USB.DP"]);
    let graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(graph.net_for(p_dp).unwrap(), graph.net_for(c_dp).unwrap());
    assert_eq!(graph.net_for(p_dm).unwrap(), graph.net_for(c_dm).unwrap());

    let pin = s.execute(bus::INSPECT_ENTRY, &json!({"sheet":parent.id(),"id":port_id})).unwrap();
    assert_eq!(
        pin["members"],
        json!([
            {"name": "USB.DP", "local": "DP", "net": "USB.DP"},
            {"name": "USB.DM", "local": "DM", "net": "USB.DM"}
        ])
    );
    assert!(pin.get("mismatches").is_none());
    assert!(s.execute(bus::INSPECT_ENTRY, &json!({"sheet":child.id(),"id":port_id})).unwrap().get("mismatches").is_none());
    assert!(s.execute(bus::INSPECT, &json!({"sheet":parent.id(),"id":first_bus_id})).unwrap().get("mismatches").is_none());
    assert!(s.execute(bus::INSPECT, &json!({"sheet":parent.id(),"id":second_bus_id})).unwrap().get("mismatches").is_none());

    // Add a genuinely unmatched child member ID; only ID is reported as missing_in_parent.
    apply(
        &mut s,
        hierarchy::EDIT_LABEL,
        json!({"sheet":child.id(),"id":port_id,"name":"USB{DP DM ID}","direction":"bidirectional","x_nm":0,"y_nm":-10*G,"bus":true}),
    );
    let pin = s.execute(bus::INSPECT_ENTRY, &json!({"sheet":parent.id(),"id":port_id})).unwrap();
    assert_eq!(
        pin["members"],
        json!([
            {"name": "USB.DP", "local": "DP", "net": "USB.DP"},
            {"name": "USB.DM", "local": "DM", "net": "USB.DM"},
            {"name": null, "local": "ID", "net": null}
        ])
    );
    assert_eq!(
        pin["mismatches"],
        json!([
            {"bus_label": first_bus_id, "member": "ID", "reason": "missing_in_parent"},
            {"bus_label": second_bus_id, "member": "ID", "reason": "missing_in_parent"}
        ])
    );
    let expected_label_mismatches = json!([
        {"sheet_symbol": sheet_symbol_id, "pin": port_id, "member": "ID", "reason": "missing_in_parent"}
    ]);
    assert_eq!(s.execute(bus::INSPECT, &json!({"sheet":parent.id(),"id":first_bus_id})).unwrap()["mismatches"], expected_label_mismatches);
    assert_eq!(s.execute(bus::INSPECT, &json!({"sheet":parent.id(),"id":second_bus_id})).unwrap()["mismatches"], expected_label_mismatches);
}

/// Declaring a bus with no matching contact on either of its sheets does not rename an unrelated
/// net that happens to carry both spellings. Adding real links later still leaves that net alone.
#[test]
fn bus_primary_preference_does_not_escape_its_resolved_net() {
    let mut s = session();
    let root = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"BusChild","x_nm":20*G,"y_nm":10*G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Independent","x_nm":-20*G,"y_nm":10*G}));
    let independent = s.project().unwrap().sheets().map(|sheet| sheet.target).find(|target| *target != root && *target != child).unwrap();
    let separate = resistor(&mut s, independent, 0);
    label(&mut s, independent, separate, "DP", "local");
    label(&mut s, independent, separate, "USB.DP", "local");
    assert_eq!(sorted_net_names(&s), ["DP"]);
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"USB{DP}","direction":"input","x_nm":0,"y_nm":-10*G,"bus":true}));
    assert_eq!(sorted_net_names(&s), ["DP"]);
    let parent_dp = resistor(&mut s, root, 0);
    let child_dp = resistor(&mut s, child, 0);
    label(&mut s, root, parent_dp, "USB.DP", "local");
    label(&mut s, child, child_dp, "DP", "local");
    let graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(graph.net_for(parent_dp).unwrap(), graph.net_for(child_dp).unwrap());
    assert_ne!(graph.net_for(separate).unwrap(), graph.net_for(child_dp).unwrap());
    assert_eq!(sorted_net_names(&s), ["DP", "USB.DP"]);
}

/// A vector spelling accepted by P1 is still recognized when read from the saved sheet, even
/// though its prefix contains braces rather than looking like an ordinary vector prefix.
#[test]
fn saved_p1_vector_with_brace_prefix_reopens() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    apply(&mut s, ADD, json!({"name":"D[0..1]","style":"bus","x_nm":0,"y_nm":0}));
    let mut docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let path = format!("sheets/{}.json", sheet.id());
    let text = std::str::from_utf8(&docs[&path]).unwrap().replace("D[0..1]", "A{B}[0..1]");
    docs.insert(path, text.into_bytes());
    let reopened = persistence::decode_documents(&docs).unwrap();
    s.open_snapshot(reopened.clone());
    let value = s.execute(bus::INSPECT, &json!({"id":reopened.net_labels()[0].object_id()})).unwrap();
    assert_eq!(
        value["members"],
        json!([
            {"name":"A{B}0","net":null}, {"name":"A{B}1","net":null}
        ])
    );
    assert_eq!(persistence::encode_documents(reopened).unwrap(), docs);
}

/// Reordering the child must neither cross-wire the pair nor silently ignore the order.
#[test]
fn group_bus_requires_matching_position_and_name() {
    let (mut s, parent, child, child_bus_id, _, [p_dp, p_dm, c_dp, c_dm]) = usb_sheet_fixture();
    apply(
        &mut s,
        hierarchy::EDIT_LABEL,
        json!({"sheet":child.id(),"id":child_bus_id,"name":"USB{DM DP}","direction":"bidirectional","x_nm":0,"y_nm":-10*G,"bus":true}),
    );
    assert_eq!(sorted_net_names(&s), ["DM", "DP", "USB.DM", "USB.DP"]);
    let graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(BTreeSet::from([p_dp, p_dm, c_dp, c_dm].map(|pin| graph.net_for(pin).unwrap())).len(), 4);
    let pin = s.execute(bus::INSPECT_ENTRY, &json!({"sheet":parent.id(),"id":child_bus_id})).unwrap();
    assert_eq!(pin["mismatches"][0]["reason"], "position_mismatch");
    assert_eq!(crate::erc::hierarchy_pairing::check(s.project().unwrap(), s.revision()).total_findings, 1);
}

/// A group bus may include vector items (`DATA{D[0..3] CLK}`), expanding to `DATA.D0..DATA.D3` and
/// `DATA.CLK` on the parent and joining `D0..D3` and `CLK` inside the child.
#[test]
fn nested_vector_in_group_bus_bridges_sheets() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"DataPort","x_nm":20*G,"y_nm":10*G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;

    let p_d0 = resistor(&mut s, parent, 0);
    let p_clk = resistor(&mut s, parent, -20 * G);
    label(&mut s, parent, p_d0, "DATA.D0", "local");
    label(&mut s, parent, p_clk, "DATA.CLK", "local");

    let c_d0 = resistor(&mut s, child, 0);
    let c_clk = resistor(&mut s, child, 20 * G);
    label(&mut s, child, c_d0, "D0", "local");
    label(&mut s, child, c_clk, "CLK", "local");

    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"DATA{D[0..3] CLK}","direction":"input","x_nm":0,"y_nm":-10*G,"bus":true}));
    apply(&mut s, ADD, json!({"sheet":parent.id(),"name":"DATA{D[0..3] CLK}","style":"bus","x_nm":0,"y_nm":-10*G}));

    assert_eq!(sorted_net_names(&s), ["DATA.CLK", "DATA.D0"]);
    let graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(graph.net_for(p_d0).unwrap(), graph.net_for(c_d0).unwrap());
    assert_eq!(graph.net_for(p_clk).unwrap(), graph.net_for(c_clk).unwrap());
}

/// Group bus grammar accepts valid groups, nested vectors and 64-member limits, and refuses every
/// malformed spelling with a descriptive `"a bus ..."` message.
#[test]
fn group_bus_grammar_limits_and_refusals() {
    assert_eq!(bus::members("USB{DP DM}").unwrap(), ["USB.DP", "USB.DM"]);
    assert_eq!(bus::members("USB{DP}").unwrap(), ["USB.DP"]);
    assert_eq!(bus::members("DATA{D[0..3] CLK}").unwrap(), ["DATA.D0", "DATA.D1", "DATA.D2", "DATA.D3", "DATA.CLK"]);
    assert_eq!(bus::members("G{D[0..62] CLK}").unwrap().len(), bus::MAX_WIDTH);

    for bad in [
        "{DP}",
        "USB{}",
        "USB{DP",
        "USB{DP}extra",
        "USB{A{B}}",
        "USB{ DP}",
        "USB{DP }",
        "USB{DP  DM}",
        "USB{DP\tDM}",
        "U.SB{DP}",
        "USB{D.P}",
        "DATA{A.B[0..1]}",
        "DATA{.B[0..1]}",
        "DATA{A.[0..1]}",
        "USB{DP DP}",
        "DATA{D[0..1] D1}",
        "DATA{D[0..0]}",
        "G{D[0..63] CLK}",
    ] {
        let error = bus::members(bad).unwrap_err();
        assert!(error.starts_with("a bus "), "{bad:?}: {error}");
    }
}

/// Literal braces on an ordinary local or hierarchical label keep their single-net meaning.
#[test]
fn literal_brace_name_stays_one_net() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    let a = resistor(&mut s, main, 0);
    let b = resistor(&mut s, main, 20 * G);
    label(&mut s, main, a, "USB{DP DM}", "local");
    label(&mut s, main, b, "USB.DP", "local");
    assert_eq!(sorted_net_names(&s), ["USB.DP", "USB{DP DM}"]);
    let graph = s.project().unwrap().electrical_connectivity();
    assert_ne!(graph.net_for(a).unwrap(), graph.net_for(b).unwrap());
}

/// Bus hierarchical labels and bus sheet pins cannot end single-net wires, and an ordinary
/// hierarchical label with an attached wire cannot be turned into a bus.
#[test]
fn bus_hierarchical_labels_cannot_end_wires() {
    let (mut s, parent, child, child_bus_id, _, _) = usb_sheet_fixture();
    let pin_a = resistor(&mut s, child, 40 * G);
    let sym = s.project().unwrap().for_sheet(child).unwrap().symbols().last().unwrap().id();
    let wire_to_label = json!({
        "sheet": child.id(),
        "from": {"symbol": sym, "terminal": pin_a.number()},
        "to": {"label": child_bus_id},
        "bends": [],
        "expected_revision": s.revision(),
    });
    assert!(matches!(s.apply(DRAW_WIRE, &wire_to_label), Err(CommandError::NotFound(reason)) if reason == "wire endpoint does not exist"));

    let p_res = resistor(&mut s, parent, -40 * G);
    let p_sym = s.project().unwrap().for_sheet(parent).unwrap().symbols().last().unwrap().id();
    let wire_to_pin = json!({
        "sheet": parent.id(),
        "from": {"symbol": p_sym, "terminal": p_res.number()},
        "to": {"sheet_pin": child_bus_id},
        "bends": [],
        "expected_revision": s.revision(),
    });
    assert!(matches!(s.apply(DRAW_WIRE, &wire_to_pin), Err(CommandError::NotFound(reason)) if reason == "wire endpoint does not exist"));

    // Use a valid right-angle route to an ordinary label so conversion, not wire geometry,
    // is the operation under test.
    let pin_at = s.project().unwrap().for_sheet(child).unwrap().terminal_position(pin_a).unwrap();
    let at = Point { x_nm: pin_at.x_nm + 5 * G, y_nm: pin_at.y_nm + 10 * G };
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"SIG","direction":"input","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let label_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels().last().unwrap().id;
    let ord_id = format!("label-{label_id}");
    apply(
        &mut s,
        DRAW_WIRE,
        json!({"sheet":child.id(),"from":{"symbol":sym,"terminal":pin_a.number()},"to":{"label":ord_id},"bends":[{"x_nm":pin_at.x_nm,"y_nm":at.y_nm}]}),
    );
    let before = s.snapshot().unwrap();
    let child_before = before.for_sheet(child).unwrap();
    assert!(child_before.wires().iter().any(|w| w.endpoints().contains(&WireEndpoint::Label(label_id))));
    let revision = s.revision();
    let convert = json!({
        "sheet": child.id(),
        "id": ord_id,
        "name": "SIG{A B}",
        "direction": "input",
        "x_nm": at.x_nm,
        "y_nm": at.y_nm,
        "bus": true,
        "expected_revision": revision,
    });
    assert!(matches!(
        s.apply(hierarchy::EDIT_LABEL, &convert),
        Err(CommandError::InvalidParams(reason)) if reason == "a bus hierarchical label cannot end a wire; connect its members through ordinary labels"
    ));
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A wire through the old anchor connects even without a label endpoint.
#[test]
fn child_label_on_wire_segment_cannot_become_bus() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"Child","x_nm":20*G,"y_nm":10*G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, DRAW_WIRE, json!({"sheet":child.id(),"from":{"x_nm":-5*G,"y_nm":0},"to":{"x_nm":5*G,"y_nm":0},"bends":[]}));
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"SIG","direction":"input","x_nm":0,"y_nm":0}));
    let before = s.snapshot().unwrap();
    let sheet = before.for_sheet(child).unwrap();
    let id = sheet.hierarchical_labels()[0].id;
    let ends = sheet.wires()[0].endpoints();
    assert!(!ends.contains(&WireEndpoint::Label(id)));
    let nets = before.electrical_connectivity();
    let net = nets.net_index_for_endpoint(ends[0]).unwrap();
    assert_eq!(nets.net_index_for_endpoint(WireEndpoint::Label(id)), Some(net));
    let revision = s.revision();
    for y in [0, 5 * G] {
        let convert = json!({
            "sheet":child.id(),"id":format!("label-{id}"),"name":"SIG{A B}","direction":"input",
            "x_nm":0,"y_nm":y,"bus":true,"expected_revision":revision
        });
        assert!(matches!(
            s.apply(hierarchy::EDIT_LABEL, &convert),
            Err(CommandError::InvalidParams(reason)) if reason == "a hierarchical label touching an electrical contact cannot become a bus"
        ));
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
}

/// Old anchors remain protected even if the edit tries to change their positions. Exercise
/// net labels and power terminals at both ends of a scalar interface, without any wires.
#[test]
fn scalar_interface_with_named_contact_cannot_become_bus() {
    for (on_parent, power) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut s = session();
        let parent = s.project().unwrap().sheet_target();
        apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"Child","x_nm":20*G,"y_nm":10*G}));
        let child = s.project().unwrap().sheets().nth(1).unwrap().target;
        apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"SIG","direction":"input","x_nm":0,"y_nm":0}));
        let root = s.project().unwrap().for_sheet(parent).unwrap();
        let pin = root.sheet_pins(&root.sheet_symbols()[0]).next().unwrap();
        let label_id = format!("label-{}", pin.label.id);
        let (sheet, at) = if on_parent { (parent, pin.at) } else { (child, pin.label.at) };
        if power {
            let definition = s.libraries().latest_symbol("power", "vcc").unwrap();
            let revision = definition.revision();
            let digest = library::sources::symbol_digest(&definition).unwrap();
            apply(
                &mut s,
                PLACE_SYMBOL,
                json!({"sheet":sheet.id(),"library":"power","definition":"vcc","definition_revision":revision,"definition_digest":digest,"x_nm":at.x_nm,"y_nm":at.y_nm}),
            );
            assert!(s.project().unwrap().for_sheet(sheet).unwrap().power_terminals().any(|(_, _, p)| p == at));
        } else {
            apply(&mut s, ADD, json!({"sheet":sheet.id(),"name":"Contact","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
        }
        let before = s.snapshot().unwrap();
        let revision = s.revision();
        let convert = json!({"sheet":child.id(),"id":label_id,"name":"SIG{A B}","direction":"output","x_nm":5*G,"y_nm":0,"bus":true,"expected_revision":revision});
        assert!(
            matches!(
                s.apply(hierarchy::EDIT_LABEL, &convert),
                Err(CommandError::InvalidParams(reason)) if reason == "a hierarchical label touching an electrical contact cannot become a bus"
            ),
            "on_parent={on_parent}, power={power}"
        );
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
}

/// A repeated scalar anchor from KiCad is a local label elsewhere on the child, not a bus
/// member. Refuse conversion before a simultaneous rename can alter that local label.
#[test]
fn scalar_interface_with_imported_aliases_cannot_become_bus() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"Child","x_nm":20*G,"y_nm":10*G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"SIG","direction":"input","x_nm":0,"y_nm":0}));
    apply(&mut s, ADD, json!({"sheet":child.id(),"name":"SIG","style":"local","x_nm":10*G,"y_nm":0}));
    let project = s.project().unwrap().for_sheet(child).unwrap();
    let label_id = format!("label-{}", project.hierarchical_labels()[0].id);
    let alias_id = project.net_labels()[0].id;
    let path = format!("sheets/{}.json", child.id());
    let mut documents = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let mut document: Value = serde_json::from_slice(&documents[&path]).unwrap();
    document["labels"][0]["imported_aliases"] = json!([alias_id]);
    documents.insert(path, serde_json::to_vec(&document).unwrap());
    s.open_snapshot(persistence::decode_documents(&documents).unwrap());

    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let convert =
        json!({"sheet":child.id(),"id":label_id,"name":"SIG{A B}","direction":"input","x_nm":0,"y_nm":0,"bus":true,"expected_revision":revision});
    assert!(matches!(
        s.apply(hierarchy::EDIT_LABEL, &convert),
        Err(CommandError::InvalidParams(reason)) if reason == "a hierarchical label with imported aliases cannot become a bus"
    ));
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(before.for_sheet(child).unwrap().net_labels()[0].name, "SIG");
}

/// Both native formats that support bus ports accept imported aliases on scalar ports only.
#[test]
fn native_bus_hierarchical_labels_reject_imported_scalar_aliases() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"Child","x_nm":20*G,"y_nm":10*G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"SIG{A B}","direction":"input","x_nm":0,"y_nm":0}));
    apply(&mut s, ADD, json!({"sheet":child.id(),"name":"SIG{A B}","style":"local","x_nm":10*G,"y_nm":0}));
    let alias_id = s.project().unwrap().for_sheet(child).unwrap().net_labels()[0].id;
    let path = format!("sheets/{}.json", child.id());
    let mut documents = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let base: Value = serde_json::from_slice(&documents[&path]).unwrap();
    for format in [persistence::CURRENT_SHEET_FORMAT, "pcbcraft-sheet/11"] {
        let mut scalar = base.clone();
        scalar["format"] = json!(format);
        scalar["labels"][0]["imported_aliases"] = json!([alias_id]);
        if format == "pcbcraft-sheet/11" {
            scalar["labels"][0]["parent_pin"] = json!({"edge":"top","offset_nm":4*G});
        }
        documents.insert(path.clone(), serde_json::to_vec(&scalar).unwrap());
        let decoded = persistence::decode_documents(&documents).unwrap();
        let sheet = decoded.for_sheet(child).unwrap();
        let port = &sheet.hierarchical_labels()[0];
        assert!(!port.bus);
        assert_eq!(port.imported_aliases.as_slice(), &[alias_id]);
        assert_eq!(sheet.net_labels()[0].name, "SIG{A B}");

        let mut bus = scalar;
        bus["labels"][0]["bus"] = json!(true);
        documents.insert(path.clone(), serde_json::to_vec(&bus).unwrap());
        assert_eq!(persistence::decode_documents(&documents).unwrap_err(), "a bus hierarchical label cannot have imported scalar aliases");
    }
}

/// A bus rename must not touch ordinary local labels, even at the same spelling.
#[test]
fn renaming_bus_hierarchical_label_preserves_literal_scalar_net() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"Child","x_nm":20*G,"y_nm":10*G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    let a = resistor(&mut s, child, 0);
    let b = resistor(&mut s, child, 20 * G);
    label(&mut s, child, a, "SIG{A B}", "local");
    label(&mut s, child, b, "SIG{A B}", "local");
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"SIG{A B}","direction":"input","x_nm":0,"y_nm":-10*G,"bus":true}));
    let project = s.project().unwrap();
    let port_id = project.for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let graph = project.electrical_connectivity();
    assert_eq!(graph.net_for(a).unwrap(), graph.net_for(b).unwrap());
    assert_eq!(sorted_net_names(&s), ["SIG{A B}"]);

    // Omit `bus` to exercise an ordinary rename that retains the existing scope.
    apply(
        &mut s,
        hierarchy::EDIT_LABEL,
        json!({"sheet":child.id(),"id":format!("label-{port_id}"),"name":"NEXT{A B}","direction":"input","x_nm":0,"y_nm":-10*G}),
    );
    let project = s.project().unwrap();
    let sheet = project.for_sheet(child).unwrap();
    let port = &sheet.hierarchical_labels()[0];
    assert_eq!(port.id, port_id);
    assert!(port.bus);
    assert_eq!(port.name, "NEXT{A B}");
    assert_eq!(sheet.net_labels().len(), 2);
    assert!(sheet.net_labels().iter().all(|label| label.style == Style::Local && label.name == "SIG{A B}"));
    let graph = project.electrical_connectivity();
    assert_eq!(graph.net_for(a).unwrap(), graph.net_for(b).unwrap());
    assert_eq!(sorted_net_names(&s), ["SIG{A B}"]);
}

/// The current sheet writer round-trips bus hierarchical labels without selecting a new format.
/// Format-9 documents carrying `bus: true` and unknown fields on hierarchical labels are refused.
#[test]
fn bus_hierarchical_label_storage_and_strict_serde() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"BusChild","x_nm":20*G,"y_nm":10*G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"USB{DP DM}","direction":"bidirectional","x_nm":0,"y_nm":-10*G,"bus":true}));

    let encoded = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let child_path = format!("sheets/{}.json", child.id());
    let parent_path = format!("sheets/{}.json", parent.id());
    let child_text = std::str::from_utf8(&encoded[&child_path]).unwrap();
    let parent_text = std::str::from_utf8(&encoded[&parent_path]).unwrap();
    let format = persistence::CURRENT_SHEET_FORMAT;
    assert!(child_text.contains(format));
    assert!(parent_text.contains(format));

    let decoded = persistence::decode_documents(&encoded).unwrap();
    let decoded_child = decoded.for_sheet(child).unwrap();
    assert!(decoded_child.hierarchical_labels()[0].bus);
    assert_eq!(decoded_child.hierarchical_labels()[0].name, "USB{DP DM}");

    // Negative raw-JSON test 1: bus: true inside a format-9 sheet is refused.
    let mut downgraded = encoded.clone();
    downgraded.insert(child_path, child_text.replacen(format, "pcbcraft-sheet/9", 1).into_bytes());
    assert!(persistence::decode_documents(&downgraded).unwrap_err().contains("bus hierarchical labels require"));

    // Negative raw-JSON test 2: unknown field on a hierarchical label is refused.
    let bad_label = json!({"id": 1, "name": "USB{DP DM}", "direction": "input", "at": {"x_nm": 0, "y_nm": 0}, "slot": 0, "bus": true, "extra": 1});
    assert!(serde_json::from_value::<hierarchy::Label>(bad_label).unwrap_err().to_string().contains("unknown field `extra`"));
}

/// A bus entry with an explicit top-edge pin keeps sheet/11 and uses the label at that pin,
/// not the same-prefix fallback at the old automatic position.
#[test]
fn explicit_parent_pin_position_pairs_bus_and_round_trips() {
    let (mut s, parent, child, _, _, [usb_dp, _, child_dp, _]) = usb_sheet_fixture();
    let host_dp = resistor(&mut s, parent, 40 * G);
    label(&mut s, parent, host_dp, "HOST.DP", "local");
    let child_path = format!("sheets/{}.json", child.id());
    let mut documents = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let mut child_json: Value = serde_json::from_slice(&documents[&child_path]).unwrap();
    child_json["format"] = json!("pcbcraft-sheet/11");
    child_json["labels"][0]["parent_pin"] = json!({"edge":"top","offset_nm":4*G});
    documents.insert(child_path.clone(), serde_json::to_vec(&child_json).unwrap());
    s.open_snapshot(persistence::decode_documents(&documents).unwrap());

    let root = s.project().unwrap().for_sheet(parent).unwrap();
    let block = &root.sheet_symbols()[0];
    let pin = root.sheet_pins(block).next().unwrap();
    assert_eq!(pin.edge, hierarchy::PinEdge::Top);
    let at = pin.at;
    assert_eq!(at, Point { x_nm: block.at.x_nm + 4 * G, y_nm: block.at.y_nm });
    apply(&mut s, ADD, json!({"sheet":parent.id(),"name":"HOST{DP}","style":"bus","x_nm":at.x_nm,"y_nm":at.y_nm}));

    let written = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let saved: Value = serde_json::from_slice(&written[&child_path]).unwrap();
    assert_eq!(saved["format"], "pcbcraft-sheet/11");
    assert_eq!(saved["labels"][0]["parent_pin"], child_json["labels"][0]["parent_pin"]);
    assert_eq!(saved["labels"][0]["bus"], true);
    let decoded = persistence::decode_documents(&written).unwrap();
    let graph = decoded.electrical_connectivity();
    assert_eq!(graph.net_for(host_dp).unwrap(), graph.net_for(child_dp).unwrap());
    assert_ne!(graph.net_for(usb_dp).unwrap(), graph.net_for(child_dp).unwrap());
}

/// Add, edit and delete hierarchical label support dry_run previews without advancing revision,
/// and pasting a bus hierarchical label with a net_name_suffix is refused.
#[test]
fn bus_hierarchical_label_dry_run_and_clipboard_suffix_refusal() {
    let (mut s, _, child, child_bus_id, _, _) = usb_sheet_fixture();
    let rev = s.revision();
    let preview = s
        .execute(
            hierarchy::EDIT_LABEL,
            &json!({
                "sheet": child.id(),
                "id": child_bus_id,
                "name": "USB{DP}",
                "direction": "bidirectional",
                "x_nm": 0,
                "y_nm": -10 * G,
                "bus": true,
                "dry_run": true,
                "expected_revision": rev,
            }),
        )
        .unwrap();
    assert_eq!(s.revision(), rev);
    assert!(!preview["changes"].as_array().unwrap().is_empty());

    let clip = s
        .execute(clipboard::COPY, &json!({"sheet":child.id(),"items":{"symbols":[],"wires":[]},"objects":[child_bus_id],"expected_revision":rev}))
        .unwrap();
    let text = clip["clipboard"].as_str().unwrap();
    let err = s
        .apply(clipboard::PASTE, &json!({"sheet":child.id(),"text":text,"x_nm":20*G,"y_nm":20*G,"net_name_suffix":"_A","expected_revision":rev}))
        .unwrap_err();
    assert!(err.to_string().contains("net-name suffix cannot rename bus hierarchical label"));
}

/// `schematic.inspect_bus_entry` works in read-only sessions for both child bus labels and parent
/// sheet pins, rejects scalar entries and missing sheet IDs, and keeps `apply` in sync.
#[test]
fn bus_entry_inspection_validates_scope_and_errors() {
    let (mut s, parent, child, child_bus_id, parent_bus_id, _) = usb_sheet_fixture();
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"SCALAR","direction":"input","x_nm":0,"y_nm":10*G}));
    let scalar_id = format!("label-{}", s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels().last().unwrap().id);
    let snapshot = s.snapshot().unwrap();

    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(snapshot.clone());
    let mut control = Session::default();
    control.open_snapshot(snapshot);

    for sheet in [parent, child] {
        let params = json!({"sheet": sheet.id(), "id": child_bus_id});
        let expected = control.execute(bus::INSPECT_ENTRY, &params).unwrap();
        let actual = reader.execute(bus::INSPECT_ENTRY, &params).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(actual["revision"], reader.apply(bus::INSPECT_ENTRY, &params).unwrap());
    }
    assert!(matches!(reader.execute(bus::INSPECT_ENTRY, &json!({"id": child_bus_id})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(reader.execute(bus::INSPECT_ENTRY, &json!({"sheet": parent.id(), "id": scalar_id})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(reader.execute(bus::INSPECT_ENTRY, &json!({"sheet": child.id(), "id": scalar_id})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(reader.execute(bus::INSPECT_ENTRY, &json!({"sheet": parent.id(), "id": parent_bus_id})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(reader.execute(bus::INSPECT_ENTRY, &json!({"sheet": parent.id(), "id": "label-999"})), Err(CommandError::NotFound(_))));
}

/// A bus wire drawn from a parent bus sheet pin `USB{DP DM}` to a parent bus label `HOST{DP DM}`
/// pairs the pin with `HOST{DP DM}`: `HOST.DP`/`HOST.DM` join child `DP`/`DM`, an unrelated
/// `USB.DP` stays separate, `HOST{DP}` gives one `bus_member_mismatch`, deleting the bus and
/// Undo/Redo reconcile nets and restore both states, save/reopen preserves connectivity, an
/// unlabeled drawn bus does not silently pair with a detached label elsewhere, and selection block
/// capture refuses to silently drop the drawn bus link while whole-sheet capture keeps it.
#[test]
fn drawn_bus_wire_pairs_sheet_pin_with_parent_label_mismatch_undo_and_reopen() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"UsbChild","x_nm":20*G,"y_nm":10*G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;

    let usb_dp = resistor(&mut s, parent, -40 * G);
    let usb_dm = resistor(&mut s, parent, -60 * G);
    let host_dp = resistor(&mut s, parent, -20 * G);
    let host_dm = resistor(&mut s, parent, 0);
    label(&mut s, parent, usb_dp, "USB.DP", "local");
    label(&mut s, parent, usb_dm, "USB.DM", "local");
    label(&mut s, parent, host_dp, "HOST.DP", "local");
    label(&mut s, parent, host_dm, "HOST.DM", "local");

    let c_dp = resistor(&mut s, child, 0);
    let c_dm = resistor(&mut s, child, 20 * G);
    label(&mut s, child, c_dp, "DP", "local");
    label(&mut s, child, c_dm, "DM", "local");

    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"USB{DP DM}","direction":"bidirectional","x_nm":0,"y_nm":-10*G,"bus":true}));
    let child_bus_id = format!("label-{}", s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id);
    let block_id = format!("sheet-symbol-{}", s.project().unwrap().for_sheet(parent).unwrap().sheet_symbols()[0].id);
    let pin_at = s
        .project()
        .unwrap()
        .for_sheet(parent)
        .unwrap()
        .sheet_pins(&s.project().unwrap().for_sheet(parent).unwrap().sheet_symbols()[0])
        .next()
        .unwrap()
        .at;
    let far = Point { x_nm: pin_at.x_nm - 12 * G, y_nm: pin_at.y_nm };
    apply(&mut s, buses::DRAW, json!({"sheet":parent.id(),"points":[pin_at, far]}));
    let bus_id = s.project().unwrap().for_sheet(parent).unwrap().buses()[0].object_id();
    apply(&mut s, ADD, json!({"sheet":parent.id(),"name":"HOST{DP DM}","style":"bus","x_nm":far.x_nm,"y_nm":far.y_nm}));
    let host_label_id = s.project().unwrap().for_sheet(parent).unwrap().net_labels().last().unwrap().object_id();

    let graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(graph.net_for(host_dp).unwrap(), graph.net_for(c_dp).unwrap());
    assert_eq!(graph.net_for(host_dm).unwrap(), graph.net_for(c_dm).unwrap());
    assert_ne!(graph.net_for(usb_dp).unwrap(), graph.net_for(c_dp).unwrap());
    assert_ne!(graph.net_for(usb_dm).unwrap(), graph.net_for(c_dm).unwrap());

    let inspected = s.execute(bus::INSPECT_ENTRY, &json!({"sheet":parent.id(),"id":child_bus_id})).unwrap();
    assert_eq!(inspected["members"][0]["name"], "HOST.DP");
    assert_eq!(inspected["members"][1]["name"], "HOST.DM");
    assert!(inspected.get("mismatches").is_none());

    // Save and reopen preserves the drawn-bus pairing.
    let docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = persistence::decode_documents(&docs).unwrap();
    let restored = reopened.electrical_connectivity();
    assert_eq!(restored.net_for(host_dp).unwrap(), restored.net_for(c_dp).unwrap());
    assert_eq!(restored.net_for(host_dm).unwrap(), restored.net_for(c_dm).unwrap());
    assert_ne!(restored.net_for(usb_dp).unwrap(), restored.net_for(c_dp).unwrap());

    // Selection block capture (which omits bus wires) refuses to silently lose the drawn bus link,
    // while whole-sheet capture keeps the bus wire and succeeds.
    let sel_err = s
        .execute(
            clipboard::blocks::CAPTURE,
            &json!({
                "name": "PartialBusSelection",
                "sheet": parent.id(),
                "items": {"symbols": [], "wires": [], "net_labels": [host_label_id]},
                "objects": [block_id],
                "expected_revision": s.revision(),
            }),
        )
        .unwrap_err();
    assert!(sel_err.to_string().contains("drawn bus link"), "{sel_err}");
    assert!(
        s.execute(clipboard::blocks::CAPTURE, &json!({"name":"WholeSheetBus","sheet":parent.id(),"expected_revision":s.revision()})).is_ok()
    );

    let erc_rule = |report: &Value, name: &str| {
        report["erc_report"]["rules"].as_array().unwrap().iter().find(|r| r["rule"] == name).unwrap().clone()
    };

    // Changing HOST{DP DM} to HOST{DP} on the far end of the drawn bus gives one ERC finding.
    apply(&mut s, SET, json!({"sheet":parent.id(),"id":host_label_id,"name":"HOST{DP}","style":"bus","x_nm":far.x_nm,"y_nm":far.y_nm}));
    let erc = s.execute(crate::erc::RUN, &json!({})).unwrap();
    let pairing_rule = erc_rule(&erc, "hierarchy_pairing");
    let pairing: Vec<_> = pairing_rule["result"]["hierarchy_pairing"]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["rule"] == "bus_member_mismatch")
        .collect();
    assert_eq!(pairing.len(), 1, "{erc}");
    s.apply("edit.undo", &Value::Null).unwrap();
    let erc_clean = s.execute(crate::erc::RUN, &json!({})).unwrap();
    assert_eq!(erc_rule(&erc_clean, "hierarchy_pairing")["total_findings"], 0, "{erc_clean}");

    // Deleting the bus breaks HOST pairing and reconciles nets; Undo restores HOST pairing.
    apply(&mut s, buses::DELETE, json!({"sheet":parent.id(),"id":bus_id}));
    let after_delete = s.project().unwrap().electrical_connectivity();
    assert_ne!(after_delete.net_for(host_dp).unwrap(), after_delete.net_for(c_dp).unwrap());
    assert_eq!(after_delete.net_for(usb_dp).unwrap(), after_delete.net_for(c_dp).unwrap());
    s.apply("edit.undo", &Value::Null).unwrap();
    let after_undo = s.project().unwrap().electrical_connectivity();
    assert_eq!(after_undo.net_for(host_dp).unwrap(), after_undo.net_for(c_dp).unwrap());
    assert_ne!(after_undo.net_for(usb_dp).unwrap(), after_undo.net_for(c_dp).unwrap());

    // Remove HOST{DP DM} from the drawn bus and add a detached USB{DP} elsewhere on the parent:
    // the unlabeled drawn bus touching the pin does not silently pair with the detached label.
    apply(&mut s, DELETE, json!({"sheet":parent.id(),"id":host_label_id}));
    apply(&mut s, ADD, json!({"sheet":parent.id(),"name":"USB{DP}","style":"bus","x_nm":-80*G,"y_nm":-40*G}));
    let unlabeled_graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(unlabeled_graph.net_for(usb_dp).unwrap(), unlabeled_graph.net_for(c_dp).unwrap());
    assert_eq!(unlabeled_graph.net_for(usb_dm).unwrap(), unlabeled_graph.net_for(c_dm).unwrap());
    let erc_detached = s.execute(crate::erc::RUN, &json!({})).unwrap();
    assert_eq!(erc_rule(&erc_detached, "hierarchy_pairing")["total_findings"], 0, "{erc_detached}");
}

/// Drawn buses touching a child bus hierarchical label `USB{DP DM}` take child-local members
/// (`DP`, `DM`), and drawn buses touching a parent bus sheet pin take resolved parent members
/// (`USB.DP`, `USB.DM`); entries on matching wires connect with zero findings, an entry on `XX`
/// reports `bus_entry_not_member`, a conflicting bus label reports `bus_label_conflict`, and
/// `bus_dangling_points` treats bus ports and bus sheet pins as joined ends.
#[test]
fn drawn_bus_from_bus_port_and_sheet_pin_checks_entries_and_dangling() {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"UsbChild","x_nm":20*G,"y_nm":10*G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;

    let port_at = Point { x_nm: 0, y_nm: -20 * G };
    apply(
        &mut s,
        hierarchy::ADD_LABEL,
        json!({"sheet":child.id(),"name":"USB{DP DM}","direction":"bidirectional","x_nm":port_at.x_nm,"y_nm":port_at.y_nm,"bus":true}),
    );
    let child_bus_end = Point { x_nm: 40 * G, y_nm: -20 * G };
    apply(&mut s, buses::DRAW, json!({"sheet":child.id(),"points":[port_at, child_bus_end]}));

    for (x, name) in [(10 * G, "DP"), (20 * G, "DM")] {
        let pin = resistor(&mut s, child, x);
        let pin_at = s.project().unwrap().for_sheet(child).unwrap().terminal_position(pin).unwrap();
        label(&mut s, child, pin, name, "local");
        apply(&mut s, buses::PLACE_ENTRY, json!({"sheet":child.id(),"x_nm":pin_at.x_nm - 2*G,"y_nm":-20*G,"direction":"down_right"}));
        apply(
            &mut s,
            DRAW_WIRE,
            json!({"sheet":child.id(),"from":{"x_nm":pin_at.x_nm,"y_nm":-18*G},"to":pin.inspect(),"bends":[]}),
        );
    }

    let child_view = s.project().unwrap().for_sheet(child).unwrap();
    let child_analysis = child_view.bus_analysis();
    assert_eq!(child_analysis.groups.len(), 1);
    assert_eq!(child_analysis.groups[0].status, buses::BusStatus::Named);
    assert_eq!(child_analysis.groups[0].members, ["DP", "DM"]);
    assert_eq!(
        child_analysis.entries.iter().map(|e| (e.status, e.member.as_deref())).collect::<Vec<_>>(),
        [(buses::EntryStatus::Connected, Some("DP")), (buses::EntryStatus::Connected, Some("DM"))]
    );
    let child_dangling = child_view.bus_dangling_points();
    assert!(!child_dangling.contains(&port_at), "bus end at bus port is joined: {child_dangling:?}");
    assert!(child_dangling.contains(&child_bus_end), "open far end stays dangling: {child_dangling:?}");

    // Parent drawn bus touching the USB{DP DM} sheet pin gets resolved parent members USB.DP/USB.DM.
    let pin_at = s
        .project()
        .unwrap()
        .for_sheet(parent)
        .unwrap()
        .sheet_pins(&s.project().unwrap().for_sheet(parent).unwrap().sheet_symbols()[0])
        .next()
        .unwrap()
        .at;
    let parent_far = Point { x_nm: pin_at.x_nm - 40 * G, y_nm: pin_at.y_nm };
    apply(&mut s, buses::DRAW, json!({"sheet":parent.id(),"points":[pin_at, parent_far]}));
    for (x, name) in [(pin_at.x_nm - 10 * G, "USB.DP"), (pin_at.x_nm - 20 * G, "USB.DM")] {
        let pin = resistor(&mut s, parent, x);
        let term_at = s.project().unwrap().for_sheet(parent).unwrap().terminal_position(pin).unwrap();
        label(&mut s, parent, pin, name, "local");
        apply(&mut s, buses::PLACE_ENTRY, json!({"sheet":parent.id(),"x_nm":term_at.x_nm - 2*G,"y_nm":pin_at.y_nm,"direction":"down_right"}));
        apply(
            &mut s,
            DRAW_WIRE,
            json!({"sheet":parent.id(),"from":{"x_nm":term_at.x_nm,"y_nm":pin_at.y_nm + 2*G},"to":pin.inspect(),"bends":[]}),
        );
    }
    let parent_view = s.project().unwrap().for_sheet(parent).unwrap();
    let parent_analysis = parent_view.bus_analysis();
    assert_eq!(parent_analysis.groups.len(), 1);
    assert_eq!(parent_analysis.groups[0].status, buses::BusStatus::Named);
    assert_eq!(parent_analysis.groups[0].members, ["USB.DP", "USB.DM"]);
    assert_eq!(
        parent_analysis.entries.iter().map(|e| (e.status, e.member.as_deref())).collect::<Vec<_>>(),
        [(buses::EntryStatus::Connected, Some("USB.DP")), (buses::EntryStatus::Connected, Some("USB.DM"))]
    );
    let parent_dangling = parent_view.bus_dangling_points();
    assert!(!parent_dangling.contains(&pin_at), "bus end at bus sheet pin is joined: {parent_dangling:?}");
    assert!(parent_dangling.contains(&parent_far), "open far end stays dangling: {parent_dangling:?}");

    let bus_rule = |report: &Value| {
        report["erc_report"]["rules"].as_array().unwrap().iter().find(|r| r["rule"] == "bus").unwrap().clone()
    };

    let erc_ok = s.execute(crate::erc::RUN, &json!({})).unwrap();
    assert_eq!(bus_rule(&erc_ok)["total_findings"], 0, "{erc_ok}");

    // An entry on wire XX in the child produces bus_entry_not_member.
    let bad_pin = resistor(&mut s, child, 30 * G);
    let bad_at = s.project().unwrap().for_sheet(child).unwrap().terminal_position(bad_pin).unwrap();
    label(&mut s, child, bad_pin, "XX", "local");
    apply(&mut s, buses::PLACE_ENTRY, json!({"sheet":child.id(),"x_nm":bad_at.x_nm - 2*G,"y_nm":-20*G,"direction":"down_right"}));
    apply(
        &mut s,
        DRAW_WIRE,
        json!({"sheet":child.id(),"from":{"x_nm":bad_at.x_nm,"y_nm":-18*G},"to":bad_pin.inspect(),"bends":[]}),
    );
    let erc_bad = s.execute(crate::erc::RUN, &json!({})).unwrap();
    let bad_bus = bus_rule(&erc_bad);
    let rules: Vec<_> = bad_bus["result"]["bus_check"]["findings"].as_array().unwrap().iter().map(|f| f["rule"].as_str().unwrap()).collect();
    assert_eq!(rules, ["bus_entry_not_member"], "{erc_bad}");

    // Adding a conflicting bus net label on the child bus reports bus_label_conflict.
    apply(&mut s, ADD, json!({"sheet":child.id(),"name":"USB{DP DM}","style":"bus","x_nm":child_bus_end.x_nm,"y_nm":child_bus_end.y_nm}));
    let erc_conflict = s.execute(crate::erc::RUN, &json!({})).unwrap();
    let conflict_bus = bus_rule(&erc_conflict);
    let conflict_rules: Vec<_> =
        conflict_bus["result"]["bus_check"]["findings"].as_array().unwrap().iter().map(|f| f["rule"].as_str().unwrap()).collect();
    assert!(conflict_rules.contains(&"bus_label_conflict"), "{erc_conflict}");
}
