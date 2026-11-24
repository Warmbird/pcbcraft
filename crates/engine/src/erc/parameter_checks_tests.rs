use super::*;
use crate::{
    PLACE_SYMBOL, SET_SYMBOL_FIELDS, Session, erc,
    persistence::encode_documents,
    schematic::fields::{Field, Metadata},
};
use serde_json::{Value, json};

fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// Two resistors, R1 and R2, each with one Tolerance field holding the given value.
fn resistors(first: &str, second: &str) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for x_nm in [0, 25_400_000] {
        apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x_nm,"y_nm":0}));
    }
    let symbols: Vec<String> = s.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    let fields =
        [("R1", "Tolerance", first, "2b6f0c1e-4a57-4d3e-9a51-0c8e2f7d1a01"), ("R2", "tolerance", second, "2b6f0c1e-4a57-4d3e-9a51-0c8e2f7d1a02")];
    for (symbol, (reference, name, value, id)) in symbols.iter().zip(fields) {
        let mut metadata = Metadata::default();
        metadata.fields.insert(id.into(), Field { name: name.into(), value: value.into() });
        apply(&mut s, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":"10k","metadata":metadata}));
    }
    s
}

fn report(s: &mut Session) -> Report {
    s.execute(erc::RUN, &json!({})).unwrap();
    s.erc_report().unwrap().0.parameters().unwrap().clone()
}

/// Done test, first half: two instances of one part with Tolerance as text and as 1 % give one
/// warning naming the part, the field and both values with their kinds and drawings. The run is
/// read-only and repeatable.
#[test]
fn tolerance_as_text_and_as_one_percent_is_one_warning() {
    let mut s = resistors("tight", "1 %");
    let snapshot = s.snapshot().unwrap();
    let before = encode_documents(snapshot.clone()).unwrap();
    let inspected = s.inspect();
    let revision = s.revision();
    let checked = report(&mut s);
    let ran = s.execute(erc::REPORT, &json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert_eq!(s.inspect(), inspected);
    assert_eq!((checked.total_findings, checked.truncated), (1, false), "{checked:?}");
    let finding = &checked.findings[0];
    assert_eq!((finding.rule, finding.severity), (PARAMETER_TYPE_MISMATCH, "warning"));
    assert_eq!(finding.field.as_deref(), Some("Tolerance"));
    let definition = finding.definition.clone().unwrap();
    assert!(definition.ends_with("/resistor"), "{definition}");
    assert_eq!(finding.key, format!("parameter_type_mismatch/{definition}/tolerance"));
    let mut values = finding.values.iter().map(|value| (value.reference.as_str(), value.value.as_str(), value.kind)).collect::<Vec<_>>();
    values.sort_unstable();
    assert_eq!(values, [("R1", "tight", "text"), ("R2", "1 %", "quantity")]);
    let mut drawn = finding.appearances.iter().map(|at| (at.symbol.clone(), at.at)).collect::<Vec<_>>();
    let mut symbols = snapshot.symbols().iter().map(|symbol| (symbol.id(), symbol.position)).collect::<Vec<_>>();
    drawn.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    symbols.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(drawn, symbols);
    assert_eq!(s.execute(erc::RUN, &json!({})).unwrap(), ran);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");
    assert_eq!(report(&mut s).total_findings, 0);
}

/// Values of one kind on every instance, written differently, are clean.
#[test]
fn tolerances_that_are_all_quantities_are_clean() {
    assert_eq!(report(&mut resistors("1 %", "2%")).total_findings, 0);
    assert_eq!(report(&mut resistors("tight", "loose")).total_findings, 0);
    assert_eq!(report(&mut resistors("1 %", "  ")).total_findings, 0);
}

/// Done test, second half: a title block field showing `@project.REV` with no REV defined gives
/// one warning at that text; defining REV clears it.
#[test]
fn title_block_reference_to_an_undefined_parameter_is_one_warning() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    assert_eq!(report(&mut s).total_findings, 0, "the default zoned frame resolves");
    let sheet = s.project().unwrap().sheet_target();
    apply(
        &mut s,
        crate::parameters::SET,
        json!({"scope":"sheet","sheet":sheet.id(),"name":"Revision","value":"@instance.page: @project.REV, @project.REV"}),
    );
    let found = report(&mut s);
    assert_eq!(found.total_findings, 1, "{found:?}");
    let finding = &found.findings[0];
    assert_eq!((finding.rule, finding.severity), (UNRESOLVED_REFERENCE, "warning"));
    assert_eq!(finding.reference.as_deref(), Some("@project.REV"));
    assert_eq!(finding.sheet, Some(sheet));
    assert_eq!(finding.key, format!("unresolved_reference/{}/@project.REV", sheet.id()));
    let frame = s.project().unwrap().frame().unwrap();
    let shown = frame.texts.iter().find(|text| text.text.contains("@project.REV")).unwrap();
    assert_eq!((finding.text.as_deref(), finding.at), (Some(shown.text.as_str()), Some(shown.at)));
    apply(&mut s, crate::parameters::SET, json!({"scope":"project","name":"REV","value":"B"}));
    assert!(shown.text.starts_with("1: "));
    assert_eq!(report(&mut s).total_findings, 0);
}

/// A referenced name is deduplicated within a sheet, not across sheets. Child and root frames
/// report their Browser numbers and exact anchors even when storage order puts the child last.
#[test]
fn unresolved_references_match_each_sheet_frame_in_browser_order() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let root = s.project().unwrap().sheet_target();
    apply(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Other"}));
    apply(&mut s, crate::hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Child","x_nm":0,"y_nm":0}));
    let sheets = s.project().unwrap().page_order();
    assert_eq!(sheets.len(), 3);
    for sheet in &sheets {
        apply(
            &mut s,
            crate::parameters::SET,
            json!({"scope":"sheet","sheet":sheet.id(),"name":"Revision","value":"@instance.Page/@instance.Pages @project.MISSING"}),
        );
    }
    let found = report(&mut s);
    assert_eq!(found.total_findings, 3);
    for (index, sheet) in sheets.into_iter().enumerate() {
        let frame = s.project().unwrap().for_sheet(sheet).unwrap().frame().unwrap();
        let expected = format!("{}/3 @project.MISSING", index + 1);
        let text = frame.texts.iter().find(|text| text.text == expected).unwrap();
        let warning = found.findings.iter().find(|item| item.sheet == Some(sheet)).unwrap();
        assert_eq!((warning.text.as_deref(), warning.at), (Some(expected.as_str()), Some(text.at)));
    }
}

/// Numbers with or without a short unit read as quantities; words and long phrases do not.
#[test]
fn quantity_reading() {
    for value in ["1 %", "1%", "10k", "4k7", "100 nF", "-5", "±0.5 %", "3.3V", "1 mmHg/s"] {
        assert!(is_quantity(value), "{value}");
    }
    for value in ["tight", "", "%", "1.2.3", "1 % or better", "10 k Ω", "1 mmHg/ss"] {
        assert!(!is_quantity(value), "{value}");
    }
}
