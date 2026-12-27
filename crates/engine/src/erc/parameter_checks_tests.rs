use super::*;
use crate::{
    PLACE_SYMBOL, SET_SYMBOL_FIELDS, Session,
    erc::{self, waivers},
    persistence::encode_documents,
    schematic::fields::{Field, Metadata},
};
use serde_json::{Value, json};
use std::task::{Context, Poll, Waker};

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
    assert!(finding.appearances.iter().all(|at| at.occurrence.is_none()));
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

/// Unresolved `${VAR}` document variables in title blocks are also reported and clear once defined.
#[test]
fn title_block_document_variable_unresolved_is_one_warning() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let sheet = s.project().unwrap().sheet_target();
    apply(&mut s, crate::parameters::SET, json!({"scope":"sheet","sheet":sheet.id(),"name":"Revision","value":"${#}/${##} ${BOARD_REV}"}));
    let found = report(&mut s);
    assert_eq!(found.total_findings, 1, "{found:?}");
    let finding = &found.findings[0];
    assert_eq!(finding.rule, UNRESOLVED_REFERENCE);
    assert_eq!(finding.reference.as_deref(), Some("${BOARD_REV}"));
    assert_eq!(finding.text.as_deref(), Some("1/1 ${BOARD_REV}"));
    apply(&mut s, crate::parameters::SET, json!({"scope":"project","name":"BOARD_REV","value":"RevC"}));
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

