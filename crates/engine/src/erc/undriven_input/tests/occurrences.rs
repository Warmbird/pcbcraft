//! Findings name the sheet occurrence of every listed drawing, so repeated uses of one sheet
//! are told apart.

use super::*;
use crate::{SheetTarget, instances::Instances};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Place a one-pin input on `sheet` with a net label of `style` named `name` on its terminal.
fn labelled_input(session: &mut Session, sheet: SheetTarget, x_nm: i64, name: &str, style: &str) {
    let definition = session.libraries().latest_symbol(TEST_LIBRARY, "pin-input").unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    apply(
        session,
        PLACE_SYMBOL,
        json!({
            "sheet": sheet.id(),
            "library": TEST_LIBRARY,
            "definition": "pin-input",
            "definition_revision": definition.revision(),
            "definition_digest": digest,
            "x_nm": x_nm,
            "y_nm": 0,
        }),
    );
    let view = session.project().unwrap().for_sheet(sheet).unwrap();
    let pin = view.symbols().last().unwrap().terminals()[0];
    let at = view.terminal_position(pin).unwrap();
    apply(session, crate::net_labels::ADD, json!({"sheet": sheet.id(), "name": name, "style": style, "x_nm": at.x_nm, "y_nm": at.y_nm}));
}

/// The source occurrence of a repeated root, the other use's occurrence ID, and that use's
/// instance of the sheet's only part.
fn repeated_use(project: &Project, records: &Instances, root: SheetTarget) -> (Uuid, Uuid, String, String) {
    let source = project.sheet_occurrence(root).unwrap().id;
    let repeated = records.sheet_occurrences.iter().find(|record| record.id != source).unwrap();
    let part = records.component_instances.iter().find(|part| part.circuit_use == repeated.circuit_use).unwrap();
    (source, repeated.id, format!("component-{}", part.id), part.reference.clone())
}

/// Two uses of one channel sheet with an undriven local input: each use's net is reported
/// exactly once, naming only that use's occurrence path and component instance.
#[test]
fn repeated_channel_reports_an_undriven_input_once_per_occurrence_with_its_path() {
    let mut session = session_with_pin_library();
    let root = session.project().unwrap().sheet_target();
    labelled_input(&mut session, root, 0, "SIG", "local");
    let (project, revision) = (session.project().unwrap(), session.revision());
    let native = check(project, revision);
    assert_eq!(native.total_findings, 1);
    let records = project.repeat_sheet(root, 2).unwrap();
    let (source, repeated, instance, reference) = repeated_use(project, &records, root);

    let report = check_instances(project, &records, revision).unwrap();
    assert_eq!((report.total_findings, report.findings.len(), report.truncated), (2, 2, false));
    let [original, copy] = [&report.findings[0], &report.findings[1]];
    assert_eq!(original.key, native.findings[0].key);
    assert_ne!(original.key, copy.key);
    let drawn = &native.findings[0].receivers[0];
    assert_ne!(reference, drawn.reference);
    for (finding, part, designator, occurrence) in
        [(original, drawn.target.part.clone(), drawn.reference.clone(), source), (copy, instance, reference, repeated)]
    {
        assert_eq!(finding.net_names, ["SIG"]);
        assert_eq!((finding.total_receivers, finding.receivers.len()), (1, 1));
        let receiver = &finding.receivers[0];
        assert_eq!((&receiver.target.part, receiver.target.terminal.as_str(), &receiver.reference), (&part, "1", &designator));
        assert_eq!(receiver.appearances.len(), 1);
        let appearance = &receiver.appearances[0];
        assert_eq!((appearance.sheet, &appearance.symbol, appearance.at), (root, &drawn.appearances[0].symbol, drawn.appearances[0].at));
        assert_eq!(appearance.occurrence, [occurrence]);
    }
    let value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["findings"][1]["receivers"][0]["appearances"][0]["occurrence"], json!([repeated]));

    // Checking reads the records and drawing only; it is repeatable and leaves the native run as it was.
    let again = check_instances(project, &records, revision).unwrap();
    assert_eq!(serde_json::to_vec(&again).unwrap(), serde_json::to_vec(&report).unwrap());
    assert_eq!(serde_json::to_vec(&check(project, revision)).unwrap(), serde_json::to_vec(&native).unwrap());
    assert_eq!(project.sheet_instances().sheet_occurrences.len(), 1);
}

