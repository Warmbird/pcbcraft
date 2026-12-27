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

/// Build `parts` resistors on the root sheet, each with `field_count` fields where the first part
/// holds a quantity (`1 %`) and the rest hold `text_value(field_index, part_index)`. Optionally
/// adds one clean all-quantity field `Clean`.
fn scaled_resistors(parts: usize, field_count: usize, include_clean: bool, text_value: impl Fn(usize, usize) -> String) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for i in 0..parts {
        apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":(i as i64) * 10_000_000,"y_nm":0}));
    }
    let symbols: Vec<String> = s.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    for (part_index, symbol) in symbols.iter().enumerate() {
        let mut metadata = Metadata::default();
        for field_index in 0..field_count {
            let id = Uuid::from_u128(0x0001_0000 + (part_index as u128) * 1024 + field_index as u128).to_string();
            let value = if part_index == 0 { "1 %".to_owned() } else { text_value(field_index, part_index) };
            metadata.fields.insert(id, Field { name: format!("F{field_index:02}"), value });
        }
        if include_clean {
            let id = Uuid::from_u128(0x0002_0000 + part_index as u128).to_string();
            metadata.fields.insert(id, Field { name: "Clean".into(), value: "10 %".into() });
        }
        apply(&mut s, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":format!("R{}", part_index + 1),"value":"10k","metadata":metadata}));
    }
    s
}

/// Polling `parameter_checks::check` directly with a fresh `Batch` (bypassing registry pauses)
/// yields cooperatively inside every grouped, waived, placement, and reference phase and matches
/// synchronous output byte-for-byte.
#[test]
fn parameter_checks_batched_compute_yields_cooperatively() {
    let mut s = scaled_resistors(16, 5, true, |field_index, part_index| format!("text-{field_index}-{part_index}"));
    let sheet = s.project().unwrap().sheet_target();
    let unresolved: String = (0..65).map(|i| format!("@project.U{i:02}")).collect::<Vec<_>>().join(" ");
    apply(&mut s, crate::parameters::SET, json!({"scope":"sheet","sheet":sheet.id(),"name":"Revision","value":unresolved}));
    let records = s.project().unwrap().repeat_sheet(sheet, 5).unwrap();
    s.set_erc_instances(Some(records)).unwrap();
    s.execute(erc::RUN, &json!({})).unwrap();
    let initial = s.erc_report().unwrap().0.parameters().unwrap().clone();
    let key_f1 = initial.findings.iter().find(|f| f.field.as_deref() == Some("F01")).unwrap().key.clone();
    let key_f3 = initial.findings.iter().find(|f| f.field.as_deref() == Some("F03")).unwrap().key.clone();
    apply(&mut s, waivers::WAIVE, json!({"finding":{"key":key_f1},"reason":"Waived grouped field F01"}));
    apply(&mut s, waivers::WAIVE, json!({"finding":{"key":key_f3},"reason":"Waived grouped field F03"}));

    let project = s.project().unwrap();
    let records = s.erc_channels().unwrap().as_ref();
    let revision = s.revision();
    let scope = erc::finish(Scope::new(project, Some(records), &mut Batch::default()));

    let mut batched_screen = Screen::new(project.erc_waivers());
    let mut batch = Batch::default();
    let mut phase_yields = [0usize; Phase::COUNT];
    let batched_report = {
        let mut future = std::pin::pin!(check(project, revision, &scope, &mut batched_screen, &mut batch));
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Pending => {
                    let phase = CURRENT_PHASE.with(|slot| slot.get());
                    phase_yields[phase as usize] += 1;
                }
                Poll::Ready(report) => break report,
            }
        }
    };
    let (batched_waived, batched_stale) = batched_screen.finish();

    assert!(phase_yields[Phase::ScanFields as usize] > 0, "expected ScanFields yields: {phase_yields:?}");
    assert!(phase_yields[Phase::TypeFingerprint as usize] > 0, "expected TypeFingerprint yields: {phase_yields:?}");
    assert!(phase_yields[Phase::TypeEstimate as usize] > 0, "expected TypeEstimate yields: {phase_yields:?}");
    assert!(phase_yields[Phase::TypeBuild as usize] > 0, "expected TypeBuild yields: {phase_yields:?}");
    assert!(phase_yields[Phase::Placements as usize] > 0, "expected Placements yields: {phase_yields:?}");
    assert!(phase_yields[Phase::FillAppearances as usize] > 0, "expected FillAppearances yields: {phase_yields:?}");
    assert!(phase_yields[Phase::ResolveFrameText as usize] > 0, "expected ResolveFrameText yields: {phase_yields:?}");
    assert!(phase_yields[Phase::References as usize] > 0, "expected References yields: {phase_yields:?}");

    let mut sync_screen = Screen::new(project.erc_waivers());
    let sync_report = erc::finish(check(project, revision, &scope, &mut sync_screen, &mut Batch::default()));
    let (sync_waived, sync_stale) = sync_screen.finish();

    assert_eq!(batched_report, sync_report);
    assert_eq!(batched_report.total_findings, 3 + 65);
    assert_eq!(batched_waived.len(), 2);
    assert!(batched_stale.is_empty());
    assert_eq!(batched_stale, sync_stale);
    assert_eq!(serde_json::to_value(&batched_waived).unwrap(), serde_json::to_value(&sync_waived).unwrap());

    // Active and waived grouped findings share identical 80-occurrence order and addresses.
    let active_group = batched_report.findings.iter().find(|f| f.rule == PARAMETER_TYPE_MISMATCH).unwrap();
    assert_eq!((active_group.values.len(), active_group.appearances.len()), (80, 80));
    assert!(active_group.appearances.iter().all(|at| at.occurrence.is_some()));
    for waived in &batched_waived {
        let waivers::Finding::Parameters(ref finding) = waived.finding else {
            panic!("expected Parameters waived finding");
        };
        assert_eq!((finding.values.len(), finding.appearances.len()), (80, 80));
        assert_eq!(finding.appearances, active_group.appearances);
    }
}

