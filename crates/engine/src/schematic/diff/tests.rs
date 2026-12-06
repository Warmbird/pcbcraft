use super::*;
use crate::{
    DELETE_SYMBOL, DELETE_WIRE, DRAW_WIRE, MOVE_SYMBOL, PLACE_SYMBOL, PLACE_UNIT, SET_SYMBOL_FIELDS, Session, SheetTarget, WireEndpoint,
    hierarchy::{ADD_LABEL, CREATE_CHILD},
    net_labels,
    netlist::{DefinitionRef, TerminalInfo, TerminalRef},
    persistence,
    schematic::Point,
    sheets::CREATE_SHEET,
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Apply an ordinary editing command against the current revision.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Start a schematic-only project and place one resistor through the command path.
fn fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Diff","create_board":false})).unwrap();
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    session
}

/// Save and reopen a project through the native document codec.
fn reopen(project: &Arc<Project>) -> Arc<Project> {
    persistence::decode_documents(&persistence::encode_documents(Arc::clone(project)).unwrap()).unwrap()
}

/// Start a separate session from a saved copy of `root`, as a second person editing it would.
fn branch(root: &Arc<Project>) -> Session {
    let mut session = Session::default();
    session.open_snapshot(reopen(root));
    session
}

/// Set reference, value and optional metadata of the part placed as `symbol`.
fn set_fields(session: &mut Session, symbol: &str, reference: &str, value: &str, metadata: Option<Value>) {
    let mut params = json!({"symbol":symbol,"reference":reference,"value":value});
    if let Some(metadata) = metadata {
        params["metadata"] = metadata;
    }
    apply(session, SET_SYMBOL_FIELDS, params);
}

/// Component metadata with one field and the given do-not-populate attribute.
fn metadata(field_name: &str, mpn: &str, do_not_populate: bool) -> Value {
    json!({
        "fields":{"manufacturer_part_number":{"name":field_name,"value":mpn}},
        "attributes":{"do_not_populate":do_not_populate,"exclude_from_bom":false,"exclude_from_board":false,
            "exclude_from_simulation":false,"exclude_from_position_files":false}
    })
}

/// Changing one value and adding one part reports exactly those two, after save and reopen,
/// as JSON and as text. The comparison leaves both projects and the session untouched.
#[test]
fn one_value_change_and_one_added_part_are_the_only_rows() {
    let mut session = fixture();
    let before = session.snapshot().unwrap();
    let resistor = before.components().next().unwrap();
    let symbol = before.symbols()[0].id();
    assert_ne!(resistor.value(), "22k");
    set_fields(&mut session, &symbol, resistor.reference(), "22k", None);
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":5_080_000,"y_nm":0}));
    let after = session.snapshot().unwrap();
    let added = after.components().find(|part| part.id() != resistor.id()).unwrap();
    let revision = session.revision();

    let diff = compare(&reopen(&before), &reopen(&after)).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&diff.to_json().unwrap()).unwrap(),
        json!({"format":"pcbcraft-schematic-diff/1","parts":[
            {"kind":"changed","component":resistor.id(),"reference":resistor.reference(),"property":"value","label":"Value",
                "old":resistor.value(),"new":"22k"},
            {"kind":"added","component":added.id(),"reference":added.reference(),"value":added.value()}
        ],"connections":[]})
    );
    let text = diff.to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines[0].starts_with("Changed") && lines[0].ends_with(&format!("Value: {} -> 22k", resistor.value())), "{text}");
    assert!(lines[1].starts_with("Added") && lines[1].contains(&added.id()), "{text}");
    assert_eq!(diff, compare(&before, &after).unwrap());

    let reverse = compare(&after, &before).unwrap();
    assert_eq!(reverse.parts.len(), 2);
    assert!(matches!(&reverse.parts[1], PartRow::Removed { component, possible_match: None, .. } if *component == added.id()));

    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&after, &session.snapshot().unwrap()));
}