/// A naming scheme changes the displayed net and part, not the identity of the affected use.
#[test]
fn renamed_channels_report_the_resolved_net_and_designator() {
    use crate::instances::{ChannelLabel, ChannelNaming, DesignatorScheme};

    let mut session = session_with_pin_library();
    let root = session.project().unwrap().sheet_target();
    labelled_input(&mut session, root, 0, "SIG", "local");
    let (project, revision) = (session.project().unwrap(), session.revision());
    let records = project.repeat_sheet(root, 2).unwrap();
    let before = check_instances(project, &records, revision).unwrap();
    let naming = ChannelNaming { designators: DesignatorScheme::Suffix, label: ChannelLabel::Alpha, separator: "_".into() };
    let named = project.rename_channels(&records, Some(naming)).unwrap().records;
    let after = check_instances(project, &named, revision).unwrap();
    let copy = &after.findings[1];
    assert_eq!(copy.key, before.findings[1].key);
    assert_eq!(copy.net_name, "SIG_B");
    assert_eq!(copy.net_names, ["SIG_B"]);
    assert_eq!(copy.receivers[0].reference, "TP1_B");
    assert_eq!(copy.receivers[0].appearances[0].occurrence, before.findings[1].receivers[0].appearances[0].occurrence);
}

/// Netlist export groups dangling stubs with bare terminals. Only the wired input qualifies.
#[test]
fn repeated_wired_stubs_still_count_but_bare_inputs_do_not() {
    let mut session = session_with_pin_library();
    let root = session.project().unwrap().sheet_target();
    let wired = place_pin(&mut session, ElectricalType::Input, 0, 0);
    place_pin(&mut session, ElectricalType::Input, 25_400_000, 0);
    let stub = json!({"from": {"symbol": wired, "terminal": "1"}, "to": {"x_nm": 5_080_000, "y_nm": 0}, "bends": []});
    apply(&mut session, DRAW_WIRE, stub);
    let (project, revision) = (session.project().unwrap(), session.revision());
    let records = project.repeat_sheet(root, 2).unwrap();
    let report = check_instances(project, &records, revision).unwrap();
    assert_eq!(report.total_findings, 2);
    assert_eq!(report.findings[0].key, check(project, revision).findings[0].key);
    assert_ne!(report.findings[0].key, report.findings[1].key);
    let paths: BTreeSet<_> = report.findings.iter().map(|finding| finding.receivers[0].appearances[0].occurrence.clone()).collect();
    assert_eq!(paths, records.sheet_occurrences.iter().map(|record| vec![record.id]).collect::<BTreeSet<_>>());
}

/// A global label joins every use into one net: one finding lists each use's receiver.
#[test]
fn shared_global_input_is_one_finding_listing_every_occurrence() {
    let mut session = session_with_pin_library();
    let root = session.project().unwrap().sheet_target();
    labelled_input(&mut session, root, 0, "EN", "global");
    let (project, revision) = (session.project().unwrap(), session.revision());
    let native = check(project, revision);
    let records = project.repeat_sheet(root, 2).unwrap();
    let (source, repeated, instance, _) = repeated_use(project, &records, root);

    let report = check_instances(project, &records, revision).unwrap();
    assert_eq!(report.total_findings, 1);
    let finding = &report.findings[0];
    assert_eq!(finding.key, native.findings[0].key);
    assert_eq!(finding.net_names, ["EN"]);
    assert_eq!(finding.total_receivers, 2);
    assert_eq!(finding.receivers[0].target.part, native.findings[0].receivers[0].target.part);
    assert_eq!(finding.receivers[1].target.part, instance);
    let paths: Vec<_> = finding.receivers.iter().map(|pin| pin.appearances[0].occurrence.clone()).collect();
    assert_eq!(paths, [vec![source], vec![repeated]]);
}