/// Parameter findings can be waived, survive irrelevant moves or page count changes, go stale on
/// relevant changes, and go not_found once fixed.
#[test]
fn parameter_waivers_accept_survive_irrelevant_edits_and_stale_on_change() {
    let mut s = resistors("tight", "1 %");
    let sheet = s.project().unwrap().sheet_target();
    apply(
        &mut s,
        crate::parameters::SET,
        json!({"scope":"sheet","sheet":sheet.id(),"name":"Revision","value":"@instance.Page/@instance.Pages @project.REV"}),
    );
    let before = erc::run(s.project().unwrap(), s.revision());
    let params = before.parameters().unwrap();
    assert_eq!(params.total_findings, 2);
    let type_key = params.findings.iter().find(|f| f.rule == PARAMETER_TYPE_MISMATCH).unwrap().key.clone();
    let ref_key = params.findings.iter().find(|f| f.rule == UNRESOLVED_REFERENCE).unwrap().key.clone();

    apply(&mut s, waivers::WAIVE, json!({"finding":{"key":type_key},"reason":"Intentional text tolerance"}));
    apply(&mut s, waivers::WAIVE, json!({"finding":{"key":ref_key},"reason":"REV filled at release"}));
    let waived = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(waived.parameters().unwrap().total_findings, 0);
    assert_eq!(waived.waived.len(), 2);
    assert!(waived.waived.iter().any(|w| matches!(&w.finding, waivers::Finding::Parameters(f) if f.key == type_key)));
    assert!(waived.waived.iter().any(|w| matches!(&w.finding, waivers::Finding::Parameters(f) if f.key == ref_key)));
    assert!(waived.stale_waivers.is_empty());

    // Adding an unrelated sheet changes @instance.Pages on the first sheet but keeps both waivers valid.
    apply(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let after_sheet = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(after_sheet.parameters().unwrap().total_findings, 0);
    assert_eq!(after_sheet.waived.len(), 2);
    assert!(after_sheet.stale_waivers.is_empty());

    // Changing a field value or repeating @project.REV in another title-block field makes both waivers Changed.
    let first_symbol = s.project().unwrap().symbols()[0].id();
    let mut metadata = Metadata::default();
    metadata.fields.insert("2b6f0c1e-4a57-4d3e-9a51-0c8e2f7d1a01".into(), Field { name: "Tolerance".into(), value: "very tight".into() });
    apply(&mut s, SET_SYMBOL_FIELDS, json!({"sheet":sheet.id(),"symbol":first_symbol,"reference":"R1","value":"10k","metadata":metadata}));
    apply(&mut s, crate::parameters::SET, json!({"scope":"sheet","sheet":sheet.id(),"name":"Title","value":"Main @project.REV"}));
    let after_change = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(after_change.parameters().unwrap().total_findings, 2);
    assert!(after_change.waived.is_empty());
    assert_eq!(after_change.stale_waivers.len(), 2);
    assert!(after_change.stale_waivers.iter().all(|w| w.status == waivers::Stale::Changed));

    // Fixing both findings turns the waivers into NotFound.
    let mut fixed_meta = Metadata::default();
    fixed_meta.fields.insert("2b6f0c1e-4a57-4d3e-9a51-0c8e2f7d1a01".into(), Field { name: "Tolerance".into(), value: "2 %".into() });
    apply(&mut s, SET_SYMBOL_FIELDS, json!({"sheet":sheet.id(),"symbol":first_symbol,"reference":"R1","value":"10k","metadata":fixed_meta}));
    apply(&mut s, crate::parameters::SET, json!({"scope":"project","name":"REV","value":"A"}));
    let after_fix = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(after_fix.parameters().unwrap().total_findings, 0);
    assert_eq!(after_fix.stale_waivers.len(), 2);
    assert!(after_fix.stale_waivers.iter().all(|w| w.status == waivers::Stale::NotFound));
}

/// Over-limit and control-character keys fall back to bounded fingerprints that satisfy waiver validation.
#[test]
fn parameter_keys_stay_within_waiver_bounds() {
    let long_ref = format!("@project.{}", "A".repeat(240));
    let sheet_id = Uuid::from_u128(1);
    let ref_key = unresolved_reference_key(sheet_id, &long_ref);
    assert!(ref_key.starts_with(&format!("{UNRESOLVED_REFERENCE}/#")), "{ref_key}");
    assert!(ref_key.len() <= waivers::MAX_KEY_LEN);
    assert!(waivers::valid_finding(&json!({"key":ref_key})));

    let ctrl_type = type_mismatch_key("lib", "part", "bad\nfield");
    assert!(ctrl_type.starts_with(&format!("{PARAMETER_TYPE_MISMATCH}/#")), "{ctrl_type}");
    assert!(ctrl_type.len() <= waivers::MAX_KEY_LEN);
    assert!(waivers::valid_finding(&json!({"key":ctrl_type})));

    let long_type = type_mismatch_key(&"l".repeat(120), &"d".repeat(120), &"f".repeat(40));
    assert!(long_type.starts_with(&format!("{PARAMETER_TYPE_MISMATCH}/#")), "{long_type}");
    assert!(long_type.len() <= waivers::MAX_KEY_LEN);
    assert!(waivers::valid_finding(&json!({"key":long_type})));
}

/// Reports cap retained detail at MAX_FINDINGS with exact totals, and overflow findings remain waivable.
#[test]
fn parameter_report_truncates_at_max_findings_and_waives_overflow() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let sheet_count = 10usize;
    let per_sheet = 27usize;
    let count = sheet_count * per_sheet;
    assert!(count > MAX_FINDINGS);
    let mut sheets = vec![s.project().unwrap().sheet_target()];
    for i in 1..sheet_count {
        apply(&mut s, crate::sheets::CREATE_SHEET, json!({"name":format!("S{i}")}));
        sheets.push(s.project().unwrap().sheets().last().unwrap().target);
    }
    let refs: String = (0..per_sheet).map(|i| format!("@project.M{i:02}")).collect::<Vec<_>>().join(" ");
    for sheet in &sheets {
        apply(&mut s, crate::parameters::SET, json!({"scope":"sheet","sheet":sheet.id(),"name":"Revision","value":refs}));
    }
    let before = erc::run(s.project().unwrap(), s.revision());
    let params = before.parameters().unwrap();
    assert_eq!(params.total_findings, count);
    assert_eq!(params.findings.len(), MAX_FINDINGS);
    assert!(params.truncated);

    // Waive the last sheet's last finding, which is past MAX_FINDINGS.
    let overflow_sheet = sheets.last().unwrap();
    let overflow_ref = format!("@project.M{:02}", per_sheet - 1);
    let overflow_key = unresolved_reference_key(overflow_sheet.id(), &overflow_ref);
    assert!(!params.findings.iter().any(|f| f.key == overflow_key));
    apply(&mut s, waivers::WAIVE, json!({"finding":{"key":overflow_key},"reason":"Overflow sheet waived"}));
    let after = erc::run(s.project().unwrap(), s.revision());
    let params_after = after.parameters().unwrap();
    assert_eq!(params_after.total_findings, count - 1);
    assert_eq!(params_after.findings.len(), MAX_FINDINGS);
    assert!(params_after.truncated);
    assert_eq!(after.waived.len(), 1);
    let waivers::Finding::Parameters(ref waived_finding) = after.waived[0].finding else {
        panic!("expected Parameters waived finding");
    };
    assert_eq!(waived_finding.key, overflow_key);
    assert_eq!(waived_finding.sheet, Some(*overflow_sheet));
}

