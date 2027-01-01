use super::*;
use crate::{
    CommandError, Session, net_classes,
    persistence::{CURRENT_PROJECT_FORMAT, ENTRY_POINT, INSULATION_PROJECT_FORMAT, decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

fn apply(session: &mut Session, command: &str, mut args: Value) -> Value {
    args["expected_revision"] = json!(session.revision());
    session.execute(command, &args).unwrap()
}

fn create_class(session: &mut Session, name: &str) -> Uuid {
    let before: std::collections::BTreeSet<Uuid> = session.project().unwrap().net_classes().definitions.iter().map(|c| c.id).collect();
    apply(session, net_classes::CREATE, json!({"name": name, "rules": {}}));
    session.project().unwrap().net_classes().definitions.iter().find(|c| !before.contains(&c.id)).unwrap().id
}

fn parse_doc(docs: &crate::persistence::Documents, path: &str) -> Value {
    serde_json::from_slice(&docs[path]).unwrap()
}

fn edit_doc(docs: &crate::persistence::Documents, path: &str, f: impl FnOnce(&mut Value)) -> crate::persistence::Documents {
    let mut next = docs.clone();
    let mut value = parse_doc(&next, path);
    f(&mut value);
    next.insert(path.to_owned(), serde_json::to_vec_pretty(&value).unwrap());
    next
}

#[test]
fn pollution_degree_accepts_integer_json_numbers_in_preview_and_apply() {
    for raw in ["2.0", "2e0"] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": false})).unwrap();
        let a = create_class(&mut session, "Primary");
        let b = create_class(&mut session, "Secondary");
        let degree: Value = serde_json::from_str(raw).unwrap();
        let mut args = json!({
            "class_a": a, "class_b": b, "dry_run": true,
            "requirement": {"insulation": "basic", "pollution_degree": degree}
        });
        let preview = apply(&mut session, SET_REQUIREMENT, args.clone());
        assert_eq!(preview["requirement"]["pollution_degree"], 2);
        assert!(session.project().unwrap().insulation_requirements().is_empty());
        args["dry_run"] = json!(false);
        apply(&mut session, SET_REQUIREMENT, args);
        let report = session.execute(INSPECT_REQUIREMENTS, &json!({"class_a": a, "class_b": b})).unwrap();
        assert_eq!(report["requirement"]["pollution_degree"], 2);
    }
}

/// Canonical pair sorting (A-B == B-A), all enum values, explicit declared/missing provenance,
/// dry_run preview, idempotent repeat, clearing (null and empty object), and single-step undo/redo.
#[test]
fn pairwise_insulation_set_inspect_clear_dry_run_and_undo() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    let mains_l1 = create_class(&mut session, "MAINS_L1");
    let mains_l2 = create_class(&mut session, "MAINS_L2");
    let selv = create_class(&mut session, "SELV");
    let (lo, hi) = canonical_pair(mains_l1, mains_l2).unwrap();
    assert_eq!(canonical_pair(mains_l2, mains_l1).unwrap(), (lo, hi));
    assert!(lo < hi);

    // Undeclared pair inspects as null requirement with every field provenance missing.
    let empty = session.execute(INSPECT_REQUIREMENTS, &json!({"class_a": mains_l2, "class_b": mains_l1})).unwrap();
    assert_eq!(empty["scope"], "target_only");
    assert_eq!(empty["verification"], "unverified");
    assert_eq!(empty["pair"]["class_a"], json!(lo));
    assert_eq!(empty["pair"]["class_b"], json!(hi));
    assert_eq!(empty["requirement"], Value::Null);
    assert_eq!(
        empty["provenance"],
        json!({
            "insulation": "missing",
            "pollution_degree": "missing",
            "material_group": "missing",
            "overvoltage_category": "missing"
        })
    );
    assert_eq!(empty["requirements"], json!([]));

    // Dry run validates and previews without mutating snapshot, revision, or undo history.
    let before_snap = session.snapshot().unwrap();
    let before_rev = session.revision();
    let before_undo = session.undo.len();
    let preview = session
        .execute(
            SET_REQUIREMENT,
            &json!({
                "expected_revision": before_rev,
                "class_a": mains_l2,
                "class_b": mains_l1,
                "dry_run": true,
                "requirement": {
                    "insulation": "basic",
                    "pollution_degree": 2,
                    "material_group": "IIIb",
                    "overvoltage_category": "III"
                }
            }),
        )
        .unwrap();
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["changed"], true);
    assert_eq!(preview["revision"], before_rev);
    assert_eq!(preview["scope"], "target_only");
    assert_eq!(preview["verification"], "unverified");
    assert_eq!(preview["requirement"]["class_a"], json!(lo));
    assert_eq!(preview["requirement"]["class_b"], json!(hi));
    assert_eq!(preview["requirement"]["insulation"], "basic");
    assert_eq!(preview["requirement"]["pollution_degree"], 2);
    assert_eq!(preview["requirement"]["material_group"], "IIIb");
    assert_eq!(preview["requirement"]["overvoltage_category"], "III");
    assert_eq!(
        preview["provenance"],
        json!({
            "insulation": "declared",
            "pollution_degree": "declared",
            "material_group": "declared",
            "overvoltage_category": "declared"
        })
    );
    assert!(Arc::ptr_eq(&before_snap, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), before_rev);
    assert_eq!(session.undo.len(), before_undo);

    // Set using reversed class order; stored canonically as (lo, hi) in one undo step.
    let set_args = json!({
        "expected_revision": session.revision(),
        "class_a": mains_l2,
        "class_b": mains_l1,
        "requirement": {
            "insulation": "basic",
            "pollution_degree": 2,
            "material_group": "IIIb",
            "overvoltage_category": "III"
        }
    });
    assert_eq!(session.apply(SET_REQUIREMENT, &set_args).unwrap(), before_rev + 1);
    assert_eq!(session.undo.len(), before_undo + 1);

    // Inspect via either class order gives identical canonical record.
    let fwd = session.execute(INSPECT_REQUIREMENTS, &json!({"class_a": mains_l1, "class_b": mains_l2})).unwrap();
    let rev = session.execute(INSPECT_REQUIREMENTS, &json!({"class_a": mains_l2, "class_b": mains_l1})).unwrap();
    assert_eq!(fwd, rev);
    assert_eq!(fwd["requirement"]["insulation"], "basic");
    assert_eq!(fwd["requirement"]["pollution_degree"], 2);
    assert_eq!(fwd["requirement"]["material_group"], "IIIb");
    assert_eq!(fwd["requirement"]["overvoltage_category"], "III");
    assert_eq!(fwd["requirement"]["provenance"], preview["provenance"]);
    assert_eq!(fwd["requirement"]["status"], json!({"source": "authored_on_class_pair", "scope": "target_only", "verification": "unverified"}));

    // Unchanged repeat is a no-op.
    let after_set = session.snapshot().unwrap();
    let rev_after_set = session.revision();
    let mut repeat = set_args.clone();
    repeat["expected_revision"] = json!(rev_after_set);
    assert_eq!(session.apply(SET_REQUIREMENT, &repeat).unwrap(), rev_after_set);
    assert!(Arc::ptr_eq(&after_set, &session.snapshot().unwrap()));

    // Omitted optional fields stay null with explicit `missing` provenance (never defaulted to 2).
    apply(
        &mut session,
        SET_REQUIREMENT,
        json!({
            "class_a": mains_l1,
            "class_b": selv,
            "requirement": {
                "insulation": "reinforced"
            }
        }),
    );
    let partial = session.execute(INSPECT_REQUIREMENTS, &json!({"class_a": selv, "class_b": mains_l1})).unwrap();
    assert_eq!(partial["requirement"]["insulation"], "reinforced");
    assert_eq!(partial["requirement"]["pollution_degree"], Value::Null);
    assert_eq!(partial["requirement"]["material_group"], Value::Null);
    assert_eq!(partial["requirement"]["overvoltage_category"], Value::Null);
    assert_eq!(
        partial["provenance"],
        json!({
            "insulation": "declared",
            "pollution_degree": "missing",
            "material_group": "missing",
            "overvoltage_category": "missing"
        })
    );

    // Class filter and unfiltered inspection.
    let all = session.execute(INSPECT_REQUIREMENTS, &json!({})).unwrap();
    assert_eq!(all["requirements"].as_array().unwrap().len(), 2);
    let only_selv = session.execute(INSPECT_REQUIREMENTS, &json!({"class": selv})).unwrap();
    assert_eq!(only_selv["requirements"].as_array().unwrap().len(), 1);
    assert_eq!(only_selv["requirements"][0]["insulation"], "reinforced");

    // Clear via empty object and via null; undo/redo restores cleanly in one step.
    let rev_before_clear = session.revision();
    apply(&mut session, SET_REQUIREMENT, json!({"class_a": mains_l1, "class_b": selv, "requirement": {}}));
    assert_eq!(session.revision(), rev_before_clear + 1);
    assert_eq!(session.execute(INSPECT_REQUIREMENTS, &json!({"class_a": mains_l1, "class_b": selv})).unwrap()["requirement"], Value::Null);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(
        session.execute(INSPECT_REQUIREMENTS, &json!({"class_a": mains_l1, "class_b": selv})).unwrap()["requirement"]["insulation"],
        "reinforced"
    );
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.execute(INSPECT_REQUIREMENTS, &json!({"class_a": mains_l1, "class_b": selv})).unwrap()["requirement"], Value::Null);

    apply(&mut session, SET_REQUIREMENT, json!({"class_a": mains_l2, "class_b": mains_l1, "requirement": null}));
    assert!(session.project().unwrap().insulation_requirements().is_empty());
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().insulation_requirements().len(), 1);
}