/// A saved and reopened copy of unchanged content reports nothing, in either form.
#[test]
fn identical_versions_report_nothing() {
    let project = fixture().snapshot().unwrap();
    let diff = compare(&project, &reopen(&project)).unwrap();
    assert!(diff.parts.is_empty());
    assert!(diff.connections.is_empty());
    assert_eq!(diff.to_json().unwrap(), r#"{"format":"pcbcraft-schematic-diff/1","parts":[],"connections":[]}"#);
    assert_eq!(diff.to_text(), "No differences.\n");
}

/// Moving a symbol is not reported; reference, optional fields and attributes are property rows.
#[test]
fn reference_fields_and_attributes_are_rows_and_positions_are_not() {
    let mut session = fixture();
    let before = session.snapshot().unwrap();
    let part = before.components().next().unwrap();
    let symbol = before.symbols()[0].id();
    apply(&mut session, MOVE_SYMBOL, json!({"symbol":symbol,"x_nm":2_540_000,"y_nm":0}));
    assert!(compare(&before, session.project().unwrap()).unwrap().parts.is_empty());

    set_fields(&mut session, &symbol, "R7", part.value(), Some(metadata("Manufacturer part number", "RC0603FR-0710KL", true)));
    let diff = compare(&reopen(&before), &reopen(&session.snapshot().unwrap())).unwrap();
    let rows: Vec<(&str, Option<&str>, Option<&str>)> = diff
        .parts
        .iter()
        .map(|row| match row {
            PartRow::Changed { property, old, new, .. } => (property.as_str(), old.as_deref(), new.as_deref()),
            other => panic!("unexpected row {other:?}"),
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("reference", Some(part.reference()), Some("R7")),
            ("field:manufacturer_part_number", None, Some("RC0603FR-0710KL")),
            ("attribute:do_not_populate", Some("false"), Some("true")),
        ]
    );
    assert!(diff.to_text().contains("Manufacturer part number: (none) -> RC0603FR-0710KL"), "{}", diff.to_text());
}

/// Fields are matched by their stored ID: renaming one is a single name row, not a removal
/// and an addition.
#[test]
fn optional_fields_compare_by_stored_id_not_name() {
    let mut session = fixture();
    let part = session.project().unwrap().components().next().unwrap().clone();
    let symbol = session.project().unwrap().symbols()[0].id();
    set_fields(&mut session, &symbol, part.reference(), part.value(), Some(metadata("MPN", "X1", false)));
    let before = session.snapshot().unwrap();
    set_fields(&mut session, &symbol, part.reference(), part.value(), Some(metadata("Order code", "X1", false)));
    let diff = compare(&before, &session.snapshot().unwrap()).unwrap();
    assert!(
        matches!(&diff.parts[..], [PartRow::Changed { property, old: Some(old), new: Some(new), .. }]
            if property == "field_name:manufacturer_part_number" && old == "MPN" && new == "Order code"),
        "{diff:?}"
    );
}

/// Two copies edited separately can give the same component ID to different parts. When the
/// reference and the symbol both differ, the pair is listed as ambiguous instead of as edits,
/// with both candidates and the reason the match is uncertain.
#[test]
fn same_id_with_new_reference_and_symbol_is_ambiguous() {
    let root = fixture().snapshot().unwrap();
    let mut left = branch(&root);
    apply(&mut left, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":5_080_000,"y_nm":0}));
    let mut right = branch(&root);
    apply(&mut right, PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":5_080_000,"y_nm":0}));
    let (old, new) = (left.snapshot().unwrap(), right.snapshot().unwrap());
    let (a, b) = (old.components().last().unwrap(), new.components().last().unwrap());
    assert_eq!(a.id(), b.id());
    assert_ne!(a.reference(), b.reference());

    let diff = compare(&old, &new).unwrap();
    let [PartRow::Ambiguous { component, reason, old: was, new: now }] = &diff.parts[..] else { panic!("{diff:?}") };
    assert_eq!(*component, a.id());
    assert_eq!(reason, AMBIGUOUS_REASON);
    assert_eq!((was.reference.as_str(), now.reference.as_str()), (a.reference(), b.reference()));
    assert!(was.symbol.contains("/resistor@") && now.symbol.contains("/capacitor@"), "{diff:?}");
    let json = serde_json::from_str::<Value>(&diff.to_json().unwrap()).unwrap();
    assert_eq!(json["parts"][0]["kind"], "ambiguous");
    assert_eq!(json["parts"][0]["reason"], AMBIGUOUS_REASON);
    let text = diff.to_text();
    assert!(text.starts_with("Ambiguous") && text.contains(AMBIGUOUS_REASON), "{text}");
}

/// When the same component ID keeps the same reference and only the symbol differs, it stays
/// a normal edit instead of an ambiguous match.
#[test]
fn same_id_with_same_reference_and_different_symbol_is_a_change() {
    let root = fixture().snapshot().unwrap();
    let mut left = branch(&root);
    apply(&mut left, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":5_080_000,"y_nm":0}));
    let left_symbol = left.project().unwrap().symbols().last().unwrap().id();
    set_fields(&mut left, &left_symbol, "X1", "10k", None);
    let mut right = branch(&root);
    apply(&mut right, PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":5_080_000,"y_nm":0}));
    let right_symbol = right.project().unwrap().symbols().last().unwrap().id();
    set_fields(&mut right, &right_symbol, "X1", "10k", None);

    let diff = compare(&left.snapshot().unwrap(), &right.snapshot().unwrap()).unwrap();
    assert!(
        matches!(&diff.parts[..], [PartRow::Changed { reference, property, old: Some(old), new: Some(new), .. }]
            if reference == "X1" && property == "symbol" && old.contains("/resistor@") && new.contains("/capacitor@")),
        "{diff:?}"
    );
}

/// An optional field with an explicitly empty value is distinct from an absent field.
#[test]
fn empty_optional_field_value_is_distinct_from_absent() {
    let mut session = fixture();
    let before = session.snapshot().unwrap();
    let part = before.components().next().unwrap();
    let symbol = before.symbols()[0].id();
    set_fields(&mut session, &symbol, part.reference(), part.value(), Some(metadata("Manufacturer part number", "", false)));
    let with_empty = session.snapshot().unwrap();

    let added_empty = compare(&before, &with_empty).unwrap();
    assert_eq!(
        added_empty.parts,
        [PartRow::Changed {
            component: part.id(),
            reference: part.reference().into(),
            property: "field:manufacturer_part_number".into(),
            label: "Manufacturer part number".into(),
            old: None,
            new: Some(String::new()),
        }]
    );

    let removed_empty = compare(&with_empty, &before).unwrap();
    assert_eq!(
        removed_empty.parts,
        [PartRow::Changed {
            component: part.id(),
            reference: part.reference().into(),
            property: "field:manufacturer_part_number".into(),
            label: "Manufacturer part number".into(),
            old: Some(String::new()),
            new: None,
        }]
    );
}

/// Matching 5,000 removed and 5,000 added parts uses the identity index instead of a quadratic
/// scan and keeps first-ordinal tie-breaking when references repeat.
#[test]
fn large_removed_and_added_diff_uses_indexed_matching() {
    let empty = Metadata::default();
    let make_part = |ordinal: u64, reference: String| Part {
        netlist: Component {
            id: format!("component-{ordinal}"),
            kind: ComponentKind::Part,
            reference,
            value: "10k".into(),
            definition: crate::netlist::DefinitionRef { library: "builtin".into(), id: "resistor".into(), revision: 1 },
            units: Vec::new(),
            terminals: Vec::new(),
            package: None,
        },
        metadata: &empty,
    };
    const COUNT: u64 = 5_000;
    let mut old_parts = BTreeMap::new();
    let mut new_parts = BTreeMap::new();
    for index in 1..=COUNT {
        let reference = if index <= 2 { "R_DUP".into() } else { format!("R{index}") };
        old_parts.insert(index, make_part(index, reference.clone()));
        new_parts.insert(COUNT + index, make_part(COUNT + index, reference));
    }
    let old_side = Side { parts: old_parts, nets: Vec::new(), sheets: BTreeMap::new() };
    let new_side = Side { parts: new_parts, nets: Vec::new(), sheets: BTreeMap::new() };

    let diff = diff_sides(&old_side, &new_side);
    assert_eq!(diff.parts.len(), (COUNT * 2) as usize);
    // Duplicate references both resolve to the first counterpart in component ID order.
    assert!(matches!(&diff.parts[0], PartRow::Removed { component, possible_match: Some(m), .. }
        if component == "component-1" && m == "component-5001"));
    assert!(matches!(&diff.parts[1], PartRow::Removed { component, possible_match: Some(m), .. }
        if component == "component-2" && m == "component-5001"));
    assert!(matches!(&diff.parts[(COUNT - 1) as usize], PartRow::Removed { component, possible_match: Some(m), .. }
        if component == "component-5000" && m == "component-10000"));
    assert!(matches!(&diff.parts[COUNT as usize], PartRow::Added { component, possible_match: Some(m), .. }
        if component == "component-5001" && m == "component-1"));
    assert!(matches!(&diff.parts[(COUNT * 2 - 1) as usize], PartRow::Added { component, possible_match: Some(m), .. }
        if component == "component-10000" && m == "component-5000"));
}

/// A removed part and an added part with the same reference and symbol stay separate rows and
/// name each other as a possible match.
#[test]
fn removed_and_added_with_same_reference_and_symbol_name_each_other() {
    let mut session = fixture();
    let before = session.snapshot().unwrap();
    let old = before.components().next().unwrap();
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":5_080_000,"y_nm":0}));
    let placed = session.snapshot().unwrap();
    let new = placed.components().find(|part| part.id() != old.id()).unwrap().clone();
    let new_symbol = placed.symbols().iter().find(|symbol| symbol.component == new.ordinal).unwrap().id();
    apply(&mut session, DELETE_SYMBOL, json!({"symbol":before.symbols()[0].id()}));
    set_fields(&mut session, &new_symbol, old.reference(), old.value(), None);

    let diff = compare(&before, &session.snapshot().unwrap()).unwrap();
    assert_eq!(
        diff.parts,
        [
            PartRow::Removed { component: old.id(), reference: old.reference().into(), value: old.value().into(), possible_match: Some(new.id()) },
            PartRow::Added { component: new.id(), reference: old.reference().into(), value: old.value().into(), possible_match: Some(old.id()) },
        ]
    );
}

/// Independent saved branches can place the same unit with the same symbol ID on two
/// different sheets that happen to have the same name.
#[test]
fn unit_placements_on_distinct_same_named_sheets_are_reported() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    session
        .execute(
            "library.load_source",
            &json!({"source":"units","documents":{
                "library.json":r#"{"format":"pcbcraft-library/1","id":"units","name":"Unit tests","license":"MIT OR Apache-2.0"}"#,
                "symbols/dual.json":include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json"),
            }}),
        )
        .unwrap();
    let definition = session.libraries.symbol("units", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut session,
        PLACE_SYMBOL,
        json!({"library":"units","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0}),
    );
    let root = session.snapshot().unwrap();
    let part = root.components().next().unwrap();
    let fork = || {
        let mut session = branch(&root);
        apply(&mut session, CREATE_SHEET, json!({"name":"Amplifier"}));
        let sheet = session.project().unwrap().sheets().last().unwrap().target;
        apply(&mut session, PLACE_UNIT, json!({"sheet":sheet.id(),"component":part.id(),"unit":"b","x_nm":0,"y_nm":0}));
        let project = reopen(&session.snapshot().unwrap());
        let page = project.for_sheet(sheet).unwrap();
        assert_eq!(page.symbols().len(), 1);
        (project, sheet.id(), page.symbols()[0].id())
    };
    let ((old, old_sheet, old_symbol), (new, new_sheet, new_symbol)) = (fork(), fork());
    assert_ne!(old_sheet, new_sheet);
    assert_eq!(old_symbol, new_symbol);

    let diff = compare(&old, &new).unwrap();
    assert_eq!(
        diff.parts,
        [PartRow::Changed {
            component: part.id(),
            reference: part.reference().into(),
            property: "unit:b".into(),
            label: "Unit b".into(),
            old: Some(format!("Amplifier [{old_sheet}] / {old_symbol}")),
            new: Some(format!("Amplifier [{new_sheet}] / {new_symbol}")),
        }]
    );
}

/// Versions of two different projects are refused.
#[test]
fn different_projects_are_refused() {
    let one = fixture().snapshot().unwrap();
    let other = fixture().snapshot().unwrap();
    assert!(compare(&one, &other).unwrap_err().contains("not versions of the same project"));
}

/// One terminal of a placed symbol on `sheet`, addressed by its logical terminal number.
fn terminal(session: &Session, sheet: SheetTarget, symbol: &str, number: &str) -> WireEndpoint {
    let projection = session.project().unwrap().for_sheet(sheet).unwrap();
    let placed = projection.symbols().iter().find(|placed| placed.id() == symbol).unwrap();
    WireEndpoint::Terminal(placed.terminals()[placed.unit_definition().pin_index(number).unwrap()])
}

/// Draw one orthogonal wire between two endpoints on `sheet` and return its wire ID.
fn draw_wire(session: &mut Session, sheet: SheetTarget, from: WireEndpoint, to: WireEndpoint) -> String {
    let projection = session.project().unwrap().for_sheet(sheet).unwrap();
    let start = projection.endpoint_position(from).unwrap();
    let end = projection.endpoint_position(to).unwrap();
    let bends = if start.x_nm != end.x_nm && start.y_nm != end.y_nm { vec![Point { x_nm: start.x_nm, y_nm: end.y_nm }] } else { vec![] };
    apply(session, DRAW_WIRE, json!({"sheet":sheet.id(),"from":from.inspect(),"to":to.inspect(),"bends":bends,"auto_heal":false}));
    session.project().unwrap().for_sheet(sheet).unwrap().wires().last().unwrap().id()
}

/// Place a net label directly on `endpoint` and return its stable command ID.
fn place_label(session: &mut Session, sheet: SheetTarget, endpoint: WireEndpoint, name: &str, style: &str) -> String {
    let at = session.project().unwrap().for_sheet(sheet).unwrap().endpoint_position(endpoint).unwrap();
    apply(session, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    session.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().object_id()
}

/// Build a synthetic five-resistor circuit with two 3-pin named nets on non-overlapping rows:
/// - `NET_A`: R1.1, R2.2, R3.2
/// - `NET_B`: R1.2, R4.1, R5.1
///
/// Returns `(session, root_sheet, r1_id, wire_r1_1, wire_r1_2, r2_symbol, r4_symbol, r1_symbol)`.
fn two_net_fixture() -> (Session, SheetTarget, String, String, String, String, String, String) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"PinDiff","create_board":false})).unwrap();
    let sheet = session.project().unwrap().sheet_target();
    let coords = [(0, 0), (-25_400_000, 12_700_000), (-25_400_000, 25_400_000), (25_400_000, 38_100_000), (25_400_000, 50_800_000)];
    for (x_nm, y_nm) in coords {
        apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x_nm,"y_nm":y_nm}));
    }
    let symbols: Vec<String> = session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    let r1_id = session.project().unwrap().symbols()[0].component_id();
    let (r1, r2, r3, r4, r5) = (symbols[0].clone(), symbols[1].clone(), symbols[2].clone(), symbols[3].clone(), symbols[4].clone());

    let (r1_1, r1_2) = (terminal(&session, sheet, &r1, "1"), terminal(&session, sheet, &r1, "2"));
    let (r2_2, r3_2) = (terminal(&session, sheet, &r2, "2"), terminal(&session, sheet, &r3, "2"));
    let (r4_1, r5_1) = (terminal(&session, sheet, &r4, "1"), terminal(&session, sheet, &r5, "1"));

    draw_wire(&mut session, sheet, r2_2, r3_2);
    draw_wire(&mut session, sheet, r4_1, r5_1);
    let wire_a = draw_wire(&mut session, sheet, r1_1, r2_2);
    let wire_b = draw_wire(&mut session, sheet, r1_2, r4_1);
    place_label(&mut session, sheet, r3_2, "NET_A", "local");
    place_label(&mut session, sheet, r5_1, "NET_B", "local");

    (session, sheet, r1_id, wire_a, wire_b, r2, r4, r1)
}

