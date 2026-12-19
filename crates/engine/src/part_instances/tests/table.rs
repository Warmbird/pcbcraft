//! The component table's rows: one per physical component, read without touching history.
use super::fields::{fixture, footprint, run};
use crate::{Session, SessionScope};
use serde_json::{Value, json};

/// The read command under test, spelled as clients send it.
const INSPECT_FIELDS: &str = "part.inspect_fields";

/// Five resistors and a two-unit amplifier read as six rows in project order. The amplifier is
/// one row counting both units; assigned packages and component fields appear on their rows.
#[test]
fn rows_list_each_physical_component_once_with_its_fields_and_footprint() {
    let mut s = fixture();
    let ids: Vec<String> = s.project().unwrap().components().map(|part| part.id()).collect();
    let maker = json!({"manufacturer":{"name":"Manufacturer","value":"Example Resistors"}});
    run(&mut s, json!([{"component":ids[0],"footprint":footprint(json!({"1":"1","2":"2"}))},{"component":ids[1],"fields":maker}]), false).unwrap();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let reply = s.execute(INSPECT_FIELDS, &json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(reply["revision"], json!(revision));
    let rows = reply["components"].as_array().unwrap();
    assert_eq!(rows.iter().map(|row| row["component"].as_str().unwrap()).collect::<Vec<_>>(), ids);
    assert_eq!(rows.iter().map(|row| row["units"].as_u64().unwrap()).collect::<Vec<_>>(), [1, 1, 1, 1, 1, 2]);
    assert_eq!(rows[0]["footprint"]["library"], "basic-components");
    assert_eq!(rows[0]["footprint"]["definition"], "resistor-0402");
    assert_eq!(rows[0]["footprint"]["definition_revision"], 4);
    assert!(rows[0]["footprint"]["name"].as_str().is_some_and(|name| !name.is_empty()), "{}", rows[0]);
    assert_eq!(rows[1]["fields"]["manufacturer"]["value"], "Example Resistors");
    assert_eq!(rows[1]["footprint"], Value::Null);
    assert_eq!(rows[0]["reference"], "R1");
    assert_eq!(json!(s.project().unwrap().component_rows()), reply["components"]);
}

/// A read-only session lists the same rows; without a project the read is refused.
#[test]
fn read_only_sessions_read_the_rows_and_no_project_is_refused() {
    let s = fixture();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(s.snapshot().unwrap());
    assert_eq!(reader.execute(INSPECT_FIELDS, &json!({})).unwrap()["components"].as_array().unwrap().len(), 6);
    assert!(Session::default().execute(INSPECT_FIELDS, &json!({})).is_err());
    assert!(reader.execute(INSPECT_FIELDS, &json!({"unknown":true})).is_err());
}

/// Object-query filtering evaluates boolean expressions, text selectors, custom fields and
/// numeric properties without mutating project state, revision or undo history.
#[test]
fn query_predicate_filters_component_rows_read_only() {
    let mut s = fixture();
    let ids: Vec<String> = s.project().unwrap().components().map(|part| part.id()).collect();
    run(
        &mut s,
        json!([
            {"component": ids[0], "value": "10k", "footprint": footprint(json!({"1":"1","2":"2"})),
             "fields": {"manufacturer": {"name": "Manufacturer", "value": "Yageo"},
                        "6f9a2a3c-0c6b-4a55-9d2e-2b1d7f0c1a11": {"name": "Tolerance", "value": "1%"}}},
            {"component": ids[1], "value": "10k",
             "fields": {"manufacturer": {"name": "Manufacturer", "value": "Vishay"}}},
            {"component": ids[2], "value": "4.7k",
             "fields": {"manufacturer": {"name": "Manufacturer", "value": "Yageo"}}},
        ]),
        false,
    )
    .unwrap();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let project = s.project().unwrap();
    let rows = project.component_rows();
    let refs = |q: &str| -> Vec<&str> { project.filter_component_rows(&rows, q).unwrap().into_iter().map(|i| rows[i].reference.as_str()).collect() };

    assert_eq!(refs(r#"value = "10k""#), ["R1", "R2"]);
    assert_eq!(refs(r#"value = "10k" and field("manufacturer") = "Yageo""#), ["R1"]);
    assert_eq!(refs(r#"field("Manufacturer") = "Yageo" or part_reference = "R2""#), ["R1", "R2", "R3"]);
    assert_eq!(refs(r#"footprint = "resistor-0402""#), ["R1"]);
    assert_eq!(refs(r#"footprint = "basic-components/resistor-0402""#), ["R1"]);
    assert_eq!(refs(r#"footprint != """#), ["R1"]);
    assert_eq!(refs(r#"not (value = "10k") and field("manufacturer") = "Yageo""#), ["R3"]);
    assert_eq!(refs(r#"property("units") >= 2"#), ["U1"]);
    assert_eq!(refs(r#"property("Tolerance") = 1"#), ["R1"]);
    assert_eq!(refs(r#"part_reference = "U1 A""#), ["U1"]);
    assert_eq!(refs(r#"sheet = "Main""#).len(), 6);
    assert_eq!(refs("true").len(), 6);
    assert!(refs("false").is_empty());

    assert!(project.filter_component_rows(&rows, "").is_err());
    assert!(project.filter_component_rows(&rows, "unknown_selector = \"x\"").is_err());
    assert!(project.filter_component_rows(&rows, "value > 10").is_err());

    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}
