use super::*;
use crate::{ASSIGN_FOOTPRINT, PLACE_RESISTOR, PLACE_UNIT, SET_SYMBOL_FIELDS, persistence::encode_documents};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Construct fixtures with revision-checked edits and test-only numeric handles.
fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply_fixture(command, &params).unwrap();
}

/// Six instances on two sheets, including two placements of one multi-unit instance.
/// Keep controls with the wrong value, wrong case, or an unassigned package.
fn fixture() -> (Session, SheetTarget, SheetTarget) {
    let mut s = crate::multiunit_tests::session();
    let project = s.snapshot().unwrap();
    let root = project.sheet_target();
    let dual = &project.symbols()[0];
    edit(&mut s, SET_SYMBOL_FIELDS, json!({"sheet":root.id(),"symbol":dual.id(),"reference":project.reference(dual),"value":"10k"}));
    let package = s.libraries.footprint("units", "illustrative-six-pad", 1).unwrap();
    edit(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"component":dual.component_id(),"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6"}}),
    );
    edit(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let other = s.project().unwrap().sheets().nth(1).unwrap().target;
    edit(&mut s, PLACE_UNIT, json!({"sheet":other.id(),"component":dual.component_id(),"unit":"b","x_nm":0,"y_nm":0}));
    for (i, (sheet, value, assign)) in
        [(root, "10k", true), (root, "1k", true), (other, "10k", true), (other, "10K", true), (other, "10k", false)].into_iter().enumerate()
    {
        edit(&mut s, PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":(i as i64 + 1)*10_000_000,"y_nm":0}));
        let view = s.project().unwrap().for_sheet(sheet).unwrap();
        let symbol = view.symbols().last().unwrap();
        edit(&mut s, SET_SYMBOL_FIELDS, json!({"sheet":sheet.id(),"symbol":symbol.id(),"reference":view.reference(symbol),"value":value}));
        if assign {
            let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
            edit(
                &mut s,
                ASSIGN_FOOTPRINT,
                json!({"component":symbol.component_id(),"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
            );
        }
    }
    assert_eq!(s.project().unwrap().components().count(), 6);
    assert_eq!(s.project().unwrap().all_symbols().count(), 7);
    (s, root, other)
}

/// The expected UUIDs come from independently selected placements, not query text resolution.
#[test]
fn value_and_footprint_match_symbol_ids_across_two_sheets() {
    let (s, root, other) = fixture();
    let p = s.project().unwrap();
    let target = Target::Project(p.id());
    let mut expected = BTreeSet::new();
    for (sheet, x) in [(root, 10_000_000), (other, 30_000_000)] {
        let view = p.for_sheet(sheet).unwrap();
        let unit = view.symbols().iter().find(|unit| unit.position.x_nm == x).unwrap();
        expected.insert(p.object_uuid(Kind::Symbol, unit.ordinal).unwrap());
    }
    for text in [r#"value = "10k" and footprint = "resistor-0402""#, r#"property("value") = "10k" and property("footprint") = "resistor-0402""#] {
        let result = s.query_schematic_parts(target, text).unwrap();
        assert_eq!(result.target(), target);
        assert_eq!(result.revision(), s.revision());
        assert_eq!(result.parts().len(), 2);
        assert_eq!(result.parts().iter().flat_map(|part| part.units.iter().map(|unit| unit.id)).collect::<BTreeSet<_>>(), expected);
    }
    let result = s.query_schematic_parts(target, r#"kind = "part" and value = "10K" and footprint = "resistor-0402""#).unwrap();
    assert_eq!(result.parts().len(), 1);
    assert_eq!(result.parts()[0].units[0].sheet, other);
    assert!(s.query_schematic_parts(target, r#"value = "10k" and footprint = "RESISTOR-0402""#).unwrap().parts().is_empty());
}

/// Units on separate authored sheets return one part identity, not duplicate instances.
#[test]
fn multiunit_results_group_placed_units_in_scope() {
    let (s, root, other) = fixture();
    let p = s.project().unwrap();
    let text = r#"value = "10k" and footprint = "illustrative-six-pad""#;
    let full = s.query_schematic_parts(Target::Project(p.id()), text).unwrap();
    assert_eq!(full.parts().len(), 1);
    assert_eq!(full.parts()[0].units.len(), 2);
    let mut expected = Vec::new();
    for sheet in [root, other] {
        let view = p.for_sheet(sheet).unwrap();
        let unit = view.symbols().iter().find(|symbol| symbol.definition.id == "dual-amplifier").unwrap();
        let matched = UnitMatch { sheet, id: p.object_uuid(Kind::Symbol, unit.ordinal).unwrap() };
        expected.push(matched);
        let local = s.query_schematic_parts(Target::Sheet(sheet), text).unwrap();
        assert_eq!(local.parts(), &[PartMatch { id: p.object_uuid(Kind::PartInstance, unit.component).unwrap(), units: vec![matched] }]);
        assert_eq!(full.parts()[0].id, local.parts()[0].id);
    }
    for unit in expected {
        assert!(full.parts()[0].units.contains(&unit));
    }
}

/// Semantic errors are typed and atomic, even inside a branch that cannot be matched.
#[test]
fn refuses_unknown_scope_and_unsupported_or_mistyped_predicates() {
    let (s, root, _) = fixture();
    let target = Target::Sheet(root);
    let foreign = Target::Project(Uuid::nil());
    let missing = Target::Sheet(SheetTarget { sheet: Uuid::nil(), ..root });
    assert_eq!(Session::default().query_schematic_parts(target, "true").unwrap_err(), Error::UnknownTarget);
    for bad in [foreign, missing] {
        assert_eq!(s.query_schematic_parts(bad, "true").unwrap_err(), Error::UnknownTarget);
    }
    for (bad, error) in [
        (r#"true or property("width_nm") = "1""#, Error::UnknownProperty { property: "width_nm".into(), offset: 8 }),
        (r#"true or property("value") = 1"#, Error::WrongPropertyType { property: "value".into(), offset: 8 }),
        (r#"true or kind = "wire""#, Error::UnknownKind { value: "wire".into(), offset: 8 }),
        (r#"true or net = "GND""#, Error::UnsupportedPredicate { offset: 8 }),
        ("true or inside(rect(0, 0, 1, 1))", Error::UnsupportedPredicate { offset: 8 }),
    ] {
        assert_eq!(s.query_schematic_parts(target, bad).unwrap_err(), error);
    }
    let bad = format!("{}true", "!".repeat(query::MAX_QUERY_DEPTH + 1));
    assert!(matches!(s.query_schematic_parts(target, &bad), Err(Error::Syntax(ParseError { kind: query::ParseErrorKind::LimitExceeded, .. }))));
}

/// Raw snapshots cannot supply permanent IDs; do not invent IDs or return incomplete rows.
#[test]
fn refuses_matching_objects_without_permanent_uuids() {
    let (mut s, root, _) = fixture();
    let mut raw = s.project().unwrap().clone();
    raw.object_ids = Arc::default();
    s.open_snapshot(Arc::new(raw));
    let target = Target::Sheet(root);
    assert_eq!(s.query_schematic_parts(target, "true").unwrap_err(), Error::MissingObjectIdentity);
    assert!(s.query_schematic_parts(target, "false").unwrap().parts().is_empty());
}

/// Project pages preserve grouped units and refuse an old continuation after a shared edit.
#[test]
fn schematic_matches_page_and_refuse_after_shared_edit() {
    let (mut s, root, _) = fixture();
    let target = Target::Project(s.project().unwrap().id());
    let result = s.query_schematic_parts(target, "true").unwrap();
    let first = result.page(&s, 3, None).unwrap();
    let second = result.page(&s, 3, first.next.as_ref()).unwrap();
    assert_eq!((first.total_count, second.total_count), (6, 6));
    assert_eq!((first.rows.len(), second.rows.len()), (3, 3));
    assert!(second.next.is_none());
    let rows = first.rows.iter().chain(second.rows);
    assert!(rows.clone().eq(result.parts()));
    assert_eq!(rows.filter(|part| part.units.len() == 2).count(), 1);
    assert!(result.parts().windows(2).all(|pair| pair[0].id < pair[1].id));
    assert!(result.parts().iter().all(|part| part.units.windows(2).all(|pair| pair[0].id < pair[1].id)));
    edit(&mut s, PLACE_RESISTOR, json!({"sheet":root.id(),"x_nm":80_000_000,"y_nm":0}));
    assert_eq!(result.page(&s, 3, first.next.as_ref()).unwrap_err(), query::paging::Error::StaleRevision);
}

/// Fill the placement cap through shared commands in batches, then compare every
/// page against the authored identities and revoke the continuation after an edit.
#[test]
fn full_schematic_pages_match_authored_parts_and_refuse_after_edit() {
    use crate::{clipboard, schematic::MAX_SYMBOLS};

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let batch = 64;
    for column in 0..batch {
        edit(&mut session, PLACE_RESISTOR, json!({"x_nm":column * 10_000_000,"y_nm":0}));
    }
    let project = session.project().unwrap();
    let project_target = Target::Project(project.id());
    let sheet = project.sheet_target();
    let symbols: Vec<_> = project.symbols().iter().map(|symbol| project.object_uuid(Kind::Symbol, symbol.ordinal).unwrap()).collect();
    let revision = session.revision();
    let copied = session.execute(clipboard::COPY, &json!({"items":{"symbols":symbols,"wires":[]},"expected_revision":revision})).unwrap();
    for (row, count) in (batch..MAX_SYMBOLS).step_by(batch).enumerate() {
        assert!(count + batch <= MAX_SYMBOLS);
        edit(&mut session, clipboard::PASTE, json!({"text":copied["clipboard"],"x_nm":0,"y_nm":(row + 1) * 10_000_000}));
    }
    let project = session.project().unwrap();
    assert_eq!(project.symbols().len(), MAX_SYMBOLS);
    assert_eq!(project.components().count(), MAX_SYMBOLS);
    let mut expected: Vec<_> = project
        .symbols()
        .iter()
        .map(|symbol| PartMatch {
            id: project.object_uuid(Kind::PartInstance, symbol.component).unwrap(),
            units: vec![UnitMatch { sheet, id: project.object_uuid(Kind::Symbol, symbol.ordinal).unwrap() }],
        })
        .collect();
    expected.sort_unstable_by_key(|part| part.id);
    let symbol = &project.symbols()[0];
    let fields = json!({"sheet":sheet.id(),"symbol":symbol.id(),"reference":project.reference(symbol),"value":"changed"});
    let result = session.query_schematic_parts(project_target, "true").unwrap();
    let first = result.page(&session, 1_500, None).unwrap();
    let second = result.page(&session, 1_500, first.next.as_ref()).unwrap();
    let third = result.page(&session, 1_500, second.next.as_ref()).unwrap();
    assert_eq!([first.total_count, second.total_count, third.total_count], [4_096; 3]);
    assert_eq!([first.rows.len(), second.rows.len(), third.rows.len()], [1_500, 1_500, 1_096]);
    assert!(third.next.is_none());
    assert_eq!(result.parts(), expected);
    assert!(first.rows.iter().chain(second.rows).chain(third.rows).eq(&expected));
    edit(&mut session, SET_SYMBOL_FIELDS, fields);
    assert_eq!(result.page(&session, 1_500, first.next.as_ref()).unwrap_err(), query::paging::Error::StaleRevision);
}

/// Reads and refusals preserve the exact snapshot, encoded documents, revision and redo.
#[test]
fn schematic_query_is_read_only_and_stale_after_redo() {
    let (mut s, root, _) = fixture();
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let revision = s.revision();
    let result = s.query_schematic_parts(Target::Sheet(root), r#"value = "10k""#).unwrap();
    assert_eq!(
        s.query_schematic_parts(Target::Sheet(root), r#"property("value") = 1"#).unwrap_err(),
        Error::WrongPropertyType { property: "value".into(), offset: 0 }
    );
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert!(result.is_current(&s));
    let mut separate = Session::default();
    separate.open_snapshot(before);
    assert!(!result.is_current(&separate));
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    assert!(!result.is_current(&s));
}