/// Done test: swapping two wires reports both pins with old and new net names, and no other
/// entries, in both JSON and text, after save and reopen, without mutating the session.
#[test]
fn swapping_two_wires_reports_both_pins_with_old_and_new_net_names() {
    let (mut session, sheet, r1_id, wire_a, wire_b, r2, r4, r1) = two_net_fixture();
    let before = session.snapshot().unwrap();

    apply(&mut session, DELETE_WIRE, json!({"wire":wire_a}));
    apply(&mut session, DELETE_WIRE, json!({"wire":wire_b}));
    let (r1_1, r1_2) = (terminal(&session, sheet, &r1, "1"), terminal(&session, sheet, &r1, "2"));
    let (r2_2, r4_1) = (terminal(&session, sheet, &r2, "2"), terminal(&session, sheet, &r4, "1"));
    draw_wire(&mut session, sheet, r1_1, r4_1);
    draw_wire(&mut session, sheet, r1_2, r2_2);
    let after = session.snapshot().unwrap();
    let revision = session.revision();

    let diff = compare(&reopen(&before), &reopen(&after)).unwrap();
    assert!(diff.parts.is_empty(), "{diff:?}");
    assert_eq!(
        diff.connections,
        [
            ConnectionRow {
                component: r1_id.clone(),
                reference: "R1".into(),
                terminal: "1".into(),
                old: Some("NET_A".into()),
                new: Some("NET_B".into())
            },
            ConnectionRow {
                component: r1_id.clone(),
                reference: "R1".into(),
                terminal: "2".into(),
                old: Some("NET_B".into()),
                new: Some("NET_A".into())
            },
        ]
    );
    assert_eq!(
        serde_json::from_str::<Value>(&diff.to_json().unwrap()).unwrap(),
        json!({"format":"pcbcraft-schematic-diff/1","parts":[],"connections":[
            {"component":r1_id,"reference":"R1","terminal":"1","old":"NET_A","new":"NET_B"},
            {"component":r1_id,"reference":"R1","terminal":"2","old":"NET_B","new":"NET_A"},
        ]})
    );
    let text = diff.to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines[0].starts_with("Connection") && lines[0].ends_with("Pin 1: NET_A -> NET_B"), "{text}");
    assert!(lines[1].starts_with("Connection") && lines[1].ends_with("Pin 2: NET_B -> NET_A"), "{text}");

    // Reverse comparison swaps old and new net names for the exact same two pins.
    let reverse = compare(&reopen(&after), &reopen(&before)).unwrap();
    assert!(reverse.parts.is_empty());
    assert_eq!(
        reverse.connections,
        [
            ConnectionRow {
                component: r1_id.clone(),
                reference: "R1".into(),
                terminal: "1".into(),
                old: Some("NET_B".into()),
                new: Some("NET_A".into())
            },
            ConnectionRow { component: r1_id, reference: "R1".into(), terminal: "2".into(), old: Some("NET_A".into()), new: Some("NET_B".into()) },
        ]
    );

    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&after, &session.snapshot().unwrap()));
}