/// Pre-clone detail budgeting retains only a fitting prefix of whole findings with exact totals
/// without materializing doomed long-value detail, while preserving overflow waiver matching and
/// waived-row priority.
#[test]
fn parameter_detail_budget_avoids_materializing_doomed_findings_and_prioritizes_waivers() {
    let long_tail = "a".repeat(500);
    let mut s = scaled_resistors(8, 8, false, |field_index, part_index| format!("val\"\\{field_index}-{part_index}-{long_tail}"));
    let sheet = s.project().unwrap().sheet_target();
    let records = s.project().unwrap().repeat_sheet(sheet, 4).unwrap();
    s.set_erc_instances(Some(records)).unwrap();

    let project = s.project().unwrap();
    let records = s.erc_channels().unwrap().as_ref();
    let revision = s.revision();
    let scope = erc::finish(Scope::new(project, Some(records), &mut Batch::default()));

    // Unbounded baseline: 8 findings, 32 occurrences each, and verify our estimate is conservative.
    let mut full_screen = Screen::new(project.erc_waivers());
    let full = erc::finish(check_with_budget(project, revision, &scope, &mut full_screen, &mut Batch::default(), DEFAULT_DETAIL_BUDGET));
    assert_eq!((full.total_findings, full.findings.len(), full.truncated), (8, 8, false));
    let actual_finding_bytes = serde_json::to_vec(&full.findings[0]).unwrap().len();
    // Measure the exact pre-clone budget consumed by one active finding using binary probe or
    // conservative estimate: use 2.5x actual bytes for active test after checking estimate >= actual.
    let mut one_screen = Screen::new(project.erc_waivers());
    BUILT_TYPE_FINDINGS.with(|count| count.set(0));
    let two_budget = actual_finding_bytes * 2 + 12_000;
    let capped = erc::finish(check_with_budget(project, revision, &scope, &mut one_screen, &mut Batch::default(), two_budget));
    let built_active = BUILT_TYPE_FINDINGS.with(|count| count.get());
    assert_eq!(capped.total_findings, 8);
    assert!(capped.truncated);
    assert!(!capped.findings.is_empty() && capped.findings.len() < 8, "expected strict prefix, got {}", capped.findings.len());
    assert_eq!(capped.findings, full.findings[..capped.findings.len()]);
    assert_eq!(built_active, capped.findings.len(), "doomed overflow findings must not be built");
    let serialized_capped = serde_json::to_vec(&capped.findings).unwrap().len();
    assert!(serialized_capped <= two_budget, "conservative estimate must never exceed budget: {serialized_capped} > {two_budget}");

    // Waive the first finding (F00) and the last overflow finding (F07).
    let key_first = full.findings[0].key.clone();
    let key_last = full.findings[7].key.clone();
    apply(&mut s, waivers::WAIVE, json!({"finding":{"key":key_first},"reason":"Keep first waived finding"}));
    apply(&mut s, waivers::WAIVE, json!({"finding":{"key":key_last},"reason":"Keep overflow waived finding"}));

    let project = s.project().unwrap();
    let records = s.erc_channels().unwrap().as_ref();
    let revision = s.revision();
    let scope = erc::finish(Scope::new(project, Some(records), &mut Batch::default()));

    // Verify full waived baseline to calibrate a budget that holds both waived rows (evicting active).
    let mut waived_full_screen = Screen::new(project.erc_waivers());
    let waived_full =
        erc::finish(check_with_budget(project, revision, &scope, &mut waived_full_screen, &mut Batch::default(), DEFAULT_DETAIL_BUDGET));
    let (waived_full_rows, waived_full_stale) = waived_full_screen.finish();
    assert_eq!((waived_full.total_findings, waived_full_rows.len(), waived_full_stale.len()), (6, 2, 0));
    let actual_waived_bytes = serde_json::to_vec(&waived_full_rows[0]).unwrap().len();

    // Pick a tight budget where F00 (waived) + F01 (active) initially fit, F02..F06 overflow
    // without being built, and F07 (waived overflow) evicts F01 so both waived rows survive.
    let mut prio_budget = actual_waived_bytes * 2;
    while {
        let mut probe_screen = Screen::new(project.erc_waivers());
        let probe = erc::finish(check_with_budget(project, revision, &scope, &mut probe_screen, &mut Batch::default(), prio_budget));
        probe_screen.waived_truncated() || !probe.findings.is_empty()
    } {
        prio_budget += 1_024;
        assert!(prio_budget < actual_waived_bytes * 4, "failed to bracket 2-waived budget");
    }
    BUILT_TYPE_FINDINGS.with(|count| count.set(0));
    let mut prio_screen = Screen::new(project.erc_waivers());
    let prio = erc::finish(check_with_budget(project, revision, &scope, &mut prio_screen, &mut Batch::default(), prio_budget));
    let built_prio = BUILT_TYPE_FINDINGS.with(|count| count.get());
    let prio_waived_truncated = prio_screen.waived_truncated();
    let (prio_waived, prio_stale) = prio_screen.finish();

    assert_eq!(prio.total_findings, 6);
    assert!(prio.truncated);
    assert!(prio.findings.is_empty(), "waived F07 must evict active findings to preserve waived priority");
    assert!(!prio_waived_truncated);
    assert_eq!(prio_waived.len(), 2);
    assert!(prio_stale.is_empty());
    assert_eq!(serde_json::to_value(&prio_waived).unwrap(), serde_json::to_value(&waived_full_rows).unwrap());
    assert!(built_prio <= 3, "only F00, at most one evicted active row, and F07 should be built; got {built_prio}");
    assert!(serde_json::to_vec(&prio_waived).unwrap().len() <= prio_budget);

    // When even waived rows cannot fit in the budget, zero doomed detail is built, waivers still
    // match (no stale waivers, exact active totals), and waived_truncated is flagged.
    BUILT_TYPE_FINDINGS.with(|count| count.set(0));
    let mut tiny_screen = Screen::new(project.erc_waivers());
    let tiny = erc::finish(check_with_budget(project, revision, &scope, &mut tiny_screen, &mut Batch::default(), 1_024));
    let built_tiny = BUILT_TYPE_FINDINGS.with(|count| count.get());
    let tiny_waived_truncated = tiny_screen.waived_truncated();
    let (tiny_waived, tiny_stale) = tiny_screen.finish();

    assert_eq!((tiny.total_findings, tiny.findings.len(), tiny.truncated), (6, 0, true));
    assert!(tiny_waived_truncated);
    assert!(tiny_waived.is_empty());
    assert!(tiny_stale.is_empty());
    assert_eq!(built_tiny, 0, "tiny budget must build zero doomed findings");
}

