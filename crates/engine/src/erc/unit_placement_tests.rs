use super::*;
use crate::{PLACE_SYMBOL, PLACE_UNIT, SET_SYMBOL_FIELDS, Session, SessionScope, erc, erc::finish};
use serde_json::{Value, json};
use std::{
    future::Future,
    sync::Arc,
    task::{Context, Poll, Waker},
};

/// The two-unit amplifier: unit a draws pins 1 (output), 2 (input), unit b draws pins 5
/// (input), 6 (output), and both draw the shared supply pins 3 and 4. `retype` changes the
/// electrical type of named terminals before the library is loaded.
fn amplifier(retype: &[(&str, &str)]) -> Session {
    let mut symbol: Value = serde_json::from_str(include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json")).unwrap();
    for terminal in symbol["terminals"].as_array_mut().unwrap() {
        if let Some((_, kind)) = retype.iter().find(|(id, _)| terminal["id"] == *id) {
            terminal["electrical_type"] = json!(kind);
        }
    }
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"erc-unit-placement","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":symbol.to_string(),
        }}),
    )
    .unwrap();
    s
}

/// Place a new amplifier part showing `unit`, and return its component id.
fn place_part(s: &mut Session, unit: &str, x_nm: i64) -> String {
    let definition = s.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    s.apply(
        PLACE_SYMBOL,
        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"unit":unit,"x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.project().unwrap().symbols().last().unwrap().component_id()
}

/// Give every symbol of the part one reference through the shared field command.
fn set_reference(s: &mut Session, part: &str, reference: &str) {
    let symbol = s.project().unwrap().symbols().iter().find(|symbol| symbol.component_id() == part).unwrap().id();
    let value = s.project().unwrap().components().find(|component| component.id() == part).unwrap().value();
    let params = json!({"symbol":symbol,"reference":reference,"value":value,"expected_revision":s.revision()});
    s.apply(SET_SYMBOL_FIELDS, &params).unwrap();
}

/// Model a legacy snapshot with a duplicate reference that the edit command would reject.
fn load_legacy_reference(s: &mut Session, part: &str, reference: &str) {
    let mut snapshot = s.project().unwrap().clone();
    let ordinal = snapshot.components().find(|component| component.id() == part).unwrap().ordinal;
    Arc::make_mut(&mut snapshot.components).get_mut(&ordinal).unwrap().reference = reference.to_owned();
    s.open_snapshot(Arc::new(snapshot));
}

fn findings(s: &Session) -> Report {
    erc::run(s.project().unwrap(), s.revision()).unit_placement().unwrap().clone()
}

#[test]
fn repeated_channels_do_not_share_units_even_when_designators_collide() {
    let mut s = amplifier(&[]);
    let part = place_part(&mut s, "a", 0);
    set_reference(&mut s, &part, "U1");
    let project = s.project().unwrap();
    let mut records = project.repeat_sheet(project.sheet_target(), 3).unwrap();
    records.component_instances[1].reference = "U1".into();
    let third = records.component_instances[2].reference.clone();
    s.set_erc_instances(Some(records)).unwrap();
    s.execute(erc::RUN, &json!({})).unwrap();
    let (report, _) = s.erc_report().unwrap();
    assert_eq!(report.reference_designators().unwrap().total_findings, 1);
    assert_eq!(report.multi_unit_consistency().unwrap().total_findings, 0);
    let placement = report.unit_placement().unwrap();
    assert_eq!(placement.total_findings, 3);
    assert_eq!(placement.total_errors, 0);
    assert_eq!(placement.findings.iter().filter(|f| f.reference == "U1").count(), 2);
    assert_eq!(placement.findings.iter().filter(|f| f.reference == third).count(), 1);
    let mut occurrences = BTreeSet::new();
    for finding in &placement.findings {
        assert_eq!(finding.unit, "b");
        assert_eq!(finding.rule, UNPLACED_UNIT);
        assert_eq!(finding.appearances.len(), 1);
        assert_eq!(finding.appearances[0].part, finding.parts[0]);
        assert!(occurrences.insert(finding.appearances[0].occurrence.unwrap()));
    }
}

/// Two parts sharing reference U1 that both place unit a give one duplicate-unit error naming
/// both parts and both drawings, and the never-placed unit b, whose pin 5 is an input, gives one
/// unplaced-unit warning naming that pin. The run is read-only and repeatable.
#[test]
fn duplicate_unit_and_unplaced_input_unit_are_reported() {
    let mut s = amplifier(&[]);
    let first = place_part(&mut s, "a", 0);
    let second = place_part(&mut s, "a", 50_800_000);
    set_reference(&mut s, &first, "U1");
    set_reference(&mut s, &second, "U2");
    load_legacy_reference(&mut s, &second, "U1");

    let revision = s.revision();
    let inspected = s.inspect();
    let ran = s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(ran["status"], "current");
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect(), inspected, "running ERC is read-only");
    assert_eq!(serde_json::to_vec(&ran).unwrap(), serde_json::to_vec(&s.execute(erc::RUN, &json!({})).unwrap()).unwrap());

    let (report, _) = s.erc_report().unwrap();
    let run = report.rules.iter().find(|run| run.rule == erc::UNIT_PLACEMENT.id).unwrap();
    assert_eq!(run.total_findings, 2);
    assert_eq!(run.result.total_errors(), 1);
    let placement = report.unit_placement().unwrap();
    assert_eq!(placement.total_findings, 2);
    assert_eq!(placement.total_errors, 1);
    assert!(!placement.truncated);

    let duplicate = &placement.findings[0];
    assert_eq!(duplicate.rule, DUPLICATE_UNIT);
    assert_eq!(duplicate.severity, "error");
    assert_eq!(duplicate.reference, "U1");
    assert_eq!(duplicate.parts, [first.clone(), second.clone()]);
    assert_eq!(duplicate.unit, "a");
    assert_eq!(duplicate.key, format!("duplicate_unit/{first},{second}/a"));
    assert!(duplicate.pins.is_empty());
    assert_eq!(duplicate.appearances.iter().map(|at| at.part.clone()).collect::<Vec<_>>(), [first.clone(), second.clone()]);

    let unplaced = &placement.findings[1];
    assert_eq!(unplaced.rule, UNPLACED_UNIT);
    assert_eq!(unplaced.severity, "warning");
    assert_eq!(unplaced.reference, "U1");
    assert_eq!(unplaced.parts, [first.clone(), second.clone()]);
    assert_eq!(unplaced.unit, "b");
    assert_eq!(unplaced.pins, ["5"]);
    assert_eq!(unplaced.key, format!("unplaced_unit/{first},{second}/b"));
    assert_eq!(unplaced.appearances.len(), 2);

    let reply = ran["erc_report"]["rules"].as_array().unwrap().iter().find(|rule| rule["rule"] == erc::UNIT_PLACEMENT.id).unwrap();
    let reply = &reply["result"]["unit_placement"]["findings"];
    assert_eq!(reply[0]["rule"], DUPLICATE_UNIT);
    assert_eq!(reply[1]["pins"], json!(["5"]));
    assert!(reply[0].get("pins").is_none(), "an empty pin list is omitted");
}