/// Renaming, adding or deleting net labels and rerouting a wire without changing connectivity
/// produce zero part or connection differences.
#[test]
fn renaming_labels_and_rerouting_wires_report_no_differences() {
    let (mut session, sheet, _, wire_a, _, r2, _, r1) = two_net_fixture();
    let before = session.snapshot().unwrap();

    // Rename NET_A -> SIG_A.
    let label = session.project().unwrap().net_labels()[0].clone();
    apply(&mut session, net_labels::SET, json!({"id":label.object_id(),"name":"SIG_A","style":"local","x_nm":label.at.x_nm,"y_nm":label.at.y_nm}));
    let renamed = session.snapshot().unwrap();
    let diff = compare(&reopen(&before), &reopen(&renamed)).unwrap();
    assert!(diff.parts.is_empty() && diff.connections.is_empty(), "{diff:?}");
    assert_eq!(diff.to_text(), "No differences.\n");

    // Delete the label so the net reverts to a generated name; still zero differences.
    apply(&mut session, net_labels::DELETE, json!({"id":label.object_id()}));
    let unlabeled = session.snapshot().unwrap();
    let diff = compare(&reopen(&renamed), &reopen(&unlabeled)).unwrap();
    assert!(diff.parts.is_empty() && diff.connections.is_empty(), "{diff:?}");

    // Re-add a label with another name; still zero differences.
    let r3 = session.project().unwrap().symbols()[2].id();
    let r3_2 = terminal(&session, sheet, &r3, "2");
    place_label(&mut session, sheet, r3_2, "CLK_IN", "local");
    let relabeled = session.snapshot().unwrap();
    let diff = compare(&reopen(&unlabeled), &reopen(&relabeled)).unwrap();
    assert!(diff.parts.is_empty() && diff.connections.is_empty(), "{diff:?}");

    // Reroute wire_a with a detour bend between the exact same terminals; still zero differences.
    apply(&mut session, DELETE_WIRE, json!({"wire":wire_a}));
    let (r1_1, r2_2) = (terminal(&session, sheet, &r1, "1"), terminal(&session, sheet, &r2, "2"));
    let start = session.project().unwrap().for_sheet(sheet).unwrap().endpoint_position(r1_1).unwrap();
    let end = session.project().unwrap().for_sheet(sheet).unwrap().endpoint_position(r2_2).unwrap();
    apply(
        &mut session,
        DRAW_WIRE,
        json!({"sheet":sheet.id(),"from":r1_1.inspect(),"to":r2_2.inspect(),"bends":[
            {"x_nm":start.x_nm,"y_nm":start.y_nm - 12_700_000},
            {"x_nm":end.x_nm,"y_nm":start.y_nm - 12_700_000},
        ],"auto_heal":false}),
    );
    let rerouted = session.snapshot().unwrap();
    let diff = compare(&reopen(&relabeled), &reopen(&rerouted)).unwrap();
    assert!(diff.parts.is_empty() && diff.connections.is_empty(), "{diff:?}");
}