/// Repeated channel sheets expand field type mismatches across channel occurrences without a second
/// instance model, and channel waivers reject a fresh expansion reusing numeric IDs.
#[test]
fn channel_parameter_type_mismatch_expands_occurrences_and_scopes_waivers() {
    let mut s = resistors("tight", "1 %");
    let sheet = s.project().unwrap().sheet_target();
    let records = s.project().unwrap().repeat_sheet(sheet, 2).unwrap();
    s.set_erc_instances(Some(records.clone())).unwrap();
    s.execute(erc::RUN, &json!({})).unwrap();
    let (before, _) = s.erc_report().unwrap();
    let params = before.parameters().unwrap();
    assert_eq!(params.total_findings, 1);
    let finding = &params.findings[0];
    assert_eq!(finding.rule, PARAMETER_TYPE_MISMATCH);
    assert_eq!(finding.values.len(), 4, "two resistors across two channels");
    assert_eq!(finding.appearances.len(), 4);
    assert!(finding.appearances.iter().all(|at| at.occurrence.is_some()));

    let key = finding.key.clone();
    apply(&mut s, waivers::WAIVE, json!({"finding":{"key":key},"reason":"Repeated channel field accepted"}));
    s.execute(erc::RUN, &json!({})).unwrap();
    let (after_waive, _) = s.erc_report().unwrap();
    assert_eq!(after_waive.parameters().unwrap().total_findings, 0);
    assert_eq!(after_waive.waived.len(), 1);
    assert!(after_waive.stale_waivers.is_empty());

    // Fresh repeat allocates new circuit-use UUIDs -> waiver becomes Changed.
    let fresh = s.project().unwrap().repeat_sheet(sheet, 2).unwrap();
    s.set_erc_instances(Some(fresh)).unwrap();
    s.execute(erc::RUN, &json!({})).unwrap();
    let (after_fresh, _) = s.erc_report().unwrap();
    assert_eq!(after_fresh.parameters().unwrap().total_findings, 1);
    assert!(after_fresh.waived.is_empty());
    assert_eq!(after_fresh.stale_waivers.len(), 1);
    assert_eq!(after_fresh.stale_waivers[0].status, waivers::Stale::Changed);

    // Unrelated edit returns to native scope with occurrence: None.
    s.apply("project.rename", &json!({"name":"Native again"})).unwrap();
    s.execute(erc::RUN, &json!({})).unwrap();
    let (native, _) = s.erc_report().unwrap();
    let native_finding = &native.parameters().unwrap().findings[0];
    assert_eq!(native_finding.values.len(), 2);
    assert!(native_finding.appearances.iter().all(|at| at.occurrence.is_none()));
}

/// Batched ERC computation yields cooperatively while evaluating parameter checks.
#[test]
fn parameter_checks_batched_compute_yields_cooperatively() {
    let mut s = resistors("tight", "1 %");
    let input = s.prepare_erc(&json!({})).unwrap();
    let mut future = std::pin::pin!(input.compute());
    let mut cx = Context::from_waker(Waker::noop());
    let mut yields = 0usize;
    let prepared = loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Pending => yields += 1,
            Poll::Ready(prepared) => break prepared,
        }
    };
    assert!(yields > 0, "expected cooperative yields during ERC compute");
    assert!(prepared.publish(&mut s));
    assert_eq!(s.erc_report().unwrap().0.parameters().unwrap().total_findings, 1);
}