/// Driver contention on a channel's local net is reported once per use, each with its own path.
#[test]
fn repeated_channel_reports_driver_contention_per_occurrence() {
    let mut session = session_with_pin_library();
    let root = session.project().unwrap().sheet_target();
    let a = place_pin(&mut session, ElectricalType::Output, 0, 0);
    let b = place_pin(&mut session, ElectricalType::Output, 25_400_000, 0);
    connect(&mut session, &a, "1", &b, "1");
    let (project, revision) = (session.project().unwrap(), session.revision());
    assert_eq!(erc::multiply_driven::check(project, revision).total_findings, 1);
    let records = project.repeat_sheet(root, 3).unwrap();

    let report = erc::multiply_driven::check_instances(project, &records, revision).unwrap();
    assert_eq!((report.total_findings, report.total_errors, report.findings.len()), (3, 3, 3));
    let mut paths = BTreeSet::new();
    for finding in &report.findings {
        assert_eq!(finding.total_drivers, 2);
        let used: BTreeSet<_> = finding.drivers.iter().flat_map(|pin| &pin.appearances).map(|at| at.occurrence.clone()).collect();
        assert_eq!(used.len(), 1, "a local net stays inside one use");
        paths.extend(used);
    }
    assert_eq!(paths, records.sheet_occurrences.iter().map(|record| vec![record.id]).collect::<BTreeSet<_>>());
    let keys: BTreeSet<_> = report.findings.iter().map(|finding| finding.key.as_str()).collect();
    assert_eq!(keys.len(), 3);
}

/// A drawing on a child sheet names its root-first path; the native model gives the native report.
#[test]
fn nested_sheet_findings_name_the_root_first_occurrence_path() {
    let mut session = session_with_pin_library();
    let root = session.project().unwrap().sheet_target();
    apply(&mut session, CREATE_CHILD, json!({"sheet": root.id(), "name": "Channel", "x_nm": 38_100_000, "y_nm": 0}));
    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    labelled_input(&mut session, child, 0, "SIG", "local");
    let (project, revision) = (session.project().unwrap(), session.revision());
    let path = vec![project.sheet_occurrence(root).unwrap().id, project.sheet_occurrence(child).unwrap().id];

    let report = check(project, revision);
    assert_eq!(report.total_findings, 1);
    let appearances = &report.findings[0].receivers[0].appearances;
    assert_eq!(appearances.len(), 1);
    assert_eq!((appearances[0].sheet, &appearances[0].occurrence), (child, &path));
    assert_eq!(project.sheet_instances().occurrence_paths()[&path[1]], path);

    let same = check_instances(project, &project.sheet_instances(), revision).unwrap();
    assert_eq!(serde_json::to_vec(&same).unwrap(), serde_json::to_vec(&report).unwrap());
    let contention = erc::multiply_driven::check_instances(project, &project.sheet_instances(), revision).unwrap();
    let native = erc::multiply_driven::check(project, revision);
    assert_eq!(serde_json::to_vec(&contention).unwrap(), serde_json::to_vec(&native).unwrap());

    // Renaming the child sheet and saving/reopening preserves the occurrence path and key.
    apply(&mut session, crate::sheets::RENAME_SHEET, json!({"sheet": child.id(), "name": "ChannelA"}));
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = crate::persistence::decode_documents(&docs).unwrap();
    let after = check(&reopened, session.revision());
    assert_eq!(after.total_findings, 1);
    assert_eq!(after.findings[0].key, report.findings[0].key);
    assert_eq!(after.findings[0].receivers[0].appearances[0].occurrence, path);
}

/// Records that no longer match the drawing are refused rather than resolved by guesswork.
#[test]
fn mismatched_instance_records_are_refused() {
    let mut session = session_with_pin_library();
    let root = session.project().unwrap().sheet_target();
    labelled_input(&mut session, root, 0, "SIG", "local");
    let (project, revision) = (session.project().unwrap(), session.revision());
    let records = project.repeat_sheet(root, 2).unwrap();
    let mut missing = records.clone();
    missing.component_instances.pop();
    assert!(check_instances(project, &missing, revision).is_err());
    assert!(erc::multiply_driven::check_instances(project, &missing, revision).is_err());

    labelled_input(&mut session, root, 25_400_000, "SIG", "local");
    let stale = session.project().unwrap();
    assert!(check_instances(stale, &records, session.revision()).is_err());
}