/// Connecting an unconnected pin and disconnecting a connected pin report null / `(unconnected)`
/// on the open side.
#[test]
fn connecting_and_disconnecting_a_pin_reports_unconnected_transition() {
    let (mut session, sheet, r1_id, wire_a, _, r2, _, r1) = two_net_fixture();
    let connected = session.snapshot().unwrap();

    // Disconnect R1.1 from NET_A.
    apply(&mut session, DELETE_WIRE, json!({"wire":wire_a}));
    let disconnected = session.snapshot().unwrap();

    let disconnect_diff = compare(&reopen(&connected), &reopen(&disconnected)).unwrap();
    assert!(disconnect_diff.parts.is_empty());
    assert_eq!(
        disconnect_diff.connections,
        [ConnectionRow { component: r1_id.clone(), reference: "R1".into(), terminal: "1".into(), old: Some("NET_A".into()), new: None }]
    );
    assert!(disconnect_diff.to_text().contains("Pin 1: NET_A -> (unconnected)"), "{}", disconnect_diff.to_text());

    // Reconnect R1.1 to NET_A.
    let (r1_1, r2_2) = (terminal(&session, sheet, &r1, "1"), terminal(&session, sheet, &r2, "2"));
    draw_wire(&mut session, sheet, r1_1, r2_2);
    let reconnected = session.snapshot().unwrap();

    let connect_diff = compare(&reopen(&disconnected), &reopen(&reconnected)).unwrap();
    assert!(connect_diff.parts.is_empty());
    assert_eq!(
        connect_diff.connections,
        [ConnectionRow { component: r1_id, reference: "R1".into(), terminal: "1".into(), old: None, new: Some("NET_A".into()) }]
    );
    assert!(connect_diff.to_text().contains("Pin 1: (unconnected) -> NET_A"), "{}", connect_diff.to_text());
}

/// Helper to construct a synthetic part with `pin_count` numbered terminals for direct
/// `diff_sides` tests.
fn synthetic_part<'a>(ordinal: u64, reference: &str, pin_count: usize, metadata: &'a Metadata) -> Part<'a> {
    Part {
        netlist: Component {
            id: format!("component-{ordinal}"),
            kind: ComponentKind::Part,
            reference: reference.into(),
            value: "10k".into(),
            definition: DefinitionRef { library: "builtin".into(), id: "resistor".into(), revision: 1 },
            units: Vec::new(),
            terminals: (1..=pin_count).map(|pin| TerminalInfo { terminal: pin.to_string(), name: None, electrical_type: None, pads: None }).collect(),
            package: None,
        },
        metadata,
    }
}