/// Invalid values, self-pairs, unknown classes, unknown fields, positional arrays, and stale revisions
/// are refused atomically without mutating state or clearing redo history.
#[test]
fn pairwise_insulation_refuses_invalid_and_stale_without_mutation() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    let a = create_class(&mut session, "A");
    let b = create_class(&mut session, "B");
    apply(
        &mut session,
        SET_REQUIREMENT,
        json!({"class_a": a, "class_b": b, "requirement": {
            "insulation": "basic", "pollution_degree": null, "material_group": null, "overvoltage_category": null
        }}),
    );
    assert!(session.project().unwrap().insulation_requirement(a, b).is_some());
    session.apply("project.rename", &json!({"name": "Temp"})).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();

    let before_snap = session.snapshot().unwrap();
    let before_rev = session.revision();
    let before_history = (session.undo.len(), session.redo.len());
    assert_eq!(before_history.1, 1, "redo entry must survive failed mutations");

    // A nonempty object is never a clear, even if all of its fields are null.
    let keys = ["insulation", "pollution_degree", "material_group", "overvoltage_category"];
    for mask in 1..(1 << keys.len()) {
        let mut requirement = json!({});
        for (index, key) in keys.iter().enumerate() {
            if mask & (1 << index) != 0 {
                requirement[*key] = Value::Null;
            }
        }
        assert!(validate_requirement_param(&requirement).is_err());
        let mut params = json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": requirement, "dry_run": true});
        assert!(matches!(session.execute(SET_REQUIREMENT, &params), Err(CommandError::InvalidParams(_))));
        params["dry_run"] = json!(false);
        assert!(matches!(session.apply(SET_REQUIREMENT, &params), Err(CommandError::InvalidParams(_))));
        assert!(Arc::ptr_eq(&before_snap, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), before_rev);
        assert_eq!((session.undo.len(), session.redo.len()), before_history);
    }

    // Stale revision.
    assert_eq!(
        session.apply(
            SET_REQUIREMENT,
            &json!({"expected_revision": before_rev - 1, "class_a": a, "class_b": b, "requirement": {"insulation": "basic"}})
        ),
        Err(CommandError::StaleRevision { current: before_rev })
    );

    // Self-pair, unknown class, nil class, invalid enum/PD/fields, missing insulation with other fields.
    for bad in [
        json!({"expected_revision": before_rev, "class_a": a, "class_b": a, "requirement": {"insulation": "basic"}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": Uuid::from_u128(99), "requirement": {"insulation": "basic"}}),
        json!({"expected_revision": before_rev, "class_a": Uuid::nil(), "class_b": b, "requirement": {"insulation": "basic"}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": {"pollution_degree": 2}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": {"insulation": "unknown"}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": {"insulation": "basic", "pollution_degree": 0}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": {"insulation": "basic", "pollution_degree": 5}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": {"insulation": "basic", "pollution_degree": "2"}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": {"insulation": "basic", "pollution_degree": 2.5}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": {"insulation": "basic", "material_group": "IV"}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": {"insulation": "basic", "overvoltage_category": "V"}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": {"insulation": "basic", "extra_field": 1}}),
        json!({"expected_revision": before_rev, "class_a": a, "class_b": b, "requirement": ["basic", 2, "IIIb", "III"]}),
    ] {
        assert!(session.apply(SET_REQUIREMENT, &bad).is_err(), "expected refusal for {bad}");
    }

    // Invalid inspect filters.
    for bad_inspect in [
        json!({"class_a": a}),
        json!({"class_b": b}),
        json!({"class": a, "class_a": a, "class_b": b}),
        json!({"class_a": a, "class_b": a}),
        json!({"class": Uuid::from_u128(123)}),
    ] {
        assert!(session.execute(INSPECT_REQUIREMENTS, &bad_inspect).is_err(), "expected refusal for {bad_inspect}");
    }

    assert!(Arc::ptr_eq(&before_snap, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), before_rev);
    assert_eq!((session.undo.len(), session.redo.len()), before_history);
}

/// Deleting a referenced net class is refused; renaming keeps the UUID-keyed record intact.
#[test]
fn net_class_lifecycle_guards_referenced_insulation_requirements() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    let a = create_class(&mut session, "MAINS_L1");
    let b = create_class(&mut session, "MAINS_L2");
    let c = create_class(&mut session, "AUX");

    apply(&mut session, SET_REQUIREMENT, json!({"class_a": a, "class_b": b, "requirement": {"insulation": "double", "pollution_degree": 3}}));

    // Removing either referenced class is refused (both plain remove and rebind).
    let rev = session.revision();
    assert!(matches!(session.apply(net_classes::REMOVE, &json!({"class": a, "expected_revision": rev})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(
        session.apply(net_classes::REMOVE, &json!({"class": b, "rebind": c, "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert_eq!(session.revision(), rev);

    // Renaming a net class keeps the UUID-keyed record intact and updates reported display names.
    apply(&mut session, net_classes::UPDATE, json!({"class": a, "name": "MAINS_LINE_1", "rules": {}}));
    let inspected = session.execute(INSPECT_REQUIREMENTS, &json!({"class_a": a, "class_b": b})).unwrap();
    assert_eq!(inspected["requirement"]["insulation"], "double");
    assert_eq!(inspected["requirement"]["pollution_degree"], 3);
    let (lo, _) = canonical_pair(a, b).unwrap();
    if lo == a {
        assert_eq!(inspected["requirement"]["class_a_name"], "MAINS_LINE_1");
        assert_eq!(inspected["requirement"]["class_b_name"], "MAINS_L2");
    } else {
        assert_eq!(inspected["requirement"]["class_a_name"], "MAINS_L2");
        assert_eq!(inspected["requirement"]["class_b_name"], "MAINS_LINE_1");
    }

    // Clearing the requirement allows removing the class.
    apply(&mut session, SET_REQUIREMENT, json!({"class_a": a, "class_b": b, "requirement": null}));
    apply(&mut session, net_classes::REMOVE, json!({"class": a}));
    assert!(session.project().unwrap().net_classes().get(a).is_none());
}

/// Lazy versioned persistence: projects without insulation requirements stay at project/68 with
/// identical bytes; adding a requirement writes project/91; folder and packed archive round-trip
/// identically; corrupted/mismatched headers and unknown/non-canonical fields are rejected.
#[test]
fn lazy_native_storage_round_trip_and_strict_validation() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    let l1 = create_class(&mut session, "MAINS_L1");
    let l2 = create_class(&mut session, "MAINS_L2");
    let selv = create_class(&mut session, "SELV");

    let baseline_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(parse_doc(&baseline_docs, ENTRY_POINT)["format"], CURRENT_PROJECT_FORMAT);
    assert!(parse_doc(&baseline_docs, ENTRY_POINT).get("insulation_requirements").is_none());

    apply(
        &mut session,
        SET_REQUIREMENT,
        json!({
            "class_a": l1,
            "class_b": l2,
            "requirement": {
                "insulation": "basic",
                "pollution_degree": 2,
                "material_group": "IIIb",
                "overvoltage_category": "III"
            }
        }),
    );
    apply(
        &mut session,
        SET_REQUIREMENT,
        json!({
            "class_a": l1,
            "class_b": selv,
            "requirement": {
                "insulation": "supplementary",
                "material_group": "II"
            }
        }),
    );

    let saved_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(parse_doc(&saved_docs, ENTRY_POINT)["format"], INSULATION_PROJECT_FORMAT);
    assert_eq!(parse_doc(&saved_docs, ENTRY_POINT)["insulation_requirements"].as_array().unwrap().len(), 2);

    // Folder round-trip is deterministic and preserves all records and provenance.
    let reopened = decode_documents(&saved_docs).unwrap();
    assert_eq!(reopened.insulation_requirements(), session.project().unwrap().insulation_requirements());
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved_docs);

    // Only the newer envelope can contain both page references and insulation records.
    let combined = edit_doc(&saved_docs, ENTRY_POINT, |v| v["page_references"] = json!({"limit": 7}));
    let round_trip = encode_documents(decode_documents(&combined).unwrap()).unwrap();
    assert_eq!(parse_doc(&round_trip, ENTRY_POINT), parse_doc(&combined, ENTRY_POINT));
    for older in ["pcbcraft-project/73", "pcbcraft-project/78"] {
        let old = edit_doc(&combined, ENTRY_POINT, |v| v["format"] = json!(older));
        assert!(decode_documents(&old).is_err());
    }

    // Packed `.pc` archive round-trip preserves identical records and provenance.
    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    let unpacked = decode_packed(&packed).unwrap();
    assert_eq!(unpacked.project.insulation_requirements(), session.project().unwrap().insulation_requirements());
    let partial = unpacked.project.inspect_insulation_requirement(l1, selv).unwrap();
    assert_eq!(partial["requirement"]["pollution_degree"], Value::Null);
    assert_eq!(partial["provenance"]["pollution_degree"], "missing");
    assert_eq!(partial["provenance"]["material_group"], "declared");
    assert_eq!(partial["provenance"]["overvoltage_category"], "missing");

    // Strict format and record rejections.
    let old_header = edit_doc(&saved_docs, ENTRY_POINT, |v| v["format"] = json!(CURRENT_PROJECT_FORMAT));
    assert!(decode_documents(&old_header).is_err());

    let empty = edit_doc(&saved_docs, ENTRY_POINT, |v| v["insulation_requirements"] = json!([]));
    assert!(decode_documents(&empty).is_err());

    let missing = edit_doc(&saved_docs, ENTRY_POINT, |v| {
        v.as_object_mut().unwrap().remove("insulation_requirements");
    });
    assert!(decode_documents(&missing).is_err());

    let unknown_field = edit_doc(&saved_docs, ENTRY_POINT, |v| {
        v["insulation_requirements"][0]["derived_creepage_nm"] = json!(1_000_000);
    });
    assert!(decode_documents(&unknown_field).is_err());

    let explicit_null_pd = edit_doc(&saved_docs, ENTRY_POINT, |v| {
        v["insulation_requirements"][0]["pollution_degree"] = Value::Null;
    });
    assert!(decode_documents(&explicit_null_pd).is_err());

    let floating_pd = edit_doc(&saved_docs, ENTRY_POINT, |v| {
        v["insulation_requirements"][0]["pollution_degree"] = json!(2.0);
    });
    assert!(decode_documents(&floating_pd).is_err());

    let non_canonical = edit_doc(&saved_docs, ENTRY_POINT, |v| {
        let a = v["insulation_requirements"][0]["class_a"].clone();
        let b = v["insulation_requirements"][0]["class_b"].clone();
        v["insulation_requirements"][0]["class_a"] = b;
        v["insulation_requirements"][0]["class_b"] = a;
    });
    assert!(decode_documents(&non_canonical).is_err());

    let self_pair = edit_doc(&saved_docs, ENTRY_POINT, |v| {
        let a = v["insulation_requirements"][0]["class_a"].clone();
        v["insulation_requirements"][0]["class_b"] = a;
    });
    assert!(decode_documents(&self_pair).is_err());

    let unknown_class = edit_doc(&saved_docs, ENTRY_POINT, |v| {
        v["insulation_requirements"][0]["class_b"] = json!(Uuid::from_u128(0xffff_ffff_ffff_ffff_ffff_ffff_ffff_ffff));
    });
    assert!(decode_documents(&unknown_class).is_err());

    let duplicate_pair = edit_doc(&saved_docs, ENTRY_POINT, |v| {
        let first = v["insulation_requirements"][0].clone();
        v["insulation_requirements"].as_array_mut().unwrap().push(first);
    });
    assert!(decode_documents(&duplicate_pair).is_err());

    let positional_row = edit_doc(&saved_docs, ENTRY_POINT, |v| {
        let (lo, hi) = canonical_pair(l1, l2).unwrap();
        v["insulation_requirements"] = json!([[lo, hi, "basic", 2, "IIIb", "III"]]);
    });
    assert!(decode_documents(&positional_row).is_err());

    // Clearing all requirements returns to project/68 with identical baseline bytes.
    apply(&mut session, SET_REQUIREMENT, json!({"class_a": l1, "class_b": l2, "requirement": null}));
    apply(&mut session, SET_REQUIREMENT, json!({"class_a": l1, "class_b": selv, "requirement": null}));
    let cleared_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(cleared_docs, baseline_docs);
}

#[test]
fn insulation_preserves_decoupling_format_when_cleared() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    let a = create_class(&mut session, "Primary");
    let b = create_class(&mut session, "Secondary");
    apply(&mut session, crate::decoupling::EDIT, json!({"default_max_distance_nm":3_000_000}));
    let baseline = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(parse_doc(&baseline, ENTRY_POINT)["format"], "pcbcraft-project/80");
    apply(&mut session, SET_REQUIREMENT, json!({"class_a":a,"class_b":b,"requirement":{"insulation":"basic"}}));
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(parse_doc(&saved, ENTRY_POINT)["format"], "pcbcraft-project/91");
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let collision = edit_doc(&saved, ENTRY_POINT, |v| v["format"] = json!("pcbcraft-project/80"));
    assert!(decode_documents(&collision).unwrap_err().contains("insulation_requirements"));
    apply(&mut session, SET_REQUIREMENT, json!({"class_a":a,"class_b":b,"requirement":null}));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), baseline);
}

/// Insulation requirements compose with sizing targets, a panel recipe, BOM-only parts, schematic
/// directives and a Simulation setup. Clearing them restores the project/89 bytes.
#[test]
fn insulation_composes_with_every_record_of_the_preceding_formats() {
    use crate::directives::{Directive, Entry};
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let a = create_class(&mut session, "Primary");
    let b = create_class(&mut session, "Secondary");
    apply(&mut session, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut session, crate::net_labels::ADD, json!({"name":"VIN","style":"local","x_nm":0,"y_nm":10_160_000}));
    let project = session.project().unwrap();
    let (id, sheet, board) = (project.id(), project.sheet_target().id(), project.board_target().unwrap().board);
    let component = project.components().next().unwrap().id();
    apply(
        &mut session,
        crate::nets::intent::SET,
        json!({"version":1,"target":{"kind":"net_class","project":id,"class":a},"intent":{"allowed_temperature_rise":{"value":"10","unit":"K"}}}),
    );
    apply(
        &mut session,
        crate::SET_OUTPUT_RECIPE,
        json!({"recipe":Uuid::from_u128(90),"content":{
            "name":"Panel","board":board,"units":"mm","file_stem":"panel","gerber_layers":[],"drill":true,
            "panel":{"rows":1,"columns":2,"spacing_nm":1_000_000}
        }}),
    );
    let screw = json!({"value":"M3 screw","quantity":4});
    apply(&mut session, crate::part_instances::SET_FIELDS, json!({"edits":[{"component":component,"bom_parts":[screw]}]}));
    apply(&mut session, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet,"configuration":{"playback_speed":2.0}}));
    let net = session.project().unwrap().net_registry.records[0].id;
    let directive = Directive { id: Uuid::from_u128(1), net, entries: vec![Entry::Class { class: a }], topology_changed: false };
    session.set_schematic_directives(id, session.revision(), vec![directive]).unwrap();
    let baseline = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(parse_doc(&baseline, ENTRY_POINT)["format"], "pcbcraft-project/89");

    apply(&mut session, SET_REQUIREMENT, json!({"class_a":a,"class_b":b,"requirement":{"insulation":"basic"}}));
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry = parse_doc(&saved, ENTRY_POINT);
    assert_eq!((&entry["format"], &entry["simulation_setup"]), (&json!("pcbcraft-project/91"), &json!(true)));
    let reopened = decode_documents(&saved).unwrap();
    let project = session.project().unwrap();
    assert_eq!(reopened.insulation_requirements(), project.insulation_requirements());
    assert_eq!(reopened.schematic_directives(), project.schematic_directives());
    assert_eq!(reopened.output_recipes(), project.output_recipes());
    assert_eq!(reopened.net_classes(), project.net_classes());
    assert_eq!(reopened.components().next().unwrap().bom_parts, project.components().next().unwrap().bom_parts);
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    // The preceding header refuses the new list, and the new header requires it.
    let earlier = edit_doc(&saved, ENTRY_POINT, |v| v["format"] = json!("pcbcraft-project/89"));
    assert!(decode_documents(&earlier).unwrap_err().contains("insulation_requirements"));
    let missing = edit_doc(&baseline, ENTRY_POINT, |v| v["format"] = json!(INSULATION_PROJECT_FORMAT));
    assert!(decode_documents(&missing).unwrap_err().contains("insulation_requirements"));

    apply(&mut session, SET_REQUIREMENT, json!({"class_a":a,"class_b":b,"requirement":null}));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), baseline);
}

