use std::sync::Arc;

use super::*;
use crate::{
    PLACE_RESISTOR, SET_SYMBOL_FIELDS,
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
    sheets::CREATE_SHEET,
};

/// Create an independent sheet through the shared command.
fn sheet(session: &mut Session, name: &str) -> Uuid {
    session.apply(CREATE_SHEET, &json!({"name":name,"expected_revision":session.revision()})).unwrap();
    session.project().unwrap().sheets().last().unwrap().target.id()
}

/// Author the addressed sheet's ranges, never mutating the fixture behind the session.
fn set(session: &mut Session, sheet: Uuid, rules: Value) {
    session.apply(ranges::SET, &json!({"sheet":sheet,"ranges":rules,"expected_revision":session.revision()})).unwrap();
}

/// Add a fresh resistor in the addressed sheet through the placement command.
fn place(session: &mut Session, sheet: Uuid, x: i64) -> Result<u64, CommandError> {
    session.apply(PLACE_RESISTOR, &json!({"sheet":sheet,"x_nm":x,"y_nm":0,"expected_revision":session.revision()}))
}

/// Separate ranges number independently, and conflicts are review errors rather than load errors.
#[test]
fn saved_sheet_ranges_preview_overlaps_and_outside_references() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let a = session.project().unwrap().sheet_target().id();
    let b = sheet(&mut session, "B");
    place(&mut session, a, 0).unwrap();
    place(&mut session, b, 0).unwrap();
    set(&mut session, a, json!([{"prefix":"R","start":100,"end":199}]));
    set(&mut session, b, json!([{"prefix":"R","start":200,"end":299}]));
    let preview = session.execute(PREVIEW, &json!({"options":{"renumber_unlocked":true}})).unwrap();
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    assert_eq!(preview["annotation_preview"]["rows"][0]["proposed"], "R100");
    assert_eq!(preview["annotation_preview"]["rows"][1]["proposed"], "R200");
    session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
    let symbol = session.project().unwrap().symbols()[0].id();
    session
        .apply(SET_SYMBOL_FIELDS, &json!({"sheet":a,"symbol":symbol,"reference":"R250","value":"fixture","expected_revision":session.revision()}))
        .unwrap();
    let c = sheet(&mut session, "C");
    set(&mut session, c, json!([{"prefix":"R","start":150,"end":249}]));
    let preview = session.execute(PREVIEW, &json!({})).unwrap();
    let errors = preview["annotation_preview"]["errors"].as_array().unwrap();
    assert_eq!(
        errors.iter().filter(|error| error["code"] == "range_overlap").map(|error| error["sheets"].clone()).collect::<Vec<_>>(),
        [json!([a, c]), json!([b, c])]
    );
    assert!(errors.iter().any(|error| error["code"] == "outside_range" && error["reference"] == "R250" && error["sheet"] == json!(a)));
    assert!(
        matches!(session.apply(APPLY, &json!({"token":preview["token"]})), Err(CommandError::Unavailable(message)) if message.contains("preview errors"))
    );
    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_packed(&packed).unwrap().project).unwrap(), documents);
}

/// Only an exact placeholder for the part's own prefix can stay unnumbered without a range finding.
#[test]
fn ranged_annotation_still_rejects_invalid_kept_references() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target().id();
    session
        .apply(
            crate::hierarchy::CREATE_CHILD,
            &json!({"sheet":parent,"name":"Child","x_nm":0,"y_nm":-100_000_000,"expected_revision":session.revision()}),
        )
        .unwrap();
    let child = session.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target.id();
    set(&mut session, parent, json!([{"prefix":"R","start":100,"end":199}]));
    set(&mut session, child, json!([{"prefix":"R","start":150,"end":159}]));
    place(&mut session, parent, 0).unwrap();
    let symbol = session.project().unwrap().all_symbols().next().unwrap().id();
    for reference in ["C?", "R??", "C100", "R50", "R150"] {
        session
            .apply(
                SET_SYMBOL_FIELDS,
                &json!({"sheet":parent,"symbol":symbol,"reference":reference,"value":"fixture","expected_revision":session.revision()}),
            )
            .unwrap();
        let preview = session.execute(PREVIEW, &json!({"sheet":parent})).unwrap();
        let errors = preview["annotation_preview"]["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["code"], "outside_range");
        assert_eq!(errors[0]["reference"], reference);
        assert!(matches!(session.apply(APPLY, &json!({"token":preview["token"]})), Err(CommandError::Unavailable(_))));
    }
}