/// Without persistent net IDs, nets still pair by member pins even when every net is renamed at
/// the same time two pins swap nets.
#[test]
fn nets_pair_by_member_pins_without_persistent_ids_even_when_renamed() {
    let empty = Metadata::default();
    let make_parts = || (1..=5).map(|ordinal| (ordinal, synthetic_part(ordinal, &format!("R{ordinal}"), 2, &empty))).collect::<BTreeMap<_, _>>();
    let pin = |ordinal: u64, terminal: &str| TerminalRef { part: format!("component-{ordinal}"), terminal: terminal.into() };
    let old_nets = vec![
        Net { id: None, name: "OLD_A".into(), names: vec!["OLD_A".into()], terminals: vec![pin(1, "1"), pin(2, "1"), pin(3, "1")] },
        Net { id: None, name: "OLD_B".into(), names: vec!["OLD_B".into()], terminals: vec![pin(1, "2"), pin(4, "1"), pin(5, "1")] },
    ];
    let renamed_only = vec![
        Net { id: None, name: "NEW_A".into(), names: vec!["NEW_A".into()], terminals: vec![pin(1, "1"), pin(2, "1"), pin(3, "1")] },
        Net { id: None, name: "NEW_B".into(), names: vec!["NEW_B".into()], terminals: vec![pin(1, "2"), pin(4, "1"), pin(5, "1")] },
    ];
    let old_side = Side { parts: make_parts(), nets: old_nets.clone(), sheets: BTreeMap::new() };
    let renamed_side = Side { parts: make_parts(), nets: renamed_only, sheets: BTreeMap::new() };
    let no_change = diff_sides(&old_side, &renamed_side);
    assert!(no_change.parts.is_empty() && no_change.connections.is_empty(), "{no_change:?}");

    // Swap R1.1 and R1.2 AND rename both nets simultaneously with no persistent IDs.
    let swapped_and_renamed = vec![
        Net { id: None, name: "NEW_A".into(), names: vec!["NEW_A".into()], terminals: vec![pin(1, "2"), pin(2, "1"), pin(3, "1")] },
        Net { id: None, name: "NEW_B".into(), names: vec!["NEW_B".into()], terminals: vec![pin(1, "1"), pin(4, "1"), pin(5, "1")] },
    ];
    let swapped_side = Side { parts: make_parts(), nets: swapped_and_renamed, sheets: BTreeMap::new() };
    let swapped = diff_sides(&old_side, &swapped_side);
    assert!(swapped.parts.is_empty());
    assert_eq!(
        swapped.connections,
        [
            ConnectionRow {
                component: "component-1".into(),
                reference: "R1".into(),
                terminal: "1".into(),
                old: Some("OLD_A".into()),
                new: Some("NEW_B".into())
            },
            ConnectionRow {
                component: "component-1".into(),
                reference: "R1".into(),
                terminal: "2".into(),
                old: Some("OLD_B".into()),
                new: Some("NEW_A".into())
            },
        ]
    );
}

/// An ambiguous same-ID part (different reference and symbol) is not merged as an edit, emits
/// no connection rows of its own, and does not count as a shared pin when pairing nets.
#[test]
fn ambiguous_part_is_excluded_from_connections_and_net_pairing() {
    let empty = Metadata::default();
    let pin = |ordinal: u64, terminal: &str| TerminalRef { part: format!("component-{ordinal}"), terminal: terminal.into() };
    let mut old_parts = BTreeMap::new();
    old_parts.insert(1, synthetic_part(1, "R1", 2, &empty));
    old_parts.insert(2, synthetic_part(2, "R2", 2, &empty));
    old_parts.insert(3, synthetic_part(3, "R3", 2, &empty));

    let mut new_parts = BTreeMap::new();
    new_parts.insert(1, synthetic_part(1, "R1", 2, &empty));
    let mut amb_new = synthetic_part(2, "C1", 2, &empty);
    amb_new.netlist.definition.id = "capacitor".into();
    new_parts.insert(2, amb_new);
    new_parts.insert(3, synthetic_part(3, "R3", 2, &empty));

    // On old: R1.1 shares a net with ambiguous component-2.1; on new: R3.1 shares a net with
    // ambiguous component-2.1. Excluding component-2 prevents pairing these two unrelated nets.
    let old_side = Side {
        parts: old_parts,
        nets: vec![Net { id: None, name: "NET_OLD".into(), names: vec![], terminals: vec![pin(1, "1"), pin(2, "1")] }],
        sheets: BTreeMap::new(),
    };
    let new_side = Side {
        parts: new_parts,
        nets: vec![Net { id: None, name: "NET_NEW".into(), names: vec![], terminals: vec![pin(2, "1"), pin(3, "1")] }],
        sheets: BTreeMap::new(),
    };

    let diff = diff_sides(&old_side, &new_side);
    assert!(matches!(&diff.parts[..], [PartRow::Ambiguous { component, .. }] if component == "component-2"), "{diff:?}");
    assert_eq!(
        diff.connections,
        [
            ConnectionRow { component: "component-1".into(), reference: "R1".into(), terminal: "1".into(), old: Some("NET_OLD".into()), new: None },
            ConnectionRow { component: "component-3".into(), reference: "R3".into(), terminal: "1".into(), old: None, new: Some("NET_NEW".into()) },
        ]
    );
}