#[test]
fn insulation_composes_with_placement_columns_and_class_hole_limits() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let a = create_class(&mut session, "Primary");
    let b = create_class(&mut session, "Secondary");
    let (board, layer) = {
        let board = session.project().unwrap().boards().next().unwrap();
        (board.target.board, board.layers()[0].id)
    };
    apply(
        &mut session,
        crate::board::output_recipe::SET_OUTPUT_RECIPE,
        json!({"recipe":Uuid::from_u128(81),"content":{
            "name":"Assembly","board":board,"units":"mm","file_stem":"assembly",
            "gerber_layers":[layer],"drill":true,"placement_columns":[{"field":"reference"}]
        }}),
    );
    for format in ["pcbcraft-project/83", "pcbcraft-project/84"] {
        let baseline = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(parse_doc(&baseline, ENTRY_POINT)["format"], format);
        apply(&mut session, SET_REQUIREMENT, json!({"class_a":a,"class_b":b,"requirement":{"insulation":"basic"}}));
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(parse_doc(&saved, ENTRY_POINT)["format"], INSULATION_PROJECT_FORMAT);
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
        let mislabeled = edit_doc(&saved, ENTRY_POINT, |v| v["format"] = json!(format));
        assert!(decode_documents(&mislabeled).unwrap_err().contains("insulation_requirements"));
        apply(&mut session, SET_REQUIREMENT, json!({"class_a":a,"class_b":b,"requirement":null}));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), baseline);
        if format == "pcbcraft-project/83" {
            apply(&mut session, net_classes::UPDATE, json!({"class":a,"name":"Primary","rules":{"min_plated_drill_nm":300_000}}));
        }
    }
}