/// Child rules reserve their interval from the parent, and other children inherit the parent pool.
#[test]
fn annotation_inherits_rules_and_reserves_nested_prefix_intervals() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target().id();
    for (i, name) in ["Nested", "Inherited"].into_iter().enumerate() {
        session
            .apply(
                crate::hierarchy::CREATE_CHILD,
                &json!({"sheet":parent,"name":name,"x_nm":(i as i64)*100_000_000,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let child = |session: &Session, name| session.project().unwrap().sheets().find(|s| s.name == name).unwrap().target.id();
    let nested = child(&session, "Nested");
    let inherited = child(&session, "Inherited");
    set(&mut session, parent, json!([{"prefix":"R","start":100,"end":102},{"start":200,"end":209}]));
    set(&mut session, nested, json!([{"prefix":"R","start":100,"end":100}]));
    for target in [parent, nested, inherited] {
        place(&mut session, target, -100_000_000).unwrap();
    }
    let placed: Vec<_> = session.project().unwrap().components().map(PartInstance::reference).collect();
    assert_eq!(placed, ["R101", "R100", "R102"]);
    let report = session.execute(PREVIEW, &json!({"options":{"renumber_unlocked":true}})).unwrap();
    assert_eq!(report["annotation_preview"]["errors"], json!([]));
    let invalid_suffix =
        session.execute(PREVIEW, &json!({"options":{"renumber_unlocked":true,"sheets":{(nested.to_string()):{"suffix":"5"}}}})).unwrap();
    assert_eq!(invalid_suffix["annotation_preview"]["errors"][0]["code"], "ranged_suffix_starts_with_digit");
    set(&mut session, parent, json!([{"prefix":"R","start":100,"end":101}]));
    let report = session.execute(PREVIEW, &json!({"options":{"renumber_unlocked":true}})).unwrap();
    assert!(report["annotation_preview"]["errors"].as_array().unwrap().iter().any(|error| error["code"] == "range_full"));
}

/// Inherited ranges still honor a later sheet's explicit start before assigning automatic slots.
#[test]
fn inherited_range_reserves_explicit_child_start_without_changing_internal_numbers() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target().id();
    session
        .apply(
            crate::hierarchy::CREATE_CHILD,
            &json!({"sheet":parent,"name":"Child","x_nm":0,"y_nm":-100_000_000,"expected_revision":session.revision()}),
        )
        .unwrap();
    let child = session.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target.id();
    place(&mut session, parent, 0).unwrap();
    place(&mut session, child, 0).unwrap();
    set(&mut session, parent, json!([{"prefix":"R","start":100,"end":103}]));
    let params = json!({"options":{"renumber_unlocked":true,"sheets":{(child.to_string()):{"start":100,"suffix":"_B"}}}});
    let preview = session.execute(PREVIEW, &params).unwrap();
    let rows = preview["annotation_preview"]["rows"].as_array().unwrap();
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    assert_eq!((&rows[0]["sheet"], &rows[0]["proposed"]), (&json!(parent), &json!("R101")));
    assert_eq!((&rows[1]["sheet"], &rows[1]["proposed"]), (&json!(child), &json!("R100_B")));
    session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
    assert_eq!(session.project().unwrap().components().map(|part| part.reference_number).collect::<Vec<_>>(), [1, 2]);
}

/// Exercise the same numeric slot in both traversal orders and with either side going first in
/// the explicit pass. Two unranged proposals may still share a number with different suffixes.
#[test]
fn mixed_range_claims_are_consistent_in_both_sheet_orders() {
    for ranged_first in [true, false] {
        for (ranged, left_start, right_start, right_suffix, expected_left, expected_right, error) in [
            (true, Some(100), Some(100), "_B", "R100_A", "R100_B", Some("start_collision")),
            (true, Some(100), None, "00_B", "R100_A", "R200_B", None),
            (true, None, Some(100), "_B", "R101_A", "R100_B", None),
            (false, Some(100), Some(100), "_B", "R100_A", "R100_B", None),
            (false, Some(100), None, "00_B", "R100_A", "R100_B", None),
        ] {
            let mut session = Session::default();
            session.apply("project.new", &json!({})).unwrap();
            let first = session.project().unwrap().sheet_target().id();
            let second = sheet(&mut session, "Second");
            let (left, right) = if ranged_first { (first, second) } else { (second, first) };
            place(&mut session, left, 0).unwrap();
            place(&mut session, right, 0).unwrap();
            if ranged {
                set(&mut session, left, json!([{"prefix":"R","start":100,"end":if error.is_some() { 100 } else { 101 }}]));
            } else if right_start.is_some() {
                // Enable slot tracking in this project without putting either resistor in a range.
                set(&mut session, left, json!([{"prefix":"C","start":100,"end":100}]));
            }
            let options = |start: Option<usize>, suffix: &str| match start {
                Some(start) => json!({"start":start,"suffix":suffix}),
                None => json!({"suffix":suffix}),
            };
            let preview = session
                .execute(
                    PREVIEW,
                    &json!({"options":{"renumber_unlocked":true,"sheets":{
                        (left.to_string()):options(left_start, "_A"), (right.to_string()):options(right_start, right_suffix)
                    }}}),
                )
                .unwrap();
            let result = &preview["annotation_preview"];
            let rows = result["rows"].as_array().unwrap();
            assert_eq!(rows[0]["sheet"], json!(first));
            assert_eq!(rows[1]["sheet"], json!(second));
            let (left_row, right_row) = if ranged_first { (&rows[0], &rows[1]) } else { (&rows[1], &rows[0]) };
            if let Some(code) = error {
                let (blocked, winning, claimed, unclaimed) = if ranged_first {
                    (right_row, left_row, expected_left, expected_right)
                } else {
                    (left_row, right_row, expected_right, expected_left)
                };
                let errors = result["errors"].as_array().unwrap();
                assert_eq!(errors.len(), 1);
                assert_eq!(errors[0]["code"], code);
                assert_eq!(errors[0]["sheet"], blocked["sheet"]);
                assert_eq!(errors[0]["reference"], unclaimed);
                assert_eq!(blocked["proposed"], blocked["current"]);
                assert_eq!(winning["proposed"], claimed);
                assert!(
                    matches!(session.apply(APPLY, &json!({"token":preview["token"]})), Err(CommandError::Unavailable(message)) if message.contains("preview errors"))
                );
            } else {
                assert_eq!(result["errors"], json!([]));
                assert_eq!(left_row["proposed"], expected_left);
                assert_eq!(right_row["proposed"], expected_right);
                if ranged && left_start.is_some() {
                    session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
                    let scoped = session
                        .execute(
                            PREVIEW,
                            &json!({"sheet":right,"options":{"renumber_unlocked":true,
                                "sheets":{(right.to_string()):options(Some(100), "_B")},
                            }}),
                        )
                        .unwrap();
                    assert_eq!(scoped["annotation_preview"]["errors"][0]["code"], "start_collision");
                    assert_eq!(scoped["annotation_preview"]["errors"][0]["reference"], "R100_B");
                }
            }
        }
    }
}

/// Load the native multi-unit fixture and return its exact selectable digest.
fn load_amplifier(session: &mut Session) -> String {
    session
        .execute(
            "library.load_source",
            &json!({"source":"range-fixture","documents":{
                "library.json":include_str!("../../../../examples/native-parts/library.json"),
                "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
            }}),
        )
        .unwrap();
    let definition = session.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    crate::library::sources::symbol_digest(&definition).unwrap()
}

/// Shared designators use the same saved pool regardless of the preview representative.
#[test]
fn shared_unit_ranges_are_scope_invariant_and_guard_placement() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let digest = load_amplifier(&mut session);
    let a = session.project().unwrap().sheet_target().id();
    let b = sheet(&mut session, "B");
    let rule = |start, end| json!([{"prefix":"U","start":start,"end":end}]);
    set(&mut session, a, rule(100, 199));
    set(&mut session, b, rule(200, 299));
    session
        .apply(
            crate::PLACE_SYMBOL,
            &json!({"sheet":a,"library":"parts-demo","definition":"dual-amplifier",
        "definition_revision":1,"definition_digest":digest,"unit":"b","x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let part = session.project().unwrap().components().next().unwrap().id();
    let place = |revision| json!({"sheet":b,"component":part,"unit":"a","x_nm":0,"y_nm":0,"expected_revision":revision});
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    assert!(
        matches!(session.apply(crate::PLACE_UNIT, &place(revision)), Err(CommandError::InvalidParams(message)) if message.contains("different saved numbering ranges"))
    );
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    set(&mut session, b, json!([]));
    session.apply(crate::PLACE_UNIT, &place(session.revision())).unwrap();
    set(&mut session, b, rule(200, 299));
    let preview_params = |scope| {
        let mut params = json!({"options":{"renumber_unlocked":true}});
        if let Some(sheet) = scope {
            params["sheet"] = json!(sheet);
        }
        params
    };
    for scope in [None, Some(a), Some(b)] {
        let preview = session.execute(PREVIEW, &preview_params(scope)).unwrap();
        let row = &preview["annotation_preview"]["rows"][0];
        assert_eq!(row["current"], "U100");
        assert_eq!(row["proposed"], "U100");
        assert_eq!(
            preview["annotation_preview"]["errors"],
            json!([{
                "code":"range_policy_conflict", "part_instance":part, "sheets":[a,b],
            }])
        );
        let before = session.revision();
        assert!(
            matches!(session.apply(APPLY, &json!({"token":preview["token"]})), Err(CommandError::Unavailable(message)) if message.contains("preview errors"))
        );
        assert_eq!(session.revision(), before);
    }
    set(&mut session, b, json!([]));
    set(&mut session, a, rule(150, 199));
    for scope in [None, Some(a), Some(b)] {
        let preview = session.execute(PREVIEW, &preview_params(scope)).unwrap();
        assert_eq!(preview["annotation_preview"]["errors"], json!([]));
        assert_eq!(preview["annotation_preview"]["rows"][0]["proposed"], "U150");
    }
}

/// A second unit cannot make an already shared displayed slot exclusive to its part.
#[test]
fn existing_unit_placement_rejects_an_occupied_ranged_slot_atomically() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let digest = load_amplifier(&mut session);
    let root = session.project().unwrap().sheet_target().id();
    let target = sheet(&mut session, "Ranged");
    for x in [0, 100_000_000] {
        session
            .apply(
                crate::PLACE_SYMBOL,
                &json!({"sheet":root,"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,
                    "definition_digest":digest,"unit":"b","x_nm":x,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let project = session.project().unwrap();
    let part = project.components().next().unwrap().id();
    let a = project.symbols()[0].id();
    let b = project.symbols()[1].id();
    let rename = |session: &mut Session, symbol: &str, reference: &str| {
        session
            .apply(
                SET_SYMBOL_FIELDS,
                &json!({"sheet":root,"symbol":symbol,"reference":reference,"value":"fixture","expected_revision":session.revision()}),
            )
            .unwrap();
    };
    rename(&mut session, &a, "U100_A");
    rename(&mut session, &b, "U100_B");
    set(&mut session, target, json!([{"prefix":"U","start":100,"end":199}]));
    let place_unit = |revision| json!({"sheet":target,"component":part,"unit":"a","x_nm":0,"y_nm":0,"expected_revision":revision});
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    assert!(matches!(
        session.apply(crate::PLACE_UNIT, &place_unit(revision)),
        Err(CommandError::InvalidParams(message)) if message == "number 100 is already in use for U"
    ));
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    // Once the *other* claim is gone, the retained part doesn't collide with itself.
    rename(&mut session, &b, "U101_B");
    session.apply(crate::PLACE_UNIT, &place_unit(session.revision())).unwrap();
    let project = session.project().unwrap();
    let placed = project.for_sheet(SheetTarget { project: project.id(), sheet: target }).unwrap();
    assert_eq!(placed.reference(&placed.symbols()[0]), "U100_A");
    assert_eq!(placed.component(&placed.symbols()[0]).unwrap().id(), part);
    assert_eq!(project.components().count(), 2);
}

/// Diagnostics identify both authored rules and distinguish a child overrun from peer conflicts.
#[test]
fn range_overlap_findings_identify_prefixes_bounds_and_relationships() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target().id();
    let peer = sheet(&mut session, "Peer");
    session
        .apply(crate::hierarchy::CREATE_CHILD, &json!({"sheet":parent,"name":"Child","x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
        .unwrap();
    let child = session.project().unwrap().sheets().find(|s| s.name == "Child").unwrap().target.id();
    set(&mut session, parent, json!([{"prefix":"C","start":100,"end":110},{"prefix":"R","start":200,"end":210},{"start":300,"end":310}]));
    set(&mut session, peer, json!([{"prefix":"C","start":105,"end":115},{"prefix":"R","start":205,"end":215},{"prefix":"U","start":305,"end":315}]));
    let finding = |other, prefixes, bounds, relation| json!({"code":"range_overlap","sheets":[parent,other],"prefixes":prefixes,"bounds":bounds,"relation":relation});
    let report = |session: &mut Session| session.execute(PREVIEW, &json!({})).unwrap()["annotation_preview"]["errors"].clone();
    let expected_peer = json!([
        finding(peer, [Some("C"), Some("C")], [[100, 110], [105, 115]], "unrelated"),
        finding(peer, [Some("R"), Some("R")], [[200, 210], [205, 215]], "unrelated"),
        finding(peer, [None, Some("U")], [[300, 310], [305, 315]], "unrelated"),
    ]);
    set(&mut session, child, json!([{"prefix":"C","start":101,"end":102}]));
    assert_eq!(report(&mut session), expected_peer);
    set(&mut session, child, json!([{"prefix":"C","start":98,"end":102}]));
    let mut expected = expected_peer.as_array().unwrap().clone();
    expected.push(finding(child, [Some("C"), Some("C")], [[100, 110], [98, 102]], "not_contained"));
    assert_eq!(report(&mut session), json!(expected));
}

/// Discovery-valid integral encodings are canonicalized. Semantic and structural failures
/// never publish a snapshot or clear an existing Redo entry.
#[test]
fn range_command_normalizes_integral_json_and_refuses_invalid_edits_atomically() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let target = session.project().unwrap().sheet_target().id();
    let integral = serde_json::from_str(r#"[{"prefix":"ABCD","start":1e2,"end":1000000.0},{"start":1.0,"end":1}]"#).unwrap();
    set(&mut session, target, integral);
    let canonical = json!([{"start":1,"end":1},{"prefix":"ABCD","start":100,"end":1000000}]);
    assert_eq!(json!(session.project().unwrap().annotation_ranges()), canonical);
    set(&mut session, target, json!([]));
    session.apply("edit.undo", &json!({})).unwrap();
    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let history = (session.undo.len(), session.redo.len());
    for invalid in [
        json!([{"start":1.1,"end":2}]),
        json!([{"start":1,"end":1_000_000.5}]),
        json!([{"start":"1","end":2}]),
        json!([{"start":2,"end":1}]),
        json!([{"prefix":null,"start":1,"end":2}]),
        json!([{"prefix":"R\n","start":1,"end":2}]),
        json!([{"prefix":"R","start":1,"end":2},{"prefix":"R","start":3,"end":4}]),
        json!([{"start":1,"end":2},{"start":3,"end":4}]),
    ] {
        assert!(matches!(
            session.apply(ranges::SET, &json!({"sheet":target,"ranges":invalid,"expected_revision":revision})),
            Err(CommandError::InvalidParams(_))
        ));
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }
}

/// Exercise the shared command at both authored caps, without needing live transport setup.
#[test]
fn range_overlap_preview_is_bounded_at_both_authored_caps() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let mut sheets = vec![session.project().unwrap().sheet_target().id()];
    for i in 1..64 {
        sheets.push(sheet(&mut session, &format!("Range {i}")));
    }
    let rules: Vec<_> = (0..64u8)
        .map(|i| {
            let prefix = format!("{}{}", char::from(b'A' + i / 26), char::from(b'A' + i % 26));
            json!({"prefix":prefix,"start":100,"end":200})
        })
        .collect();
    for (i, &sheet) in sheets.iter().enumerate() {
        let mut disjoint = rules.clone();
        for rule in &mut disjoint {
            rule["start"] = json!(100 * i + 1);
            rule["end"] = json!(100 * (i + 1));
        }
        set(&mut session, sheet, json!(disjoint));
    }
    let (sparse, work) = super::tests::measure_work(|| session.execute(PREVIEW, &json!({})));
    assert_eq!(sparse.unwrap()["annotation_preview"]["errors"], json!([]));
    assert_eq!((work.range_sheet_pairs, work.range_rule_pairs), (2016, 0));
    for &sheet in &sheets {
        set(&mut session, sheet, json!(rules));
    }
    let (preview, work) = super::tests::measure_work(|| session.execute(PREVIEW, &json!({})));
    let preview = preview.unwrap();
    assert_eq!((work.range_sheet_pairs, work.range_rule_pairs), (3, 129));
    assert!(serde_json::to_vec(&preview).unwrap().len() < 64 * 1024);
    let errors = preview["annotation_preview"]["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 129);
    assert!(errors[..128].iter().all(|item| item["code"] == "range_overlap"));
    assert_eq!(errors[0]["sheets"], json!([sheets[0], sheets[1]]));
    assert_eq!(errors[0]["prefixes"], json!(["AA", "AA"]));
    assert_eq!(errors[128], json!({"code":"more_range_overlaps"}));
    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let history = (session.undo.len(), session.redo.len());
    let (apply, work) = super::tests::measure_work(|| session.apply(APPLY, &json!({"token":preview["token"]})));
    assert!(matches!(apply, Err(CommandError::Unavailable(message)) if message.contains("preview errors")));
    assert_eq!((work.range_sheet_pairs, work.range_rule_pairs), (3, 129));
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.undo.len(), session.redo.len()), history);
}

/// Fill the real folder budget, including an ordinary asset but excluding embedded STEP bytes.
/// Cold and cached range edits must agree at the limit and reject actual non-model overflow.
#[test]
fn range_command_checks_exact_native_document_budget_before_publication() {
    use crate::{
        parameters::{MAX_PARAMETERS, MAX_VALUE_LEN},
        persistence::{MAX_DOCUMENTS_BYTES, annotation_range_bytes, assets, is_model_asset_path},
    };
    let mut session = crate::part_instances::tests::embedded_body_fixture();
    let target = session.project().unwrap().sheet_target().id();
    for i in 1..33 {
        sheet(&mut session, &format!("Page {i}"));
    }
    let mut fixture = session.project().unwrap().clone();
    let parameters: BTreeMap<_, _> = (0..MAX_PARAMETERS).map(|i| (format!("Pad{i:03}"), String::new())).collect();
    for sheet in Arc::make_mut(&mut fixture.sheets) {
        sheet.parameters = Arc::new(parameters.clone());
    }
    let (ordinary, _) = assets::store(Arc::make_mut(&mut fixture.asset_payloads), vec![1, 2, 3]).unwrap();
    let total = |project| {
        encode_documents(project).unwrap().iter().filter(|(path, _)| !is_model_asset_path(path)).map(|(_, bytes)| bytes.len()).sum::<usize>()
    };
    let short = json!([{"start":1,"end":1}]);
    let delta = annotation_range_bytes(&ranges::parse(&short).unwrap()).unwrap();
    let mut remaining = MAX_DOCUMENTS_BYTES - total(Arc::new(fixture.clone())) - delta;
    for sheet in Arc::make_mut(&mut fixture.sheets) {
        for value in Arc::make_mut(&mut sheet.parameters).values_mut() {
            let fill = (remaining / 6).min(MAX_VALUE_LEN);
            *value = "\x01".repeat(fill); // escaped as six bytes per scalar by the native writer
            remaining -= fill * 6;
            if remaining < 6 && fill + remaining <= MAX_VALUE_LEN {
                value.push_str(&"x".repeat(remaining));
                remaining = 0;
            }
        }
    }
    assert_eq!(remaining, 0);
    session.open_snapshot(Arc::new(fixture));
    assert_eq!(total(session.snapshot().unwrap()), MAX_DOCUMENTS_BYTES - delta);
    let (_, cold) = super::tests::measure_work(|| set(&mut session, target, short.clone()));
    assert_eq!(cold.range_native_encodes, 1);
    assert_eq!(total(session.snapshot().unwrap()), MAX_DOCUMENTS_BYTES);
    let replacement = json!([{"start":2,"end":2}]);
    let (_, warm) = super::tests::measure_work(|| set(&mut session, target, replacement.clone()));
    assert_eq!(warm.range_native_encodes, 0);
    {
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        assert!(saved.values().map(Vec::len).sum::<usize>() > MAX_DOCUMENTS_BYTES);
        let (model, bytes) = saved.iter().find(|(path, _)| is_model_asset_path(path)).unwrap();
        let reopened = decode_documents(&saved).unwrap();
        assert_eq!(reopened.asset_payload(model), Some(bytes.as_slice()));
        assert_eq!(reopened.asset_payload(&ordinary), Some([1, 2, 3].as_slice()));
        assert_eq!(json!(reopened.annotation_ranges()), replacement);
    }
    let (_, warm) = super::tests::measure_work(|| set(&mut session, target, json!([])));
    assert_eq!(warm.range_native_encodes, 0);
    assert!(session.project().unwrap().annotation_ranges().is_empty());
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(json!(session.project().unwrap().annotation_ranges()), replacement);
    let (_, cold) = super::tests::measure_work(|| set(&mut session, target, json!([])));
    assert_eq!(cold.range_native_encodes, 1);
    assert!(session.project().unwrap().annotation_ranges().is_empty());
    set(&mut session, target, short);
    let grow = |revision| json!({"sheet":target,"ranges":[{"start":1,"end":100}],"expected_revision":revision});
    for cached in [true, false] {
        if !cached {
            // The warm and cold paths both refuse; Undo also gives refusal a nonempty Redo stack.
            session.apply("edit.undo", &json!({})).unwrap();
        }
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let (result, work) = super::tests::measure_work(|| session.apply(ranges::SET, &grow(revision)));
        assert!(matches!(result, Err(CommandError::InvalidParams(ref error)) if error.contains("limit")), "{result:?}");
        assert_eq!(work.range_native_encodes, if cached { 0 } else { 1 });
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }
}

/// The last free number works for placement; full ranges refuse edits without spillover.
#[test]
fn range_exhaustion_and_current_sheet_format_are_atomic() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let a = session.project().unwrap().sheet_target().id();
    let path = format!("sheets/{a}.json");
    let documents = |s: &Session| encode_documents(s.snapshot().unwrap()).unwrap();
    let original = documents(&session);
    let empty: Value = serde_json::from_slice(&original[&path]).unwrap();
    assert_eq!(empty["format"], "pcbcraft-sheet/10");
    assert!(empty.get("annotation_ranges").is_none());
    assert_eq!(encode_documents(decode_documents(&original).unwrap()).unwrap(), original);
    set(&mut session, a, json!([{"start":1_000_000,"end":1_000_000}]));
    let ranged = documents(&session);
    let raw: Value = serde_json::from_slice(&ranged[&path]).unwrap();
    assert_eq!(raw["format"], "pcbcraft-sheet/21");
    let mut invalid = raw.clone();
    invalid.as_object_mut().unwrap().remove("annotation_ranges");
    let mut missing = ranged.clone();
    missing.insert(path.clone(), serde_json::to_vec(&invalid).unwrap());
    assert!(matches!(decode_documents(&missing), Err(message) if message.contains("sheet format 21 requires annotation_ranges")));
    let mut empty_v21 = raw.clone();
    empty_v21["annotation_ranges"] = json!([]);
    let mut empty_docs = ranged.clone();
    empty_docs.insert(path.clone(), serde_json::to_vec(&empty_v21).unwrap());
    assert!(matches!(decode_documents(&empty_docs), Err(message) if message.contains("sheet format 21 requires a nonempty annotation_ranges list")));
    let mut downgraded = raw;
    downgraded["format"] = json!("pcbcraft-sheet/10");
    let mut downgraded_docs = ranged.clone();
    downgraded_docs.insert(path, serde_json::to_vec(&downgraded).unwrap());
    assert!(matches!(decode_documents(&downgraded_docs), Err(message) if message.contains("annotation_ranges requires sheet format 21")));
    set(&mut session, a, json!([]));
    assert_eq!(documents(&session), original);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(documents(&session), ranged);
    let revision = session.revision();
    for invalid in
        [json!([{"start":0,"end":1}]), json!([{"start":1,"end":1_000_001}]), json!([{"start":2,"end":1}]), json!([{"prefix":null,"start":1,"end":9}])]
    {
        assert!(matches!(
            session.apply(ranges::SET, &json!({"sheet":a,"ranges":invalid,"expected_revision":revision})),
            Err(CommandError::InvalidParams(_))
        ));
    }
    assert_eq!(session.revision(), revision);
    place(&mut session, a, 0).unwrap();
    assert_eq!(session.project().unwrap().components().next().unwrap().reference(), "R1000000");
    let authored = documents(&session);
    assert!(matches!(place(&mut session, a, 10_000_000), Err(CommandError::CapExceeded(_))));
    assert_eq!(documents(&session), authored);
    let preview = session.execute(PREVIEW, &json!({"options":{"renumber_unlocked":true,"sheets":{(a.to_string()):{"start":999999}}}})).unwrap();
    assert_eq!(preview["annotation_preview"]["errors"][0]["code"], "start_outside_range");
}

/// Create a high internal number through placement, then remove the temporary range.
fn range_free_near_reference_ceiling(last_slot_taken: bool) -> (Session, Uuid, String) {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target().id();
    let near = MAX_REFERENCE_NUMBER - 1;
    set(&mut session, sheet, json!([{"prefix":"R","start":near,"end":near}]));
    place(&mut session, sheet, 0).unwrap();
    let symbol = session.project().unwrap().symbols()[0].id();
    set(&mut session, sheet, json!([]));
    if last_slot_taken {
        session
            .apply(
                SET_SYMBOL_FIELDS,
                &json!({"sheet":sheet,"symbol":symbol,"reference":format!("R{MAX_REFERENCE_NUMBER}"),"value":"fixture","expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let project = session.project().unwrap();
    assert!(!ranges::has_ranges(project));
    assert_eq!(project.components().next().unwrap().reference_number, near);
    (session, sheet, symbol)
}

/// Refusing automatic numbering must not publish a revision or alter either history stack.
fn assert_numbering_refused(session: &mut Session, command: impl FnOnce(&mut Session) -> Result<u64, CommandError>) -> CommandError {
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let error = command(session).unwrap_err();
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!((session.undo.len(), session.redo.len()), history);
    error
}

/// Placement uses the last free high-water slot but cannot wrap in a range-free project.
#[test]
fn range_free_placement_refuses_at_the_reference_ceiling_atomically() {
    for last_slot_taken in [false, true] {
        let (mut session, sheet, _) = range_free_near_reference_ceiling(last_slot_taken);
        if !last_slot_taken {
            place(&mut session, sheet, 25_400_000).unwrap();
            let part = session.project().unwrap().components().last().unwrap();
            assert_eq!(part.reference_number, MAX_REFERENCE_NUMBER);
            assert_eq!(part.reference(), format!("R{MAX_REFERENCE_NUMBER}"));
        }
        let error = assert_numbering_refused(&mut session, |session| place(session, sheet, 50_800_000));
        assert!(matches!(error, CommandError::CapExceeded(message) if message == "no more reference numbers are available for this symbol type"));
    }
}

/// Auto-numbered paste has the same range-free boundary, including a manually occupied final name.
#[test]
fn range_free_paste_refuses_at_the_reference_ceiling_atomically() {
    for last_slot_taken in [false, true] {
        let (mut session, sheet, symbol) = range_free_near_reference_ceiling(last_slot_taken);
        let copied = session
            .execute(crate::clipboard::COPY, &json!({"sheet":sheet,"items":{"symbols":[symbol],"wires":[]},"expected_revision":session.revision()}))
            .unwrap();
        let text = copied["clipboard"].as_str().unwrap();
        let paste = |session: &mut Session, x| {
            session.apply(crate::clipboard::PASTE, &json!({"sheet":sheet,"text":text,"x_nm":x,"y_nm":0,"expected_revision":session.revision()}))
        };
        if !last_slot_taken {
            paste(&mut session, 25_400_000).unwrap();
            let part = session.project().unwrap().components().last().unwrap();
            assert_eq!(part.reference_number, MAX_REFERENCE_NUMBER);
            assert_eq!(part.reference(), format!("R{MAX_REFERENCE_NUMBER}"));
        }
        let error = assert_numbering_refused(&mut session, |session| paste(session, 50_800_000));
        assert!(matches!(error, CommandError::InvalidParams(message) if message == "no unused references remain"));
    }
}

/// A ranged part at the storage ceiling leaves lower storage and display slots for ordinary edits.
#[test]
fn ranged_ceiling_leaves_slots_for_unranged_placement_and_paste() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let ranged = session.project().unwrap().sheet_target().id();
    let ordinary = sheet(&mut session, "Ordinary");
    set(&mut session, ranged, json!([{"prefix":"R","start":MAX_REFERENCE_NUMBER,"end":MAX_REFERENCE_NUMBER}]));
    place(&mut session, ranged, 0).unwrap();
    let first = session.project().unwrap().components().next().unwrap();
    assert_eq!(first.reference(), format!("R{MAX_REFERENCE_NUMBER}"));
    assert_eq!(first.reference_number, MAX_REFERENCE_NUMBER);

    place(&mut session, ordinary, 0).unwrap();
    let target = SheetTarget { project: session.project().unwrap().id(), sheet: ordinary };
    let symbol = session.project().unwrap().for_sheet(target).unwrap().symbols()[0].id();
    let copied = session
        .execute(crate::clipboard::COPY, &json!({"sheet":ordinary,"items":{"symbols":[symbol],"wires":[]},"expected_revision":session.revision()}))
        .unwrap();
    let text = copied["clipboard"].as_str().unwrap();
    for x in [25_400_000, 50_800_000] {
        session
            .apply(crate::clipboard::PASTE, &json!({"sheet":ordinary,"text":text,"x_nm":x,"y_nm":0,"expected_revision":session.revision()}))
            .unwrap();
    }
    let snapshot = session.snapshot().unwrap();
    let actual: Vec<_> = snapshot.components().skip(1).map(|part| (part.reference(), part.reference_number)).collect();
    assert_eq!(actual, [("R1", 1), ("R2", 2), ("R3", 3)]);
    assert!(matches!(place(&mut session, ranged, 25_400_000), Err(CommandError::CapExceeded(message)) if message.contains("no free R designator")));
    assert!(std::sync::Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    let saved = encode_documents(snapshot).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
}

/// A policy edit makes the prior token stale; a fresh apply and its undo leave policy intact.
#[test]
fn range_edit_invalidates_preview_and_renames_undo_together() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let a = session.project().unwrap().sheet_target().id();
    place(&mut session, a, 0).unwrap();
    place(&mut session, a, 10_000_000).unwrap();
    let params = json!({"options":{"renumber_unlocked":true}});
    let review = session.execute(PREVIEW, &params).unwrap();
    set(&mut session, a, json!([{"prefix":"R","start":100,"end":101}]));
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    assert!(
        matches!(session.apply(APPLY, &json!({"token":review["token"]})), Err(CommandError::StaleAnnotation { current, .. }) if current == revision)
    );
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    let review = session.execute(PREVIEW, &params).unwrap();
    assert_eq!(review["annotation_preview"]["errors"], json!([]));
    assert_eq!(session.apply(APPLY, &json!({"token":review["token"]})).unwrap(), revision + 1);
    assert_eq!(session.project().unwrap().components().map(PartInstance::reference).collect::<Vec<_>>(), ["R100", "R101"]);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());
}

/// A suffix occupies the displayed slot, while a manually renamed part's internal number does not.
#[test]
fn ranged_placement_and_preview_share_displayed_slots() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let a = session.project().unwrap().sheet_target().id();
    place(&mut session, a, 0).unwrap();
    let first = session.project().unwrap().symbols()[0].id();
    session.apply(SET_SYMBOL_FIELDS, &json!({"symbol":first,"reference":"R2_B","value":"fixture","expected_revision":session.revision()})).unwrap();
    set(&mut session, a, json!([{"prefix":"R","start":1,"end":2}]));
    place(&mut session, a, 10_000_000).unwrap();
    let second = session.project().unwrap().symbols()[1].id();
    assert_eq!(session.project().unwrap().components().map(PartInstance::reference).collect::<Vec<_>>(), ["R2_B", "R1"]);
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    decode_documents(&docs).unwrap();
    assert!(matches!(place(&mut session, a, 20_000_000), Err(CommandError::CapExceeded(_))));
    session.apply(SET_SYMBOL_FIELDS, &json!({"symbol":second,"reference":"R?","value":"fixture","expected_revision":session.revision()})).unwrap();
    let p = session.execute(PREVIEW, &json!({"options":{"sheets":{(a.to_string()):{"suffix":"_A"}}}})).unwrap();
    assert_eq!(p["annotation_preview"]["rows"][1]["proposed"], "R1_A");
    assert_eq!(p["annotation_preview"]["errors"], json!([]));
}

/// A command-built ranged design bounds live work by part and reservation counts, not interval width.
#[test]
fn range_preview_2000_parts_skips_reserved_interval_in_one_probe_each() {
    const PARTS: usize = 2_000;
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target().id();
    session
        .apply(
            crate::hierarchy::CREATE_CHILD,
            &json!({"sheet":parent,"name":"Reserved","x_nm":0,"y_nm":-100_000_000,"expected_revision":session.revision()}),
        )
        .unwrap();
    let child = session.project().unwrap().sheets().find(|s| s.name == "Reserved").unwrap().target.id();
    for i in 0..PARTS {
        let step = crate::schematic::GRID_NM * 6;
        session
            .apply(
                PLACE_RESISTOR,
                &json!({"sheet":parent,"x_nm":(i % 50) as i64 * step,"y_nm":(i / 50) as i64 * step,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    set(&mut session, parent, json!([{"prefix":"R","start":1,"end":1_000_000}]));
    set(&mut session, child, json!([{"prefix":"R","start":1,"end":990_000}]));
    let (result, work) = tests::measure_work(|| session.execute(PREVIEW, &json!({"options":{"renumber_unlocked":true}})));
    let result = result.unwrap();
    let rows = result["annotation_preview"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), PARTS);
    assert_eq!(result["annotation_preview"]["errors"], json!([]));
    assert_eq!(rows[0]["proposed"], "R990001");
    assert_eq!(rows.last().unwrap()["proposed"], "R992000");
    assert_eq!((work.references, work.units, work.rows, work.probes), (PARTS, PARTS, PARTS, PARTS));
}

/// Both live command input and saved `pcbcraft-sheet/21` documents reject positional range
/// arrays, unknown fields, duplicate keys, null prefixes, and `annotation_ranges: null`.
#[test]
fn range_json_rejects_positional_arrays_unknown_fields_duplicates_and_null() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target().id();
    set(&mut session, sheet, json!([{"prefix":"R","start":100,"end":199}]));

    for (raw, expected) in [
        (r#"["R",100,199]"#, "an annotation range object"),
        (r#"{"prefix":"R","start":100,"end":199,"extra":1}"#, "unknown field"),
        (r#"{"start":100,"start":101,"end":199}"#, "duplicate field"),
        (r#"{"prefix":null,"start":100,"end":199}"#, "invalid type: null"),
    ] {
        let err = serde_json::from_str::<ranges::Range>(raw).unwrap_err().to_string();
        assert!(err.contains(expected), "expected `{expected}` in `{err}`");
    }

    let too_many: Vec<_> = (0..=ranges::MAX_RANGES as u8)
        .map(|i| {
            let prefix = format!("{}{}", char::from(b'A' + i / 26), char::from(b'A' + i % 26));
            json!({"prefix":prefix,"start":1,"end":10})
        })
        .collect();
    for (ranges_value, expected) in [
        (json!([["R", 100, 199]]), "an annotation range object"),
        (json!([{"prefix":"R","start":100,"end":199,"extra":1}]), "unknown field"),
        (json!(null), "invalid type: null"),
        (json!(too_many), "at most 64 annotation ranges"),
    ] {
        let err = ranges::parse(&ranges_value).unwrap_err();
        assert!(err.contains(expected), "expected `{expected}` in `{err}`");
        let cmd_err = session.apply(ranges::SET, &json!({"sheet":sheet,"ranges":ranges_value,"expected_revision":session.revision()})).unwrap_err();
        assert!(matches!(cmd_err, CommandError::InvalidParams(message) if message.contains("must contain valid sheet annotation ranges")));
    }

    let encoded = encode_documents(session.snapshot().unwrap()).unwrap();
    let sheet_path = format!("sheets/{sheet}.json");
    let mut base: Value = serde_json::from_slice(&encoded[&sheet_path]).unwrap();
    base.as_object_mut().unwrap().remove("annotation_ranges");
    let base_text = serde_json::to_string(&base).unwrap();
    let prefix_text = base_text.strip_suffix('}').unwrap();
    for (replacement, expected) in [
        (r#"[["R",100,199]]"#, "an annotation range object"),
        (r#"[{"prefix":"R","start":100,"end":199,"extra":1}]"#, "unknown field"),
        (r#"[{"start":100,"start":101,"end":199}]"#, "duplicate field"),
        ("null", "invalid type: null"),
    ] {
        let mut docs = encoded.clone();
        docs.insert(sheet_path.clone(), format!(r#"{prefix_text},"annotation_ranges":{replacement}}}"#).into_bytes());
        let err = decode_documents(&docs).unwrap_err();
        assert!(err.contains(expected), "expected `{expected}` in `{err}`");
    }
}

/// An invalid explicit start (outside the sheet range or inside a child-reserved interval)
/// reports only `start_outside_range` for all parts sharing that key, never spurious `range_full`
/// errors, while unaffected prefixes and child sheets still number normally.
#[test]
fn invalid_explicit_start_with_multiple_parts_does_not_emit_range_full() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let parent = session.project().unwrap().sheet_target().id();
    let child_params = json!({"sheet":parent,"name":"Child","x_nm":0,"y_nm":-100_000_000,"expected_revision":session.revision()});
    session.apply(crate::hierarchy::CREATE_CHILD, &child_params).unwrap();
    let child = session.project().unwrap().sheets().find(|s| s.name == "Child").unwrap().target.id();
    for x in [0, 10_000_000, 20_000_000] {
        place(&mut session, parent, x).unwrap();
    }
    for x in [0, 10_000_000] {
        let rev = session.revision();
        let cap_params = json!({"sheet":parent,"definition":"capacitor","x_nm":x,"y_nm":10_000_000,"expected_revision":rev});
        session.apply(crate::PLACE_SYMBOL, &cap_params).unwrap();
        place(&mut session, child, x).unwrap();
    }
    set(&mut session, parent, json!([{"prefix":"R","start":100,"end":299},{"prefix":"C","start":1,"end":99}]));
    set(&mut session, child, json!([{"prefix":"R","start":150,"end":199}]));

    // Case 1: explicit start 50 is below parent's R range 100..=299, but inside parent's C range 1..=99.
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let outside_params = json!({"options":{"renumber_unlocked":true,"sheets":{(parent.to_string()):{"start":50}}}});
    let outside = session.execute(PREVIEW, &outside_params).unwrap();
    let errors = outside["annotation_preview"]["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "expected only one start_outside_range error, got {errors:?}");
    assert_eq!(errors[0]["code"], "start_outside_range");
    assert_eq!(errors[0]["sheet"], json!(parent));
    assert_eq!(errors[0]["start"], 50);
    assert!(errors.iter().all(|error| error["code"] != "range_full"));
    let rows = outside["annotation_preview"]["rows"].as_array().unwrap();
    let proposed: Vec<_> = rows.iter().map(|row| row["proposed"].as_str().unwrap()).collect();
    assert!(proposed.contains(&"C50") && proposed.contains(&"C51"), "unaffected prefix C should still number: {proposed:?}");
    assert!(proposed.contains(&"R150") && proposed.contains(&"R151"), "child sheet should still number: {proposed:?}");
    assert!(matches!(session.apply(APPLY, &json!({"token":outside["token"]})), Err(CommandError::Unavailable(_))));
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.undo.len(), session.redo.len()), history);

    // Case 2: explicit start 160 falls inside child-reserved R interval 150..=199 (and outside C 1..=99).
    let reserved_params = json!({"options":{"renumber_unlocked":true,"sheets":{(parent.to_string()):{"start":160}}}});
    let reserved = session.execute(PREVIEW, &reserved_params).unwrap();
    let errors = reserved["annotation_preview"]["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 2, "expected one start_outside_range per affected prefix (R, C), got {errors:?}");
    assert!(errors.iter().all(|error| error["code"] == "start_outside_range"));
    assert!(errors.iter().any(|error| error["minimum"] == 100 && error["maximum"] == 299));
    assert!(errors.iter().all(|error| error["code"] != "range_full"));
    let rows = reserved["annotation_preview"]["rows"].as_array().unwrap();
    let proposed: Vec<_> = rows.iter().map(|row| row["proposed"].as_str().unwrap()).collect();
    assert!(proposed.contains(&"R150") && proposed.contains(&"R151"), "child sheet should still number: {proposed:?}");
}

/// Empty `texts: []` on a `pcbcraft-sheet/21` document is rejected.
#[test]
fn sheet_21_rejects_empty_texts() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target().id();
    set(&mut session, sheet, json!([{"prefix":"R","start":100,"end":199}]));
    let mut encoded = encode_documents(session.snapshot().unwrap()).unwrap();
    let sheet_path = format!("sheets/{sheet}.json");
    let mut value: Value = serde_json::from_slice(&encoded[&sheet_path]).unwrap();
    assert_eq!(value["format"], "pcbcraft-sheet/21");
    value["texts"] = json!([]);
    encoded.insert(sheet_path.clone(), serde_json::to_vec(&value).unwrap());
    let err = decode_documents(&encoded).unwrap_err();
    assert_eq!(err, format!("{sheet_path}: text notes require sheet format 10 or a later sheet format and at least one note"));
}