/// If a pin moves between two distinct unpaired nets that carry the same display text, the row
/// disambiguates both names so old and new are visibly distinct.
#[test]
fn unpaired_nets_with_identical_display_names_are_disambiguated() {
    let empty = Metadata::default();
    let pin = |ordinal: u64, terminal: &str| TerminalRef { part: format!("component-{ordinal}"), terminal: terminal.into() };
    let make_parts = || (1..=3).map(|ordinal| (ordinal, synthetic_part(ordinal, &format!("R{ordinal}"), 1, &empty))).collect::<BTreeMap<_, _>>();
    let old_id = Uuid::from_u128(1);
    let new_id = Uuid::from_u128(2);
    // Old has one net with R1.1 + R2.1 (id 1); new keeps R2.1 + R3.1 on id 1 and moves R1.1 to
    // a new net (id 2) that happens to have the same display name "SIG".
    let old_side = Side {
        parts: make_parts(),
        nets: vec![Net { id: Some(old_id), name: "SIG".into(), names: vec!["SIG".into()], terminals: vec![pin(1, "1"), pin(2, "1")] }],
        sheets: BTreeMap::new(),
    };
    let new_side = Side {
        parts: make_parts(),
        nets: vec![
            Net { id: Some(old_id), name: "SIG".into(), names: vec!["SIG".into()], terminals: vec![pin(2, "1"), pin(3, "1")] },
            Net { id: Some(new_id), name: "SIG".into(), names: vec!["SIG".into()], terminals: vec![pin(1, "1")] },
        ],
        sheets: BTreeMap::new(),
    };
    let diff = diff_sides(&old_side, &new_side);
    assert_eq!(
        diff.connections,
        [
            ConnectionRow {
                component: "component-1".into(),
                reference: "R1".into(),
                terminal: "1".into(),
                old: Some(format!("SIG [{old_id}]")),
                new: Some(format!("SIG [{new_id}]")),
            },
            ConnectionRow { component: "component-3".into(), reference: "R3".into(), terminal: "1".into(), old: None, new: Some("SIG".into()) },
        ]
    );

    // Same collision without persistent net IDs falls back to side-qualified ordinals.
    let old_anon = Side {
        parts: make_parts(),
        nets: vec![Net { id: None, name: "SIG".into(), names: vec![], terminals: vec![pin(1, "1"), pin(2, "1"), pin(3, "1")] }],
        sheets: BTreeMap::new(),
    };
    let new_anon = Side {
        parts: make_parts(),
        nets: vec![
            Net { id: None, name: "SIG".into(), names: vec![], terminals: vec![pin(2, "1"), pin(3, "1")] },
            Net { id: None, name: "SIG".into(), names: vec![], terminals: vec![pin(1, "1")] },
        ],
        sheets: BTreeMap::new(),
    };
    let anon_diff = diff_sides(&old_anon, &new_anon);
    assert_eq!(
        anon_diff.connections,
        [ConnectionRow {
            component: "component-1".into(),
            reference: "R1".into(),
            terminal: "1".into(),
            old: Some("SIG [old net #1]".into()),
            new: Some("SIG [new net #2]".into()),
        }]
    );
}

/// Splitting a 4-pin net into two 2-pin nets reports the two split-off pins, and merging them
/// back reports those two pins moving back onto the surviving net.
#[test]
fn net_split_and_merge_report_moved_pins() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"SplitMerge","create_board":false})).unwrap();
    let sheet = session.project().unwrap().sheet_target();
    for i in 0..4 {
        apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":i * 12_700_000}));
    }
    let symbols: Vec<String> = session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    let components: Vec<String> = session.project().unwrap().symbols().iter().map(|s| s.component_id()).collect();
    let p: Vec<WireEndpoint> = symbols.iter().map(|s| terminal(&session, sheet, s, "1")).collect();

    draw_wire(&mut session, sheet, p[0], p[1]);
    let bridge = draw_wire(&mut session, sheet, p[1], p[2]);
    draw_wire(&mut session, sheet, p[2], p[3]);
    place_label(&mut session, sheet, p[0], "BUS_A", "local");
    let merged = session.snapshot().unwrap();

    // Split by deleting the middle wire and labeling the right branch BUS_B.
    apply(&mut session, DELETE_WIRE, json!({"wire":bridge}));
    place_label(&mut session, sheet, p[3], "BUS_B", "local");
    let split = session.snapshot().unwrap();

    let split_diff = compare(&reopen(&merged), &reopen(&split)).unwrap();
    assert!(split_diff.parts.is_empty());
    assert_eq!(
        split_diff.connections,
        [
            ConnectionRow {
                component: components[2].clone(),
                reference: "R3".into(),
                terminal: "1".into(),
                old: Some("BUS_A".into()),
                new: Some("BUS_B".into())
            },
            ConnectionRow {
                component: components[3].clone(),
                reference: "R4".into(),
                terminal: "1".into(),
                old: Some("BUS_A".into()),
                new: Some("BUS_B".into())
            },
        ]
    );

    let merge_diff = compare(&reopen(&split), &reopen(&merged)).unwrap();
    assert!(merge_diff.parts.is_empty());
    assert_eq!(
        merge_diff.connections,
        [
            ConnectionRow {
                component: components[2].clone(),
                reference: "R3".into(),
                terminal: "1".into(),
                old: Some("BUS_B".into()),
                new: Some("BUS_A".into())
            },
            ConnectionRow {
                component: components[3].clone(),
                reference: "R4".into(),
                terminal: "1".into(),
                old: Some("BUS_B".into()),
                new: Some("BUS_A".into())
            },
        ]
    );
}