/// One annotated part U1 that draws unit a twice and never draws unit b, whose pin 5 is an
/// input, gives exactly one finding each: a duplicate-unit error naming the part and both
/// drawings, and an unplaced-unit warning that locates the part through its placed drawings.
#[test]
fn unit_a_placed_twice_and_unit_b_unplaced_give_one_finding_each() {
    let mut s = amplifier(&[]);
    let part = place_part(&mut s, "a", 0);
    set_reference(&mut s, &part, "U1");

    // Model a second drawing of the same unit of the same part directly in the snapshot.
    let mut project = s.project().unwrap().clone();
    let sheet = Arc::make_mut(&mut project.sheets).iter_mut().next().unwrap();
    let symbols = Arc::make_mut(&mut sheet.symbols);
    assert_eq!(symbols.len(), 1);
    let mut extra = symbols[0].clone();
    extra.ordinal = 99;
    extra.position.x_nm = 50_800_000;
    symbols.push(extra);
    let mut drawings = sheet.symbols.iter().map(|symbol| symbol.id()).collect::<Vec<_>>();
    drawings.sort();
    assert_eq!(drawings.len(), 2);
    assert_ne!(drawings[0], drawings[1]);

    let report = erc::run(&project, s.revision());
    let run = report.rules.iter().find(|run| run.rule == erc::UNIT_PLACEMENT.id).unwrap();
    assert_eq!(run.total_findings, 2);
    assert_eq!(run.result.total_errors(), 1);
    let placement = report.unit_placement().unwrap();
    assert_eq!(placement.total_findings, 2, "{placement:?}");
    assert_eq!(placement.total_errors, 1, "only duplicate_unit counts as an error: {placement:?}");
    assert!(!placement.truncated);
    let [duplicate, unplaced] = placement.findings.as_slice() else { panic!("one finding each expected: {placement:?}") };

    assert_eq!((duplicate.rule, duplicate.severity), (DUPLICATE_UNIT, "error"));
    assert_eq!(duplicate.reference, "U1");
    assert_eq!(duplicate.parts, std::slice::from_ref(&part));
    assert_eq!(duplicate.unit, "a");
    assert_eq!(duplicate.key, format!("duplicate_unit/{part}/a"));
    assert!(duplicate.pins.is_empty());
    let mut shown = duplicate.appearances.iter().map(|at| at.symbol.clone()).collect::<Vec<_>>();
    shown.sort();
    assert_eq!(shown, drawings, "the error lists both drawings of unit a");
    assert!(duplicate.appearances.iter().all(|at| at.part == part && at.unit == "a"));

    assert_eq!((unplaced.rule, unplaced.severity), (UNPLACED_UNIT, "warning"));
    assert_eq!(unplaced.reference, "U1");
    assert_eq!(unplaced.parts, std::slice::from_ref(&part));
    assert_eq!(unplaced.unit, "b");
    assert_eq!(unplaced.pins, ["5"]);
    assert_eq!(unplaced.key, format!("unplaced_unit/{part}/b"));
    assert_eq!(unplaced.appearances.len(), 2, "the warning locates the part through its placed drawings");
    assert!(unplaced.appearances.iter().all(|at| at.part == part));
}