/// Repeated component cross-references (`${REF:FIELD}`) across nested parameters and multiple
/// sheets build one batched native reference index instead of rescanning `project.components`,
/// yield cooperatively during both index construction and frame text resolution, and match the
/// normal frame renderer identically for unique, missing, and duplicate/ambiguous designators.
#[test]
fn parameter_reference_checks_share_batched_index_and_match_renderer() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let root = s.project().unwrap().sheet_target();

    // Place 160 unique resistors (`R1`..`R160`) plus 2 duplicate resistors both named `RDUP` so
    // index construction crosses multiple 64-item batch boundaries and exercises ambiguity.
    for i in 0..162 {
        apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":(i as i64) * 5_000_000,"y_nm":0}));
    }
    let symbols: Vec<(String, u64)> = s.project().unwrap().symbols().iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    for (index, (symbol, _)) in symbols.iter().enumerate() {
        let reference = if index < 160 {
            format!("R{}", index + 1)
        } else if index == 160 {
            "RDUP".to_owned()
        } else {
            "RDUP2".to_owned()
        };
        let mut metadata = Metadata::default();
        if index == 1 {
            metadata.fields.insert("2b6f0c1e-4a57-4d3e-9a51-0c8e2f7d1a99".into(), Field { name: "Tolerance".into(), value: "1 %".into() });
        }
        let value = if index == 0 { "4k7" } else { "10k" };
        apply(&mut s, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":value,"metadata":metadata}));
    }
    // Native edits refuse creating duplicates directly; model an imported snapshot with two
    // components sharing native designator `RDUP`.
    let mut duplicated = (*s.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut duplicated.components).get_mut(&symbols[161].1).unwrap().reference = "RDUP".to_owned();
    s.open_snapshot(std::sync::Arc::new(duplicated));

    apply(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let sheets = s.project().unwrap().page_order();
    assert_eq!(sheets.len(), 2);
    let second = sheets.iter().copied().find(|&target| target != root).unwrap();

    // Exact nested cross-reference amplification pattern from review F1: 80 copies of `${R1:VALUE}`
    // (880 bytes) referenced three times in multiple standard title-block fields across sheets.
    let repeated_ref = "${R1:VALUE}".repeat(80);
    assert_eq!(repeated_ref.len(), 880);
    apply(&mut s, crate::parameters::SET, json!({"scope":"project","name":"X","value":repeated_ref}));
    let chain = "@sheet.Inner ${R2:Tolerance} ${RDUP:VALUE} ${RMISS:VALUE} ${R1:NO_FIELD} @@project.NotARef";
    apply(&mut s, crate::parameters::SET, json!({"scope":"project","name":"Chain","value":chain}));
    let triple_x = "@project.X @project.X @project.X";
    for name in ["Title", "Company", "DrawnBy", "Revision"] {
        apply(&mut s, crate::parameters::SET, json!({"scope":"sheet","sheet":root.id(),"name":name,"value":triple_x}));
    }
    apply(&mut s, crate::parameters::SET, json!({"scope":"sheet","sheet":root.id(),"name":"Date","value":"@project.Chain"}));
    apply(&mut s, crate::parameters::SET, json!({"scope":"sheet","sheet":second.id(),"name":"Title","value":triple_x}));
    apply(
        &mut s,
        crate::parameters::SET,
        json!({"scope":"sheet","sheet":second.id(),"name":"Inner","value":"${R1:VALUE} ${RDUP:VALUE} ${RMISS:VALUE}"}),
    );
    apply(&mut s, crate::parameters::SET, json!({"scope":"sheet","sheet":second.id(),"name":"Revision","value":"@project.Chain"}));

    let project = s.project().unwrap();
    let revision = s.revision();
    let scope = erc::finish(Scope::new(project, None, &mut Batch::default()));

    crate::parameters::reset_component_ref_visits();
    let mut screen = Screen::new(project.erc_waivers());
    let mut batch = Batch::default();
    let mut phase_yields = [0usize; Phase::COUNT];
    let batched = {
        let mut future = std::pin::pin!(check(project, revision, &scope, &mut screen, &mut batch));
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Pending => {
                    let phase = CURRENT_PHASE.with(|slot| slot.get());
                    phase_yields[phase as usize] += 1;
                }
                Poll::Ready(report) => break report,
            }
        }
    };
    let (scan_visits, index_visits) = crate::parameters::component_ref_visits();

    assert_eq!(scan_visits, 0, "known-sheet ERC resolution must never run linear component scans");
    assert_eq!(index_visits, 162, "shared reference index must visit each component exactly once across all sheets");
    assert!(phase_yields[Phase::ReferenceIndex as usize] >= 2, "expected multiple ReferenceIndex yields: {phase_yields:?}");
    assert!(phase_yields[Phase::ResolveFrameText as usize] >= 20, "expected yields inside ResolveFrameText: {phase_yields:?}");

    // Verify exact parity with the normal frame renderer on every sheet, including unique,
    // missing, and ambiguous (`RDUP`) native designators.
    let mut expected: Vec<(SheetTarget, String, String, Point)> = Vec::new();
    for sheet in sheets {
        let frame = project.for_sheet(sheet).unwrap().frame().unwrap();
        let mut seen = BTreeMap::<String, (String, Point)>::new();
        let mut order = Vec::new();
        for text in &frame.texts {
            for span in &text.unknown {
                let raw = text.text[span.clone()].to_owned();
                if let Entry::Vacant(slot) = seen.entry(raw.clone()) {
                    order.push(raw);
                    slot.insert((text.text.clone(), text.at));
                }
            }
        }
        for raw in order {
            let (shown, at) = seen.remove(&raw).unwrap();
            expected.push((sheet, raw, shown, at));
        }
    }
    let actual: Vec<(SheetTarget, String, String, Point)> = batched
        .findings
        .iter()
        .filter(|finding| finding.rule == UNRESOLVED_REFERENCE)
        .map(|finding| (finding.sheet.unwrap(), finding.reference.clone().unwrap(), finding.text.clone().unwrap(), finding.at.unwrap()))
        .collect();
    assert_eq!(actual, expected, "batched ERC unresolved findings must match normal frame rendering byte-for-byte");

    // Sanity-check exact unresolved sets: unique `${R1:VALUE}`, `${R2:Tolerance}`, and escaped
    // `@@project.NotARef` resolved cleanly, while ambiguous `${RDUP:VALUE}`, missing `${RMISS:VALUE}`,
    // missing field `${R1:NO_FIELD}`, and root's undefined `@sheet.Inner` stayed unresolved.
    let root_refs: Vec<&str> = actual.iter().filter(|(sheet, ..)| *sheet == root).map(|(_, reference, ..)| reference.as_str()).collect();
    let second_refs: Vec<&str> = actual.iter().filter(|(sheet, ..)| *sheet == second).map(|(_, reference, ..)| reference.as_str()).collect();
    assert_eq!(root_refs, ["@sheet.Inner", "${RDUP:VALUE}", "${RMISS:VALUE}", "${R1:NO_FIELD}"]);
    assert_eq!(second_refs, ["${RDUP:VALUE}", "${RMISS:VALUE}", "${R1:NO_FIELD}"]);
    let second_dup = actual.iter().find(|(sheet, reference, ..)| *sheet == second && reference == "${RDUP:VALUE}").unwrap();
    assert!(
        second_dup.2.contains("4k7 ${RDUP:VALUE}") && second_dup.2.contains("1 %"),
        "nested @sheet.Inner and unique ${{R1:VALUE}} / ${{R2:Tolerance}} must expand identically to renderer: {second_dup:?}"
    );
}