#[test]
fn insulation_retains_optional_page_references_and_simulation_setup() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    let a = create_class(&mut session, "Primary");
    let b = create_class(&mut session, "Secondary");
    let sheet = session.project().unwrap().sheet_target().id();
    apply(&mut session, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet,"configuration":{"playback_speed":2.0}}));
    apply(&mut session, crate::page_references::SET, json!({"show":true,"limit":3}));
    let baseline = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(parse_doc(&baseline, ENTRY_POINT)["format"], "pcbcraft-project/78");
    apply(&mut session, SET_REQUIREMENT, json!({"class_a":a,"class_b":b,"requirement":{"insulation":"basic"}}));
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(parse_doc(&saved, ENTRY_POINT)["format"], INSULATION_PROJECT_FORMAT);
    assert!(crate::persistence::project_owns_simulation_setup(&saved[ENTRY_POINT]));
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.simulation_setup().is_some());
    assert_eq!(reopened.page_reference_settings().unwrap().limit, 3);
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    apply(&mut session, SET_REQUIREMENT, json!({"class_a":a,"class_b":b,"requirement":null}));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), baseline);
}

#[test]
fn insulation_composes_with_review_comments_and_design_rules() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    let a = create_class(&mut session, "Primary");
    let b = create_class(&mut session, "Secondary");
    let sheet = session.project().unwrap().sheet_target().id();
    let comment_id = session
        .execute(
            crate::review_comments::ADD,
            &json!({
                "expected_revision": session.revision(),
                "sheet": sheet,
                "at": {"x_nm": 0, "y_nm": 0},
                "text": "Confirm mains isolation",
                "author": "Ada"
            }),
        )
        .unwrap()["comment"]
        .as_str()
        .unwrap()
        .to_owned();
    apply(
        &mut session,
        crate::design_rules::CREATE,
        json!({
            "definition": {
                "name": "Primary clearance",
                "kind": "clearance_nm",
                "scope": {"net_classes": [a]},
                "priority": 0,
                "value_nm": 400_000,
                "enabled": {"live": true, "full": true}
            }
        }),
    );
    let comment_baseline = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(parse_doc(&comment_baseline, ENTRY_POINT)["format"], "pcbcraft-project/79");
    assert!(parse_doc(&comment_baseline, ENTRY_POINT).get("comments").is_none());
    assert!(crate::persistence::project_owns_comments(&comment_baseline[ENTRY_POINT]));

    // Adding an insulation requirement upgrades to /90 with explicit comments: true ownership.
    apply(&mut session, SET_REQUIREMENT, json!({"class_a": a, "class_b": b, "requirement": {"insulation": "reinforced"}}));
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry = parse_doc(&saved, ENTRY_POINT);
    assert_eq!(entry["format"], INSULATION_PROJECT_FORMAT);
    assert_eq!(entry["comments"], true);
    assert!(entry["design_rules"].is_object());
    assert!(crate::persistence::project_owns_comments(&saved[ENTRY_POINT]));
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.review_comments().len(), 1);
    assert_eq!(reopened.design_rules().len(), 1);
    assert_eq!(reopened.insulation_requirements().len(), 1);
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    let packed = encode_packed(session.snapshot().unwrap()).unwrap();
    let unpacked = decode_packed(&packed).unwrap();
    assert_eq!(unpacked.project.review_comments().len(), 1);
    assert_eq!(unpacked.project.design_rules().len(), 1);
    assert_eq!(unpacked.project.insulation_requirements().len(), 1);

    // Explicit `comments: false` in /91 and `comments: true` in /79 are rejected.
    let false_flag = edit_doc(&saved, ENTRY_POINT, |v| v["comments"] = json!(false));
    assert!(!crate::persistence::project_owns_comments(&false_flag[ENTRY_POINT]));
    assert!(decode_documents(&false_flag).is_err());

    let comment_flag_in_79 = edit_doc(&comment_baseline, ENTRY_POINT, |v| v["comments"] = json!(true));
    assert!(decode_documents(&comment_flag_in_79).is_err());

    // A /91 entry without `comments: true` does not own comments/ and refuses comment files.
    let comment_path = format!("comments/{comment_id}.json");
    let unowned = edit_doc(&saved, ENTRY_POINT, |v| {
        v.as_object_mut().unwrap().remove("comments");
    });
    assert!(!crate::persistence::project_owns_comments(&unowned[ENTRY_POINT]));
    assert!(decode_documents(&unowned).unwrap_err().contains(&comment_path));

    // Clearing the insulation requirement drops back cleanly to /79 while preserving comments and rules.
    apply(&mut session, SET_REQUIREMENT, json!({"class_a": a, "class_b": b, "requirement": null}));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), comment_baseline);
}