/// Swapping two wires across hierarchical sheets reports the moved pins with their resolved
/// project-wide net names.
#[test]
fn cross_sheet_wire_swap_reports_moved_pins() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"HierDiff","create_board":false})).unwrap();
    let root = session.project().unwrap().sheet_target();
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":-12_700_000,"y_nm":-12_700_000}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":-12_700_000,"y_nm":-25_400_000}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":12_700_000,"y_nm":25_400_000}));
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":12_700_000,"y_nm":38_100_000}));
    let root_syms: Vec<String> = session.project().unwrap().for_sheet(root).unwrap().symbols().iter().map(|s| s.id()).collect();
    apply(&mut session, CREATE_CHILD, json!({"name":"Stage","x_nm":38_100_000,"y_nm":0}));
    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, ADD_LABEL, json!({"sheet":child.id(),"name":"SIG_A","direction":"input","x_nm":-25_400_000,"y_nm":0}));
    let sig_a = session.project().unwrap().for_sheet(child).unwrap().labels[0].id;
    apply(&mut session, ADD_LABEL, json!({"sheet":child.id(),"name":"SIG_B","direction":"input","x_nm":-25_400_000,"y_nm":38_100_000}));
    let sig_b = session.project().unwrap().for_sheet(child).unwrap().labels[1].id;
    apply(&mut session, PLACE_SYMBOL, json!({"sheet":child.id(),"definition":"resistor","x_nm":25_400_000,"y_nm":12_700_000}));
    apply(&mut session, PLACE_SYMBOL, json!({"sheet":child.id(),"definition":"resistor","x_nm":-50_800_000,"y_nm":0}));
    apply(&mut session, PLACE_SYMBOL, json!({"sheet":child.id(),"definition":"resistor","x_nm":-50_800_000,"y_nm":38_100_000}));
    let child_syms: Vec<String> = session.project().unwrap().for_sheet(child).unwrap().symbols().iter().map(|s| s.id()).collect();
    let r5_id = session.project().unwrap().for_sheet(child).unwrap().symbols()[0].component_id();

    let (r1_2, r2_2) = (terminal(&session, root, &root_syms[0], "2"), terminal(&session, root, &root_syms[1], "2"));
    let (r3_2, r4_2) = (terminal(&session, root, &root_syms[2], "2"), terminal(&session, root, &root_syms[3], "2"));
    draw_wire(&mut session, root, r1_2, WireEndpoint::SheetPin(sig_a));
    draw_wire(&mut session, root, r2_2, r1_2);
    draw_wire(&mut session, root, r3_2, WireEndpoint::SheetPin(sig_b));
    draw_wire(&mut session, root, r4_2, r3_2);
    place_label(&mut session, root, r2_2, "SIG_A", "local");
    place_label(&mut session, root, r4_2, "SIG_B", "local");

    let (r5_1, r5_2) = (terminal(&session, child, &child_syms[0], "1"), terminal(&session, child, &child_syms[0], "2"));
    let r6_2 = terminal(&session, child, &child_syms[1], "2");
    let r7_2 = terminal(&session, child, &child_syms[2], "2");
    draw_wire(&mut session, child, r6_2, WireEndpoint::Label(sig_a));
    draw_wire(&mut session, child, r7_2, WireEndpoint::Label(sig_b));
    let child_wire_a = draw_wire(&mut session, child, r5_1, WireEndpoint::Label(sig_a));
    let child_wire_b = draw_wire(&mut session, child, r5_2, WireEndpoint::Label(sig_b));
    let before = session.snapshot().unwrap();

    // Swap R5.1 and R5.2 on the child sheet between SIG_A and SIG_B.
    apply(&mut session, DELETE_WIRE, json!({"sheet":child.id(),"wire":child_wire_a}));
    apply(&mut session, DELETE_WIRE, json!({"sheet":child.id(),"wire":child_wire_b}));
    draw_wire(&mut session, child, r5_1, WireEndpoint::Label(sig_b));
    draw_wire(&mut session, child, r5_2, WireEndpoint::Label(sig_a));
    let after = session.snapshot().unwrap();

    let diff = compare(&reopen(&before), &reopen(&after)).unwrap();
    assert!(diff.parts.is_empty(), "{diff:?}");
    assert_eq!(
        diff.connections,
        [
            ConnectionRow {
                component: r5_id.clone(),
                reference: "R5".into(),
                terminal: "1".into(),
                old: Some("SIG_A".into()),
                new: Some("SIG_B".into())
            },
            ConnectionRow { component: r5_id, reference: "R5".into(), terminal: "2".into(), old: Some("SIG_B".into()), new: Some("SIG_A".into()) },
        ]
    );
}

/// Pairing 2,000 unnamed nets (10,000 connected pins) with 50 swapped pin pairs uses indexed
/// terminal lookup instead of quadratic net-by-net scanning.
#[test]
fn large_net_diff_pairs_ten_thousand_pins_via_indexed_lookup() {
    let empty = Metadata::default();
    const NETS: usize = 2_000;
    const PINS_PER_NET: usize = 5;
    let total_parts = (NETS * PINS_PER_NET) as u64;
    let make_parts =
        || (1..=total_parts).map(|ordinal| (ordinal, synthetic_part(ordinal, &format!("R{ordinal}"), 1, &empty))).collect::<BTreeMap<_, _>>();
    let pin = |ordinal: u64| TerminalRef { part: format!("component-{ordinal}"), terminal: "1".into() };
    let mut old_nets = Vec::with_capacity(NETS);
    let mut new_nets = Vec::with_capacity(NETS);
    for net in 0..NETS {
        let base = (net * PINS_PER_NET) as u64 + 1;
        let members: Vec<TerminalRef> = (0..PINS_PER_NET as u64).map(|offset| pin(base + offset)).collect();
        old_nets.push(Net { id: None, name: format!("N{net:04}"), names: Vec::new(), terminals: members.clone() });
        new_nets.push(Net { id: None, name: format!("M{net:04}"), names: Vec::new(), terminals: members });
    }
    // Swap the first pin between each adjacent pair of the first 100 nets (50 swaps = 100 rows).
    for pair in 0..50 {
        let a = pair * 2;
        let b = a + 1;
        let first_a = new_nets[a].terminals[0].clone();
        let first_b = new_nets[b].terminals[0].clone();
        new_nets[a].terminals[0] = first_b;
        new_nets[b].terminals[0] = first_a;
    }

    let old_side = Side { parts: make_parts(), nets: old_nets, sheets: BTreeMap::new() };
    let new_side = Side { parts: make_parts(), nets: new_nets, sheets: BTreeMap::new() };
    let diff = diff_sides(&old_side, &new_side);
    assert!(diff.parts.is_empty());
    assert_eq!(diff.connections.len(), 100);
    assert_eq!(
        diff.connections[0],
        ConnectionRow {
            component: "component-1".into(),
            reference: "R1".into(),
            terminal: "1".into(),
            old: Some("N0000".into()),
            new: Some("M0001".into())
        }
    );
    assert_eq!(
        diff.connections[1],
        ConnectionRow {
            component: "component-6".into(),
            reference: "R6".into(),
            terminal: "1".into(),
            old: Some("N0001".into()),
            new: Some("M0000".into())
        }
    );
}
