mod connections;
use super::*;
use crate::{DELETE_SYMBOL, MOVE_SYMBOL, PLACE_SYMBOL, PLACE_UNIT, SET_SYMBOL_FIELDS, Session, persistence, sheets::CREATE_SHEET};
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
        json!({"format":"pcbcraft-schematic-diff/1","ambiguous":[],"possible_divergence":false,"connections":[],"net_ties":[],"parts":[
            {"kind":"changed","component":resistor.id(),"reference":resistor.reference(),"property":"value","label":"Value",
                "old":resistor.value(),"new":"22k"},
            {"kind":"added","component":added.id(),"reference":added.reference(),"value":added.value()}
        ]})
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
    assert_eq!(
        diff.to_json().unwrap(),
        r#"{"format":"pcbcraft-schematic-diff/1","parts":[],"ambiguous":[],"possible_divergence":false,"connections":[],"net_ties":[]}"#
    );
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
    let [PartRow::Ambiguous { component, reason, old: was, new: now }] = &diff.ambiguous[..] else { panic!("{diff:?}") };
    assert!(diff.parts.is_empty());
    assert_eq!(*component, a.id());
    assert_eq!(reason, AMBIGUOUS_REASON);
    assert_eq!(was.pins, ["1", "2"]);
    assert_eq!(now.pins, ["1", "2"]);
    assert!(diff.connections.is_empty());
    assert_eq!((was.reference.as_str(), now.reference.as_str()), (a.reference(), b.reference()));
    assert!(was.symbol.contains("/resistor@") && now.symbol.contains("/capacitor@"), "{diff:?}");
    let json = serde_json::from_str::<Value>(&diff.to_json().unwrap()).unwrap();
    assert_eq!(json["ambiguous"][0]["kind"], "ambiguous");
    assert_eq!(json["ambiguous"][0]["reason"], AMBIGUOUS_REASON);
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

/// Opposite deletions create reciprocal gaps. The first shared part changes only its
/// reference, the second only its symbol. Neither should be presented as an edit.
#[test]
fn reciprocal_gaps_make_either_identity_change_ambiguous() {
    let root = fixture().snapshot().unwrap();
    let mut left = branch(&root);
    let mut right = branch(&root);
    for (session, definition) in [(&mut left, "resistor"), (&mut right, "capacitor")] {
        apply(session, PLACE_SYMBOL, json!({"definition":definition,"x_nm":5_080_000,"y_nm":0}));
        let symbol = session.project().unwrap().symbols()[1].id();
        set_fields(session, &symbol, "X1", "10k", None);
        for x in [10_160_000, 15_240_000] {
            apply(session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x,"y_nm":0}));
        }
    }
    let saved = left.snapshot().unwrap();
    let symbols = saved.symbols();
    set_fields(&mut right, &symbols[0].id(), "R99", saved.components().next().unwrap().value(), None);
    apply(&mut left, DELETE_SYMBOL, json!({"symbol":symbols[2].id()}));
    assert!(!possible_divergence(left.project().unwrap(), right.project().unwrap()));
    apply(&mut right, DELETE_SYMBOL, json!({"symbol":symbols[3].id()}));
    let old = reopen(&left.snapshot().unwrap());
    let new = reopen(&right.snapshot().unwrap());
    let diff = compare(&old, &new).unwrap();
    assert!(diff.possible_divergence);
    assert_eq!(diff.ambiguous.len(), 2);
    assert!(diff.ambiguous.iter().all(|row| matches!(row, PartRow::Ambiguous { reason, .. } if reason == DIVERGENCE_REASON)));
    assert!(matches!(diff.parts[..], [PartRow::Added { .. }, PartRow::Removed { .. }]));
    assert!(diff.to_text().contains("possible divergence"));
    let mut legacy = old;
    Arc::make_mut(&mut legacy).numeric_id_high_water = None;
    assert!(!possible_divergence(&legacy, &new));
    assert!(!possible_divergence(&new, &legacy));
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

    assert!(added_empty.to_text().contains("Manufacturer part number: (none) -> \"\"\n"), "{}", added_empty.to_text());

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
    assert!(removed_empty.to_text().contains("Manufacturer part number: \"\" -> (none)\n"), "{}", removed_empty.to_text());
}

/// Optional field values with trailing whitespace, literal `(none)`, or quotes stay
/// unambiguous in text output while JSON keeps raw null/string values.
#[test]
fn optional_field_text_preserves_whitespace_and_sentinel_distinctions() {
    let mut session = fixture();
    let absent = session.snapshot().unwrap();
    let part = absent.components().next().unwrap();
    let symbol = absent.symbols()[0].id();

    // Absent to literal "(none)"
    set_fields(&mut session, &symbol, part.reference(), part.value(), Some(metadata("Manufacturer part number", "(none)", false)));
    let literal_none = session.snapshot().unwrap();
    let added_literal_none = compare(&reopen(&absent), &reopen(&literal_none)).unwrap();
    assert!(added_literal_none.to_text().contains("Manufacturer part number: (none) -> \"(none)\"\n"), "{}", added_literal_none.to_text());
    let json_none: Value = serde_json::from_str(&added_literal_none.to_json().unwrap()).unwrap();
    assert_eq!(json_none["parts"][0]["old"], Value::Null);
    assert_eq!(json_none["parts"][0]["new"], json!("(none)"));

    // "ABC" to "ABC " (trailing space must not be trimmed away)
    set_fields(&mut session, &symbol, part.reference(), part.value(), Some(metadata("Manufacturer part number", "ABC", false)));
    let abc = session.snapshot().unwrap();
    set_fields(&mut session, &symbol, part.reference(), part.value(), Some(metadata("Manufacturer part number", "ABC ", false)));
    let abc_space = session.snapshot().unwrap();
    let trailing_space = compare(&reopen(&abc), &reopen(&abc_space)).unwrap();
    assert!(trailing_space.to_text().contains("Manufacturer part number: ABC -> \"ABC \"\n"), "{}", trailing_space.to_text());
    let json_space: Value = serde_json::from_str(&trailing_space.to_json().unwrap()).unwrap();
    assert_eq!(json_space["parts"][0]["old"], json!("ABC"));
    assert_eq!(json_space["parts"][0]["new"], json!("ABC "));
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
    let old_side = Side { parts: old_parts, sheets: BTreeMap::new() };
    let new_side = Side { parts: new_parts, sheets: BTreeMap::new() };

    let diff = diff_sides(&old_side, &new_side, false).unwrap();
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

    // Still only 10,000 rows, but JSON escaping doubles every backslash.
    let mut large = new_side;
    for part in large.parts.values_mut() {
        part.netlist.value = "\\".repeat(1800);
    }
    assert_eq!(diff_sides(&old_side, &large, false).unwrap_err(), LIMIT_ERROR);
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
    let placed = compare(&root, &old).unwrap();
    assert!(!placed.connections.is_empty());
    assert!(placed.connections.iter().all(|p| p.old == PinState::Unplaced && p.new == PinState::Unconnected));
    let unplaced = compare(&old, &root).unwrap();
    assert!(unplaced.connections.iter().all(|p| p.new == PinState::Unplaced && p.old == PinState::Unconnected));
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