/// Placing every unit of a part, or the missing unit through the shared Place Unit command,
/// clears the findings; distinct references that each place unit a are not duplicates.
#[test]
fn fully_placed_parts_and_distinct_references_report_nothing() {
    let mut s = amplifier(&[]);
    let first = place_part(&mut s, "a", 0);
    set_reference(&mut s, &first, "U1");
    assert_eq!(findings(&s).total_findings, 1, "unit b is unplaced");
    s.apply(PLACE_UNIT, &json!({"component":first,"unit":"b","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    assert_eq!(findings(&s).total_findings, 0);

    let second = place_part(&mut s, "a", 101_600_000);
    set_reference(&mut s, &second, "U2");
    s.apply(PLACE_UNIT, &json!({"component":second,"unit":"b","x_nm":152_400_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let report = findings(&s);
    assert_eq!(report.total_findings, 0, "{report:?}");
}

/// One annotated part U1 that draws unit a twice and leaves an output-only unit b unplaced
/// still gives exactly one finding of each kind: a duplicate-unit error and an unplaced-unit
/// warning with `pins` omitted from JSON.
#[test]
fn duplicate_unit_a_and_output_only_unplaced_unit_b_give_one_finding_each() {
    let mut s = amplifier(&[("5", "output")]);
    let part = place_part(&mut s, "a", 0);
    set_reference(&mut s, &part, "U1");

    let mut project = s.project().unwrap().clone();
    let sheet = Arc::make_mut(&mut project.sheets).iter_mut().next().unwrap();
    let symbols = Arc::make_mut(&mut sheet.symbols);
    assert_eq!(symbols.len(), 1);
    let mut extra = symbols[0].clone();
    extra.ordinal = 99;
    extra.position.x_nm = 50_800_000;
    symbols.push(extra);

    let report = erc::run(&project, s.revision());
    let run = report.rules.iter().find(|run| run.rule == erc::UNIT_PLACEMENT.id).unwrap();
    assert_eq!(run.total_findings, 2);
    assert_eq!(run.result.total_errors(), 1);
    let placement = report.unit_placement().unwrap();
    assert_eq!(placement.total_findings, 2, "{placement:?}");
    assert_eq!(placement.total_errors, 1, "{placement:?}");
    assert!(!placement.truncated);
    let [duplicate, unplaced] = placement.findings.as_slice() else { panic!("one finding each expected: {placement:?}") };

    assert_eq!((duplicate.rule, duplicate.severity), (DUPLICATE_UNIT, "error"));
    assert_eq!(duplicate.reference, "U1");
    assert_eq!(duplicate.parts, std::slice::from_ref(&part));
    assert_eq!(duplicate.unit, "a");
    assert_eq!(duplicate.appearances.len(), 2);

    assert_eq!((unplaced.rule, unplaced.severity), (UNPLACED_UNIT, "warning"));
    assert_eq!(unplaced.reference, "U1");
    assert_eq!(unplaced.parts, std::slice::from_ref(&part));
    assert_eq!(unplaced.unit, "b");
    assert!(unplaced.pins.is_empty(), "output-only unit b has no input or bidirectional pins");
    assert_eq!(unplaced.key, format!("unplaced_unit/{part}/b"));
    assert_eq!(unplaced.appearances.len(), 2);
    let json = serde_json::to_value(unplaced).unwrap();
    assert!(json.get("pins").is_none(), "an empty pin list is omitted from serialized JSON");
}

/// Every missing declared unit of a placed multi-unit group produces one unplaced-unit warning
/// regardless of pin electrical types. Optional `pins` detail lists only the unit's own input and
/// bidirectional pins not already drawn on a placed unit (shared pins never appear in `pins`).
#[test]
fn unplaced_unit_is_reported_for_all_pin_types_with_optional_input_pin_detail() {
    for (kind, expected_pins) in [
        ("power_in", &[][..]),
        ("power_out", &[][..]),
        ("passive", &[][..]),
        ("output", &[][..]),
        ("unspecified", &[][..]),
        ("tri_state", &[][..]),
        ("open_collector", &[][..]),
        ("open_emitter", &[][..]),
        ("no_connect", &[][..]),
        ("bidirectional", &["5"][..]),
        ("input", &["5"][..]),
    ] {
        let mut s = amplifier(&[("5", kind)]);
        let part = place_part(&mut s, "a", 0);
        set_reference(&mut s, &part, "U1");
        let report = findings(&s);
        assert_eq!(report.total_findings, 1, "pin 5 as {kind}");
        assert_eq!(report.total_errors, 0, "pin 5 as {kind}");
        let finding = &report.findings[0];
        assert_eq!((finding.rule, finding.severity), (UNPLACED_UNIT, "warning"), "pin 5 as {kind}");
        assert_eq!(finding.unit, "b", "pin 5 as {kind}");
        assert_eq!(finding.pins, expected_pins, "pin 5 as {kind}");
        assert_eq!(finding.appearances.len(), 1, "pin 5 as {kind}");
        let json = serde_json::to_value(finding).unwrap();
        if expected_pins.is_empty() {
            assert!(json.get("pins").is_none(), "empty pins omitted for {kind}");
        } else {
            assert_eq!(json["pins"], json!(expected_pins), "pin detail present for {kind}");
        }
    }
    // Unit a left unplaced while b is placed: a's own input pin 2 is named, the shared
    // supply pins 3 and 4 (drawn on b) are not, even when they are typed as inputs.
    let mut s = amplifier(&[("3", "input"), ("4", "bidirectional")]);
    let part = place_part(&mut s, "b", 0);
    set_reference(&mut s, &part, "U1");
    let report = findings(&s);
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.findings[0].unit, "a");
    assert_eq!(report.findings[0].pins, ["2"]);
}

/// Unannotated parts (including whitespace-only references) are checked one by one: two U?
/// parts that each place unit a are not a duplicate, and each reports its own unplaced unit b.
/// One part placing the same unit twice IS a duplicate naming both drawings and one part ID.
/// Groups with no placed drawings are skipped.
#[test]
fn unannotated_parts_are_checked_alone() {
    let mut s = amplifier(&[]);
    let first = place_part(&mut s, "a", 0);
    let second = place_part(&mut s, "a", 50_800_000);
    set_reference(&mut s, &first, "U?");
    load_legacy_reference(&mut s, &second, "U?");
    let report = findings(&s);
    assert_eq!(report.total_findings, 2);
    assert!(report.findings.iter().all(|finding| finding.rule == UNPLACED_UNIT && finding.reference == "U?"));
    assert_eq!(report.findings[0].parts, std::slice::from_ref(&first));
    assert_eq!(report.findings[1].parts, std::slice::from_ref(&second));
    assert_eq!(report.findings[0].key, format!("unplaced_unit/{first}/b"));

    // Whitespace-only reference is also unannotated; same component placing unit a twice
    // produces one duplicate_unit error with a single part id and two appearances.
    let mut dup_same = s.project().unwrap().clone();
    let sheet = Arc::make_mut(&mut dup_same.sheets).iter_mut().next().unwrap();
    let symbols = Arc::make_mut(&mut sheet.symbols);
    symbols.truncate(1);
    let mut extra = symbols[0].clone();
    extra.ordinal = 99;
    extra.position.x_nm = 25_400_000;
    symbols.push(extra);
    let components = Arc::make_mut(&mut dup_same.components);
    components.retain(|&ord, _| ord == symbols[0].component);
    components.values_mut().next().unwrap().reference = "   ".to_owned();
    let same_report = erc::run(&dup_same, s.revision()).unit_placement().unwrap().clone();
    assert_eq!(same_report.total_findings, 2);
    assert_eq!(same_report.findings[0].rule, DUPLICATE_UNIT);
    assert_eq!(same_report.findings[0].parts, std::slice::from_ref(&first));
    assert_eq!(same_report.findings[0].appearances.len(), 2);
    assert_eq!(same_report.findings[1].rule, UNPLACED_UNIT);

    // A multi-unit group with zero placed symbols produces no findings.
    let mut unplaced_group = dup_same;
    Arc::make_mut(&mut Arc::make_mut(&mut unplaced_group.sheets)[0].symbols).clear();
    assert_eq!(erc::run(&unplaced_group, s.revision()).unit_placement().unwrap().total_findings, 0);
}

/// Detailed findings cap at MAX_FINDINGS while totals remain exact and truncated is set.
#[test]
fn unit_placement_report_truncates_at_max_findings_with_exact_total() {
    let mut s = amplifier(&[]);
    place_part(&mut s, "a", 0);
    let mut project = s.project().unwrap().clone();
    let template = project.components().next().unwrap().clone();
    let count = MAX_FINDINGS + 5;
    let sheet = Arc::make_mut(&mut project.sheets).iter_mut().next().unwrap();
    let symbol = sheet.symbols[0].clone();
    let parts = Arc::make_mut(&mut project.components);
    parts.clear();
    let symbols = Arc::make_mut(&mut sheet.symbols);
    symbols.clear();
    for i in 1..=(MAX_FINDINGS as u64) {
        let mut part = template.clone();
        part.ordinal = i;
        part.reference_number = i as usize;
        part.reference = format!("U{i}");
        parts.insert(i, part);
        let mut drawing = symbol.clone();
        drawing.component = i;
        drawing.ordinal = i;
        symbols.push(drawing);
    }
    let at_cap = erc::run(&project, s.revision());
    let at_cap_run = at_cap.rules.iter().find(|run| run.rule == erc::UNIT_PLACEMENT.id).unwrap();
    assert_eq!(at_cap_run.total_findings, MAX_FINDINGS);
    assert_eq!(at_cap_run.result.total_errors(), 0);
    assert!(!at_cap_run.truncated);
    assert_eq!(at_cap.unit_placement().unwrap().findings.len(), MAX_FINDINGS);
    assert!(!at_cap.unit_placement().unwrap().truncated);

    let sheet = Arc::make_mut(&mut project.sheets).iter_mut().next().unwrap();
    let parts = Arc::make_mut(&mut project.components);
    let symbols = Arc::make_mut(&mut sheet.symbols);
    for i in (MAX_FINDINGS as u64 + 1)..=(count as u64) {
        let mut part = template.clone();
        part.ordinal = i;
        part.reference_number = i as usize;
        part.reference = format!("U{i}");
        parts.insert(i, part);
        let mut drawing = symbol.clone();
        drawing.component = i;
        drawing.ordinal = i;
        symbols.push(drawing);
    }
    // Add one duplicate unit on "U99" (lexicographically last, past MAX_FINDINGS) so overflow
    // error counting is also exercised.
    let mut dup_overflow = symbol.clone();
    dup_overflow.component = 99;
    dup_overflow.ordinal = (count as u64) + 100;
    symbols.push(dup_overflow);
    let report = erc::run(&project, s.revision());
    let run = report.rules.iter().find(|run| run.rule == erc::UNIT_PLACEMENT.id).unwrap();
    assert_eq!(run.total_findings, count + 1);
    assert_eq!(run.result.total_errors(), 1, "overflow duplicate_unit still counts as an error while unplaced warnings do not");
    assert!(run.truncated);
    let placement = report.unit_placement().unwrap();
    assert_eq!(placement.total_findings, count + 1);
    assert_eq!(placement.total_errors, 1);
    assert_eq!(placement.findings.len(), MAX_FINDINGS);
    assert!(placement.truncated);

    // Output-only unplaced units also count identically before and after MAX_FINDINGS.
    let mut s_out = amplifier(&[("5", "output")]);
    place_part(&mut s_out, "a", 0);
    let mut out_project = s_out.project().unwrap().clone();
    let out_template = out_project.components().next().unwrap().clone();
    let out_sheet = Arc::make_mut(&mut out_project.sheets).iter_mut().next().unwrap();
    let out_symbol = out_sheet.symbols[0].clone();
    let out_parts = Arc::make_mut(&mut out_project.components);
    out_parts.clear();
    let out_symbols = Arc::make_mut(&mut out_sheet.symbols);
    out_symbols.clear();
    let out_count = MAX_FINDINGS + 3;
    for i in 1..=(out_count as u64) {
        let mut part = out_template.clone();
        part.ordinal = i;
        part.reference_number = i as usize;
        part.reference = format!("U{i}");
        out_parts.insert(i, part);
        let mut drawing = out_symbol.clone();
        drawing.component = i;
        drawing.ordinal = i;
        out_symbols.push(drawing);
    }
    let out_report = erc::run(&out_project, s_out.revision());
    let out_placement = out_report.unit_placement().unwrap();
    assert_eq!(out_placement.total_findings, out_count);
    assert_eq!(out_placement.total_errors, 0);
    assert_eq!(out_placement.findings.len(), MAX_FINDINGS);
    assert!(out_placement.truncated);
    assert!(out_placement.findings.iter().all(|finding| finding.rule == UNPLACED_UNIT && finding.pins.is_empty()));
}

/// Batched compute yields across unit placement work, honours cancellation without mutating the
/// session, matches synchronous `erc::run` byte-for-byte, and runs in read-only sessions.
#[test]
fn unit_placement_batched_compute_yields_and_works_in_read_only_sessions() {
    let mut s = amplifier(&[]);
    place_part(&mut s, "a", 0);
    let mut project = s.project().unwrap().clone();
    let template = project.components().next().unwrap().clone();
    let sheet = Arc::make_mut(&mut project.sheets).iter_mut().next().unwrap();
    let symbol = sheet.symbols[0].clone();
    let parts = Arc::make_mut(&mut project.components);
    parts.clear();
    let symbols = Arc::make_mut(&mut sheet.symbols);
    symbols.clear();
    for i in 1..=96u64 {
        let mut part = template.clone();
        part.ordinal = i;
        part.reference_number = i as usize;
        part.reference = format!("U{i}");
        parts.insert(i, part);
        let mut drawing = symbol.clone();
        drawing.component = i;
        drawing.ordinal = i;
        symbols.push(drawing);
    }
    let mut ro = Session::with_scope(SessionScope::ReadOnly);
    ro.open_snapshot(Arc::new(project));
    let snapshot = ro.snapshot().unwrap();
    let revision = ro.revision();

    // Poll once and drop: cancellation leaves the read-only session untouched.
    let cancelled = ro.prepare_erc(&json!({})).unwrap();
    {
        let mut future = std::pin::pin!(cancelled.compute());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(future.as_mut().poll(&mut cx), Poll::Pending), "batched ERC must yield");
    }
    assert!(ro.erc_report().is_none());
    assert!(Arc::ptr_eq(&snapshot, &ro.snapshot().unwrap()));

    // Complete through batched compute and verify exact parity with synchronous `erc::run`.
    let input = ro.prepare_erc(&json!({})).unwrap();
    let prepared = finish(input.compute());
    let sync = erc::run(&snapshot, revision);
    assert_eq!(serde_json::to_vec(&prepared.report).unwrap(), serde_json::to_vec(&sync).unwrap());
    assert_eq!(prepared.reply()["erc_report"], serde_json::to_value(&sync).unwrap());
    assert!(prepared.publish(&mut ro));
    assert_eq!(ro.erc_report().unwrap().0.unit_placement().unwrap().total_findings, 96);
    assert!(Arc::ptr_eq(&snapshot, &ro.snapshot().unwrap()));
    assert_eq!(ro.revision(), revision);
}

/// Scale regression: 10,000 multi-unit parts (each placing unit a and missing unit b) evaluate
/// linearly in resumable cooperative batches with exact overflow counting, capped retained detail,
/// and mid-run cancellation without mutating the session.
#[test]
fn unit_placement_scales_linearly_at_ten_thousand_parts() {
    let mut s = amplifier(&[]);
    place_part(&mut s, "a", 0);
    let mut project = s.project().unwrap().clone();
    let template = project.components().next().unwrap().clone();
    let sheet = Arc::make_mut(&mut project.sheets).iter_mut().next().unwrap();
    let symbol = sheet.symbols[0].clone();
    let parts = Arc::make_mut(&mut project.components);
    parts.clear();
    let symbols = Arc::make_mut(&mut sheet.symbols);
    symbols.clear();
    let count = 10_000usize;
    for i in 1..=(count as u64) {
        let mut part = template.clone();
        part.ordinal = i;
        part.reference_number = i as usize;
        part.reference = format!("U{i}");
        parts.insert(i, part);
        let mut drawing = symbol.clone();
        drawing.component = i;
        drawing.ordinal = i;
        symbols.push(drawing);
    }
    let mut cx = Context::from_waker(Waker::noop());
    let (report, polls) = {
        let mut batch = Batch::default();
        let scope = Scope::default();
        let mut future = std::pin::pin!(check(&project, s.revision(), &scope, &mut batch));
        let mut polls = 0usize;
        let report = loop {
            polls += 1;
            if let Poll::Ready(report) = future.as_mut().poll(&mut cx) {
                break report;
            }
        };
        (report, polls)
    };
    assert!(polls >= 1_000, "expected cooperative batching across 10,000 parts, got {polls} polls");
    assert_eq!(report.total_findings, count);
    assert_eq!(report.findings.len(), MAX_FINDINGS);
    assert!(report.truncated);

    // Mid-run cancellation on the 10,000-part snapshot leaves a read-only session untouched.
    let mut ro = Session::with_scope(SessionScope::ReadOnly);
    ro.open_snapshot(Arc::new(project));
    let snapshot = ro.snapshot().unwrap();
    {
        let mut fut = std::pin::pin!(ro.prepare_erc(&json!({})).unwrap().compute());
        for step in 0..10 {
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending), "scaled ERC must yield at poll {step}");
        }
    }
    assert!(ro.erc_report().is_none());
    assert!(Arc::ptr_eq(&snapshot, &ro.snapshot().unwrap()));
}