/// Pairwise insulation requirements compose with substitution-only embedded 3D model storage:
/// saving uses `pcbcraft-project/91`, preserves the embedded substitute asset, refuses `/90`
/// with `insulation_requirements`, and returns to `pcbcraft-project/90` when cleared.
#[test]
fn insulation_composes_with_variant_model_storage() {
    let (mut session, path, _, _) = crate::persistence::embedded_substitution();
    let a = create_class(&mut session, "Primary");
    let b = create_class(&mut session, "Secondary");
    let baseline = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(parse_doc(&baseline, ENTRY_POINT)["format"], crate::persistence::VARIANT_MODEL_STORAGE_PROJECT_FORMAT);

    apply(&mut session, SET_REQUIREMENT, json!({"class_a": a, "class_b": b, "requirement": {"insulation": "basic"}}));
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(parse_doc(&saved, ENTRY_POINT)["format"], INSULATION_PROJECT_FORMAT);
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.insulation_requirements().len(), 1);
    assert_eq!(reopened.asset_payload(&path), Some(baseline[&path].as_slice()));
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    let downgraded = edit_doc(&saved, ENTRY_POINT, |v| v["format"] = json!(crate::persistence::VARIANT_MODEL_STORAGE_PROJECT_FORMAT));
    assert!(decode_documents(&downgraded).unwrap_err().contains("insulation_requirements"));

    apply(&mut session, SET_REQUIREMENT, json!({"class_a": a, "class_b": b, "requirement": null}));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), baseline);
}
