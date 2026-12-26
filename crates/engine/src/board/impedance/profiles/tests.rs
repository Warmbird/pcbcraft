use super::*;
use crate::persistence::{
    CURRENT_BOARD_FORMAT, IMPEDANCE_BOARD_FORMAT, STALE_IMPEDANCE_BOARD_FORMAT, decode_documents, encode_documents, test_board_path,
};

fn fixture() -> (Session, Vec<Uuid>, Value) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":session.revision()})).unwrap();
    let copper: Vec<_> = session.project().unwrap().board_setup().unwrap().copper_stack().map(|row| row.layer).collect();
    let records = json!([
        {"id":Uuid::from_u128(2),"name":"Differential 100","target":{"mode":"differential","nominal_milliohm":100000,"tolerance_milliohm":5000},
         "layers":[{"signal":copper[1],"dimensions":{"width_nm":120000,"gap_nm":140000}}]},
        {"id":Uuid::from_u128(1),"name":"Single-ended 50","target":{"mode":"single_ended","nominal_milliohm":50000,"tolerance_milliohm":2500},
         "layers":[{"signal":copper[3],"dimensions":{"width_nm":180000}},
                   {"signal":copper[0],"dimensions":{"width_nm":150000}}]}
    ]);
    (session, copper, records)
}

fn set(session: &mut Session, profiles: &Value) -> Result<u64, CommandError> {
    session.apply(SET, &json!({"profiles":profiles,"expected_revision":session.revision()}))
}

#[test]
fn single_ended_and_differential_profiles_reopen_with_deterministic_bytes() {
    let (mut s, _, records) = fixture();
    let baseline = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&baseline);
    let board: Value = serde_json::from_slice(&baseline[&path]).unwrap();
    assert_eq!(board["format"], CURRENT_BOARD_FORMAT);
    assert!(board.get("impedance_profiles").is_none());
    set(&mut s, &records).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(saved.iter().filter(|(name, _)| *name != &path).all(|(name, bytes)| baseline.get(name) == Some(bytes)));
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], IMPEDANCE_BOARD_FORMAT);
    assert_eq!(board["impedance_profiles"][0]["id"], records[1]["id"]);
    assert_eq!(board["impedance_profiles"][0]["target"], records[1]["target"]);
    assert_eq!(board["impedance_profiles"][1], records[0]);
    let loaded = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(loaded.clone()).unwrap(), saved);
    let mut reopened = Session::default();
    reopened.open_snapshot(loaded);
    assert_eq!(reopened.inspect()["project"]["boards"][0]["impedance_profiles"], board["impedance_profiles"]);
    let revision = reopened.revision();
    assert_eq!(set(&mut reopened, &records).unwrap(), revision);
    set(&mut reopened, &json!([])).unwrap();
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), baseline);
}

#[test]
fn filled_silkscreen_survives_catalog_edit_reopen_and_clear() {
    use crate::board::setup::LayerPurpose;
    let (mut s, _, records) = fixture();
    let project = s.project().unwrap();
    let target = project.board_target().unwrap();
    let layer = project.board_view(target).unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap().id;
    s.apply(crate::ADD_DRAWING, &json!({"board":target.board,"layer":layer,"points":[{"x_nm":0,"y_nm":0},{"x_nm":1000000,"y_nm":0},{"x_nm":0,"y_nm":1000000}],"closed":true,"filled":true,"expected_revision":s.revision()})).unwrap();
    let baseline = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&baseline);
    assert_eq!(serde_json::from_slice::<Value>(&baseline[&path]).unwrap()["format"], "pcbcraft-board/62");
    set(&mut s, &records).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&combined[&path]).unwrap()["format"], IMPEDANCE_BOARD_FORMAT);
    s.open_snapshot(decode_documents(&combined).unwrap());
    set(&mut s, &json!([])).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), baseline);
}

#[test]
fn dry_run_and_noop_preserve_history_and_apply_is_one_undo() {
    let (mut s, _, records) = fixture();
    let before = s.inspect();
    let revision = s.revision();
    let preview = s.execute(SET, &json!({"profiles":records,"expected_revision":revision,"dry_run":true})).unwrap();
    assert_eq!(preview["changed"], true);
    assert_eq!(preview["before"], json!([]));
    assert_eq!(preview["after"].as_array().unwrap().len(), 2);
    assert_eq!(s.inspect(), before);
    set(&mut s, &records).unwrap();
    assert_eq!(s.inspect()["project"]["boards"][0]["impedance_profiles"], preview["after"]);
    assert!(matches!(s.apply(SET, &json!({"profiles":[],"expected_revision":revision})), Err(CommandError::StaleRevision { .. })));
    s.apply("edit.undo", &json!({})).unwrap();
    let undone = s.inspect();
    assert_eq!(undone["project"], before["project"]);
    assert_eq!(undone["can_redo"], true);
    assert_eq!(set(&mut s, &json!([])).unwrap(), undone["revision"].as_u64().unwrap());
    assert_eq!(s.inspect(), undone);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(s.inspect()["project"]["boards"][0]["impedance_profiles"], preview["after"]);
}

#[test]
fn malformed_or_foreign_records_never_partially_replace_the_catalog() {
    let (mut s, copper, records) = fixture();
    set(&mut s, &records).unwrap();
    let before = s.inspect();
    let apply_invalid = |s: &mut Session, pointer: &str, value: Value, expected: &str| {
        let mut invalid = records.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        let error = set(s, &invalid).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert_eq!(s.inspect(), before);
    };
    apply_invalid(&mut s, "/1/id", records[0]["id"].clone(), "unique");
    apply_invalid(&mut s, "/1/name", json!("DIFFERENTIAL 100"), "unique");
    apply_invalid(&mut s, "/0/target/tolerance_milliohm", json!(100000), "positive");
    apply_invalid(&mut s, "/0/target/mode", json!({"differential":null}), "expected a string");
    apply_invalid(&mut s, "/0/layers/0/signal", json!(Uuid::nil()), "non-nil hyphenated UUID");
    apply_invalid(&mut s, "/0/layers/0/signal", json!(Uuid::from_u128(87)), "must be copper");
    apply_invalid(&mut s, "/1/layers/1/signal", json!(copper[3]), "duplicate signal layer");
    apply_invalid(&mut s, "/0/layers/0/dimensions/gap_nm", json!(0), "positive width");
    apply_invalid(&mut s, "/1/layers/0/dimensions", json!({"width_nm":100000,"gap_nm":100000}), "differential pair");
    let foreign = s.apply(SET, &json!({"board":Uuid::from_u128(87),"profiles":records,"expected_revision":s.revision()}));
    assert!(foreign.is_err());
    assert_eq!(s.inspect(), before);
}

#[test]
fn catalog_names_use_unicode_case_folding_without_changing_stored_spelling() {
    let (mut session, _, mut records) = fixture();
    records[0]["name"] = json!("Straße");
    records[1]["name"] = json!("ς");
    set(&mut session, &records).unwrap();
    let before = session.inspect();
    let names: Vec<_> = session.project().unwrap().impedance_profiles().iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["ς", "Straße"]);
    for (left, right) in [("Σ", "ς"), ("Straße", "STRASSE"), ("Proﬁle 1", "Profile 1")] {
        records[0]["name"] = json!(left);
        records[1]["name"] = json!(right);
        for dry_run in [true, false] {
            let request = json!({"profiles":records,"expected_revision":session.revision(),"dry_run":dry_run});
            assert!(session.execute(SET, &request).unwrap_err().to_string().contains("unique"));
            assert_eq!(session.inspect(), before);
        }
    }
}

#[test]
fn board_setup_cannot_remove_a_declared_signal_layer() {
    let (mut s, _, records) = fixture();
    set(&mut s, &records).unwrap();
    let before = s.inspect();
    let setup = s.project().unwrap().board_setup().unwrap().with_copper_count(2).unwrap();
    let edit = json!({"setup":setup,"expected_revision":s.revision()});
    let error = s.apply(crate::SET_BOARD_SETUP, &edit).unwrap_err().to_string();
    assert!(error.contains("signal layer must be copper"), "{error}");
    assert_eq!(s.inspect(), before);
    let mut renamed = serde_json::to_value(s.project().unwrap().board_setup().unwrap()).unwrap();
    renamed["layers"][0]["name"] = json!("Renamed layer");
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":renamed,"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.inspect()["project"]["boards"][0]["impedance_profiles"], before["project"]["boards"][0]["impedance_profiles"]);
}

#[test]
fn stack_and_profile_edits_invalidate_matching_trials_without_changing_solver_status() {
    let (mut s, copper, mut records) = fixture();
    records[0]["layers"] = json!([]);
    set(&mut s, &records).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    let trial = json!({"board":board,"signal_layer":copper[0],"reference_layers":[copper[1]],
        "topology":"surface_microstrip","mode":"forward","width_nm":150000});
    let estimate = json!({"board":board,"side":"front","width_nm":150000});
    let calculate = super::super::CALCULATE_IMPEDANCE;
    let outer = super::super::ESTIMATE_IMPEDANCE;
    let original = s.execute(calculate, &trial).unwrap();
    let bindings = &original["impedance"]["profile_bindings"];
    assert_eq!(bindings, &json!([{"profile":records[1]["id"],"target":records[1]["target"],"profile_stale":false}]));
    assert_eq!(&s.execute(outer, &estimate).unwrap()["impedance"]["profile_bindings"], bindings);
    let mut setup = json!(s.project().unwrap().board_setup().unwrap());
    setup["stackup"]["strata"][1]["thickness_nm"] = json!(230000);
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let report = s.execute(calculate, &trial).unwrap();
    assert_eq!(report["impedance"]["profile_bindings"][0]["profile_stale"], true);
    assert_eq!(report["impedance"]["status"], original["impedance"]["status"]);
    assert!(!s.project().unwrap().impedance_profiles()[1].is_stale());

    // Correcting the declared width after a stack edit clears stale status under the same UUID.
    records[1]["layers"][1]["dimensions"]["width_nm"] = json!(160000);
    set(&mut s, &records).unwrap();
    assert!(!s.project().unwrap().impedance_profiles()[0].is_stale());
    assert_eq!(s.project().unwrap().impedance_profiles()[0].id, Uuid::from_u128(1));
    assert!(s.execute(outer, &estimate).unwrap()["impedance"].get("profile_bindings").is_none());

    // Editing the target on a layer-bearing profile without updating layers or reviewing marks it stale.
    records[1]["target"]["nominal_milliohm"] = json!(55000);
    set(&mut s, &records).unwrap();
    assert!(s.project().unwrap().impedance_profiles()[0].is_stale());

    // Passing review_profiles clears stale status under the same UUID without changing dimensions.
    s.apply(SET, &json!({"profiles":records,"review_profiles":[records[1]["id"]],"expected_revision":s.revision()})).unwrap();
    assert!(!s.project().unwrap().impedance_profiles()[0].is_stale());

    // Adding the first signal layer to a target-only profile leaves it current.
    records[0]["layers"] = json!([{"signal":copper[1],"dimensions":{"width_nm":120000,"gap_nm":140000}}]);
    set(&mut s, &records).unwrap();
    assert!(!s.project().unwrap().impedance_profiles()[1].is_stale());
}

#[test]
fn bound_calculation_tracks_stack_fingerprint_and_relevant_stack_edits() {
    let (mut s, copper, mut records) = fixture();
    let board = s.project().unwrap().board_target().unwrap().board;
    let trial = json!({"board":board,"signal_layer":copper[0],"reference_layers":[copper[1]],
        "topology":"surface_microstrip","mode":"forward","width_nm":150000});
    let calc_report = s.execute(super::super::CALCULATE_IMPEDANCE, &trial).unwrap();
    let status = calc_report["impedance"]["status"].clone();
    let method = calc_report["impedance"]["method"]["name"].clone();
    let mut bound_calc = json!({
        "status": status,
        "method": method,
        "topology": "surface_microstrip",
        "reference_layers": [copper[1]]
    });
    if let Some(z0_ohms) = calc_report["impedance"]["estimate"]["z0_ohms"].as_f64() {
        bound_calc["z0_milliohm"] = json!((z0_ohms * 1000.0).round() as u32);
    }
    records[1]["layers"][1]["calculation"] = bound_calc.clone();

    // Authored stack_fingerprint is read-only and refused.
    let mut forged = records.clone();
    forged[1]["layers"][1]["calculation"]["stack_fingerprint"] = json!("a".repeat(64));
    assert!(set(&mut s, &forged).is_err());

    // A method label and a caller-supplied status cannot turn missing input into a qualification.
    let mut qualified = records.clone();
    qualified[1]["layers"][1]["calculation"]["status"] = json!("qualified");
    qualified[1]["layers"][1]["calculation"]["z0_milliohm"] = json!(50000);
    assert!(set(&mut s, &qualified).unwrap_err().to_string().contains("must match the board-stack forward result"));
    let mut missing_dimensions = records.clone();
    missing_dimensions[1]["layers"][1].as_object_mut().unwrap().remove("dimensions");
    assert!(set(&mut s, &missing_dimensions).is_err());
    assert!(s.project().unwrap().impedance_profiles().is_empty());

    // Valid bound calculation persists under board/103 with engine-computed stack_fingerprint.
    set(&mut s, &records).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&saved);
    let board_doc: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board_doc["format"], STALE_IMPEDANCE_BOARD_FORMAT);
    let row = board_doc["impedance_profiles"][0]["layers"].as_array().unwrap().iter().find(|r| r["signal"] == json!(copper[0])).unwrap();
    let fp = row["calculation"]["stack_fingerprint"].as_str().unwrap().to_string();
    assert_eq!(fp.len(), 64);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    // Matching trial reports current bound calculation and non-stale profile.
    let before_edit = s.execute(super::super::CALCULATE_IMPEDANCE, &trial).unwrap();
    let binding = &before_edit["impedance"]["profile_bindings"][0];
    assert_eq!(binding["profile_stale"], false);
    assert_eq!(binding["bound_calculation_status"], status);
    assert_eq!(binding["bound_calculation_current"], true);

    // Role-only and base_copper-only copper edits do NOT invalidate profiles or bound calculations.
    for (field, value) in [("role", json!("mixed")), ("base_copper", json!({"thickness_nm": 17500}))] {
        let mut setup = json!(s.project().unwrap().board_setup().unwrap());
        setup["stackup"]["strata"][0][field] = value;
        let preview = s.execute(crate::PREVIEW_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
        assert_eq!(preview["board_setup_preview"]["changes"]["stale_impedance_profiles"], json!([]));
        s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
        assert!(!s.project().unwrap().impedance_profiles()[0].is_stale());
        assert!(!s.project().unwrap().impedance_profiles()[1].is_stale());
        let report = s.execute(super::super::CALCULATE_IMPEDANCE, &trial).unwrap();
        assert_eq!(report["impedance"]["profile_bindings"][0]["bound_calculation_current"], true);
    }

    // Dielectric thickness edit marks profiles stale and makes the bound calculation fingerprint non-current.
    let mut setup2 = json!(s.project().unwrap().board_setup().unwrap());
    setup2["stackup"]["strata"][1]["thickness_nm"] = json!(240_000);
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup2,"expected_revision":s.revision()})).unwrap();
    assert!(s.project().unwrap().impedance_profiles()[0].is_stale());
    let after_edit = s.execute(super::super::CALCULATE_IMPEDANCE, &trial).unwrap();
    let binding_after = &after_edit["impedance"]["profile_bindings"][0];
    assert_eq!(binding_after["profile_stale"], true);
    assert_eq!(binding_after["bound_calculation_current"], false);
    assert_eq!(after_edit["impedance"]["status"], before_edit["impedance"]["status"]);

    // A separately edited document cannot suppress the warning by omitting the profile status.
    let mut altered = saved;
    let mut resized = board_doc.clone();
    let rows = resized["impedance_profiles"][0]["layers"].as_array_mut().unwrap();
    let bound = rows.iter_mut().find(|row| row.get("calculation").is_some()).unwrap();
    bound["dimensions"]["width_nm"] = json!(160_000);
    altered.insert(path.clone(), serde_json::to_vec(&resized).unwrap());
    assert!(decode_documents(&altered).unwrap().impedance_profiles()[0].is_stale());
    let mut changed_board = board_doc;
    changed_board["setup"] = setup2;
    altered.insert(path, serde_json::to_vec(&changed_board).unwrap());
    assert!(decode_documents(&altered).unwrap().impedance_profiles()[0].is_stale());

    // Re-reviewing refreshes the stack_fingerprint and clears stale under the same UUID.
    s.apply(SET, &json!({"profiles":records,"review_profiles":[records[1]["id"]],"expected_revision":s.revision()})).unwrap();
    assert!(!s.project().unwrap().impedance_profiles()[0].is_stale());
    let after_review = s.execute(super::super::CALCULATE_IMPEDANCE, &trial).unwrap();
    assert_eq!(after_review["impedance"]["profile_bindings"][0]["profile_stale"], false);
    assert_eq!(after_review["impedance"]["profile_bindings"][0]["bound_calculation_current"], true);
}

#[test]
fn cover_change_only_flags_the_exposed_signal_and_round_trips_without_class_bindings() {
    let (mut s, _, records) = fixture();
    set(&mut s, &records).unwrap();
    let mut setup = json!(s.project().unwrap().board_setup().unwrap());
    setup["stackup"]["front_solder_mask"] = json!({"thickness_nm":15000,"dk_millionths":3800000});
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(decode_documents(&saved).unwrap());
    let profiles = s.project().unwrap().impedance_profiles();
    assert!(profiles[0].is_stale());
    assert!(!profiles[1].is_stale());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

#[test]
fn persisted_profiles_require_the_new_header_and_a_nonempty_valid_catalog() {
    let (mut s, _, records) = fixture();
    set(&mut s, &records).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&saved);
    let original: Value = serde_json::from_slice(&saved[&path]).unwrap();
    let check = |mutate: &dyn Fn(&mut Value), expected: &str| {
        let mut board = original.clone();
        mutate(&mut board);
        let mut malformed = saved.clone();
        malformed.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        let error = decode_documents(&malformed).unwrap_err();
        assert!(error.contains(expected), "{error}");
    };
    check(&|board| board["format"] = json!(CURRENT_BOARD_FORMAT), IMPEDANCE_BOARD_FORMAT);
    check(&|board| board["impedance_profiles"] = json!([]), "nonempty array");
    check(
        &|board| {
            board.as_object_mut().unwrap().remove("impedance_profiles");
        },
        "nonempty array",
    );
    check(
        &|board| {
            board.as_object_mut().unwrap().remove("setup");
        },
        "require board setup",
    );
    check(&|board| board["format"] = json!(STALE_IMPEDANCE_BOARD_FORMAT), "requires stale status");
    check(&|board| board["impedance_profiles"][0]["status"] = json!("stale"), "stale impedance profiles or bound calculations require");
    check(&|board| board["impedance_profiles"][0]["status"] = json!("verified"), "unknown variant");
    check(&|board| board["impedance_profiles"][1]["layers"][0]["signal"] = json!(Uuid::nil()), "non-nil hyphenated UUID");
}

#[test]
fn positional_records_and_independent_reference_assignments_are_rejected_at_both_boundaries() {
    let (mut session, copper, records) = fixture();
    set(&mut session, &records).unwrap();
    let before = session.inspect();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let path = test_board_path(&saved);
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    let profile = &board["impedance_profiles"][1];
    let layer = &profile["layers"][0];
    for (pointer, replacement) in [
        ("/1", json!([profile["id"], profile["name"], profile["target"], profile["layers"]])),
        ("/1/target", json!(["differential", 100000, 5000])),
        ("/1/layers/0", json!([layer["signal"], layer["dimensions"]])),
        ("/1/layers/0/dimensions", json!([120000, 140000])),
        ("/1/layers/0", json!({"signal":copper[1],"reference_above":copper[0]})),
        ("/1/layers/0", json!({"signal":copper[1],"reference_below":copper[2]})),
    ] {
        let mut malformed = board.clone();
        let profiles = &mut malformed["impedance_profiles"];
        *profiles.pointer_mut(pointer).unwrap() = replacement;
        for dry_run in [true, false] {
            let request = json!({"profiles":profiles,"expected_revision":session.revision(),"dry_run":dry_run});
            assert!(session.execute(SET, &request).is_err(), "{request}");
            assert_eq!(session.inspect(), before);
        }
        let mut documents = saved.clone();
        documents.insert(path.clone(), serde_json::to_vec(&malformed).unwrap());
        assert!(decode_documents(&documents).is_err(), "{malformed}");
    }
}

#[test]
fn typed_record_decoding_preserves_duplicate_field_errors() {
    let error = serde_json::from_str::<Dimensions>(r#"{"width_nm":1,"width_nm":2}"#).unwrap_err();
    assert!(error.to_string().contains("duplicate field"), "{error}");
}

#[test]
fn command_and_contract_cover_profile_text_uuid_and_integer_tokens() {
    let (mut s, _, records) = fixture();
    let published = crate::command(SET).unwrap().to_json();
    let variants = published["params"]["properties"]["profiles"]["items"]["oneOf"].as_array().unwrap();
    assert_eq!(variants.len(), 2);
    for (variant, (mode, differential)) in variants.iter().zip([("single_ended", false), ("differential", true)]) {
        let profile = &variant["properties"];
        assert!(profile["name"]["pattern"].as_str().is_some_and(|s| s.contains(r"\u00A0")));
        assert!(profile["name"]["not"]["pattern"].is_string());
        assert_eq!(profile["id"]["not"]["const"], json!(Uuid::nil()));
        assert_eq!(profile["classes"]["uniqueItems"], true);
        assert_eq!(profile["classes"]["items"]["not"], profile["id"]["not"]);
        let row = &profile["layers"]["items"]["properties"];
        assert_eq!(row["signal"], profile["id"]);
        assert_eq!(row.as_object().unwrap().len(), 3);
        assert!(row.get("calculation").is_some());
        let target = &profile["target"]["properties"];
        assert_eq!(target["mode"]["const"], mode);
        let nominal = &target["nominal_milliohm"];
        assert_eq!(nominal["type"], "integer");
        assert_eq!(nominal["maximum"], json!(u32::MAX));
        assert!(nominal["description"].as_str().is_some_and(|s| s.contains("integer JSON token")));
        let tolerance = &target["tolerance_milliohm"];
        assert_eq!(tolerance["type"], "integer");
        assert_eq!(tolerance["maximum"], json!(u32::MAX / 2));
        assert!(tolerance["description"].as_str().is_some_and(|s| s.contains("integer JSON token")));
        let dimensions = &profile["layers"]["items"]["properties"]["dimensions"];
        if differential {
            assert_eq!(dimensions["required"], json!(["width_nm", "gap_nm"]));
            assert!(dimensions["properties"].get("gap_nm").is_some());
        } else {
            assert_eq!(dimensions["required"], json!(["width_nm"]));
            assert!(dimensions["properties"].get("gap_nm").is_none());
        }
    }
    let before = s.inspect();
    for (field, value) in [
        ("/1/name", json!(" Target 50 ")),
        ("/1/name", json!("Target 50\u{00a0}")),
        ("/1/name", json!("Target\u{0085}50")),
        ("/1/id", json!(Uuid::nil())),
        ("/1/id", json!("00000000000000000000000000000001")),
        ("/1/target/nominal_milliohm", serde_json::from_str("50000.0").unwrap()),
        ("/1/target/nominal_milliohm", serde_json::from_str("5e4").unwrap()),
        ("/1/layers/0/dimensions", json!({"width_nm":180000,"gap_nm":100000})),
        ("/0/layers/0/dimensions", json!({"width_nm":120000})),
        ("/0/target", json!({"mode":"differential","nominal_milliohm":u32::MAX,"tolerance_milliohm":u32::MAX / 2 + 1})),
        ("/1/target", json!({"mode":"single_ended","nominal_milliohm":u32::MAX,"tolerance_milliohm":u32::MAX})),
    ] {
        let mut invalid = records.clone();
        *invalid.pointer_mut(field).unwrap() = value;
        for dry_run in [true, false] {
            assert!(s.execute(SET, &json!({"profiles":invalid,"expected_revision":s.revision(),"dry_run":dry_run})).is_err(), "{field}");
            assert_eq!(s.inspect(), before);
        }
    }
    for classes in [json!(null), json!([null]), json!([Uuid::nil()]), json!(["00000000000000000000000000000001"])] {
        let mut invalid = records.clone();
        invalid[1]["classes"] = classes.clone();
        for dry_run in [true, false] {
            assert!(s.execute(SET, &json!({"profiles":invalid,"expected_revision":s.revision(),"dry_run":dry_run})).is_err(), "{classes}");
            assert_eq!(s.inspect(), before);
        }
    }
    let mut valid = records;
    valid[1]["name"] = json!("Café\u{00a0}50");
    valid[1]["id"] = json!("00000000-0000-0000-0000-0000000000AF");
    valid[1]["target"]["nominal_milliohm"] = json!(u32::MAX / 2 + 1);
    valid[1]["target"]["tolerance_milliohm"] = json!(u32::MAX / 2);
    let params = json!({"profiles":valid,"expected_revision":s.revision()});
    assert_eq!(s.execute(SET, &params).unwrap()["changed"], true);
}

#[test]
fn prepared_profile_refusals_cannot_change_history_or_move_between_sessions() {
    let (mut session, _, profiles) = fixture();
    let before = session.inspect();
    let snapshot = session.snapshot().unwrap();
    let params = json!({"profiles":profiles,"expected_revision":session.revision()});
    let mut canceled = session.prepare_impedance_profiles(params.clone()).unwrap();
    assert!(!canceled.step(1));
    drop(canceled);
    let prepared = session.prepare_impedance_profiles(params.clone()).unwrap().finish().unwrap();
    let refused = session.commit_impedance_profiles(prepared, || Err(CommandError::Unavailable("grant denied".into())));
    assert_eq!(refused.unwrap_err().to_string(), CommandError::Unavailable("grant denied".into()).to_string());
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.inspect(), before);
    let prepared = session.prepare_impedance_profiles(params).unwrap().finish().unwrap();
    let mut other = Session::default();
    other.open_snapshot(snapshot);
    let other_before = other.inspect();
    assert!(matches!(
        other.commit_impedance_profiles(prepared, || -> Result<(), CommandError> { panic!("foreign source asked for a grant") }),
        Err(CommandError::StaleRevision { .. })
    ));
    assert_eq!(other.inspect(), other_before);
}

#[test]
fn teardrop_board_profile_preparation_yields_and_skips_unchanged_teardrop_validation() {
    use crate::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA,
        board::{
            setup::LayerPurpose,
            teardrop::{EDIT_TEARDROPS, Length, Parameters, Record, VALIDATE_CALLS},
        },
        schematic::Point,
    };

    let (mut s, copper, records) = fixture();
    let target = s.project().unwrap().board_target().unwrap();
    let outline =
        s.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [(-5_000_000, -5_000_000), (25_000_000, -5_000_000), (25_000_000, 25_000_000), (-5_000_000, 25_000_000)]
        .map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    s.apply(ADD_DRAWING, &json!({"board":target.board,"layer":outline,"points":corners,"closed":true,"expected_revision":s.revision()})).unwrap();
    for i in 0..3_i64 {
        let y_nm = i * 4_000_000;
        let center = Point { x_nm: 2_000_000, y_nm };
        let outer = Point { x_nm: 8_000_000, y_nm };
        s.apply(ADD_VIA, &json!({"at":center,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
        s.apply(ADD_TRACKS, &json!({"layer":copper[0],"width_nm":100_000,"points":[center,outer],"expected_revision":s.revision()})).unwrap();
    }
    let add: Vec<_> = {
        let board = s.project().unwrap().board_view(target).unwrap();
        let params = Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None };
        board
            .vias()
            .iter()
            .enumerate()
            .map(|(i, via)| {
                let track = board.tracks().iter().find(|track| track.start == via.at).unwrap();
                Record { id: Uuid::from_u128(100 + i as u128), via: via.id, track: track.id, parameters: params }
            })
            .collect()
    };
    let applied = s
        .execute(EDIT_TEARDROPS, &json!({"board":target.board,"expected_revision":s.revision(),"edits":{"add":add,"remove":[]},"dry_run":false}))
        .unwrap();
    assert_eq!(applied["teardrops"]["added"].as_array().unwrap().len(), 3);
    assert!(applied["teardrops"]["rejected"].as_array().unwrap().is_empty());

    let before = s.inspect();
    let before_snapshot = s.snapshot().unwrap();
    let params = json!({"profiles":records,"expected_revision":s.revision()});
    VALIDATE_CALLS.with(|calls| calls.set(0));

    let mut canceled = s.prepare_impedance_profiles(params.clone()).unwrap();
    assert!(!canceled.step(1));
    assert!(canceled.take_result().unwrap().is_none());
    drop(canceled);
    assert!(Arc::ptr_eq(&before_snapshot, &s.snapshot().unwrap()));
    assert_eq!(s.inspect(), before);

    let mut job = s.prepare_impedance_profiles(params).unwrap();
    let mut steps = 0usize;
    while !job.step(1) {
        steps += 1;
    }
    assert!(steps >= 10, "expected cooperative per-record yielding, got {steps} steps");
    assert_eq!(VALIDATE_CALLS.with(|calls| calls.get()), 0, "ProfileJob must not re-validate unchanged teardrops");
    let prepared = job.take_result().unwrap().expect("completed job must yield PreparedProfiles");
    assert!(job.take_result().unwrap().is_none());
    assert!(prepared.is_effectful());
    s.commit_impedance_profiles(prepared, || Ok::<_, CommandError>(())).unwrap();
    assert_eq!(s.project().unwrap().board_view(target).unwrap().teardrops().len(), 3);
    assert_eq!(s.project().unwrap().impedance_profiles().len(), 2);

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(VALIDATE_CALLS.with(|calls| calls.get()) > 0, "encode_documents must still validate teardrops");
    let reloaded = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reloaded).unwrap(), saved);

    let mut invalid = records;
    invalid[0]["layers"][0]["signal"] = json!(Uuid::from_u128(999));
    let mut failed = s.prepare_impedance_profiles(json!({"profiles":invalid,"expected_revision":s.revision()})).unwrap();
    while !failed.step(1) {}
    assert!(matches!(failed.take_result(), Err(CommandError::InvalidParams(_))));
    assert!(failed.take_result().unwrap().is_none());
}

#[test]
fn retained_pad_override_format_survives_catalog_reopen_and_clear() {
    use crate::board::padstack::SET_PAD_PROPERTIES;

    let (mut s, _, records) = fixture();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbol = s.project().unwrap().symbols().last().unwrap().id();
    s.apply(
        crate::PLACE_FOOTPRINT,
        &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    let target = s.project().unwrap().board_target().unwrap();
    let footprint = s.project().unwrap().board_view(target).unwrap().footprints().next().unwrap().id;
    let mut properties = s.project().unwrap().board_view(target).unwrap().pad_properties(&footprint, "1").unwrap().effective.clone();
    properties.width_nm += 30_000;
    s.apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":properties,"expected_revision":s.revision()})).unwrap();
    let overridden_60 = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&overridden_60);
    assert_eq!(serde_json::from_slice::<Value>(&overridden_60[&path]).unwrap()["format"], "pcbcraft-board/60");

    // Resetting the last pad override keeps pcbcraft-board/60 without any stored pad_overrides.
    s.apply(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":null,"expected_revision":s.revision()})).unwrap();
    let baseline_60 = encode_documents(s.snapshot().unwrap()).unwrap();
    let base_board: Value = serde_json::from_slice(&baseline_60[&path]).unwrap();
    assert_eq!(base_board["format"], "pcbcraft-board/60");
    assert!(base_board.get("pad_override_format").is_none());

    // Adding impedance profiles upgrades to IMPEDANCE_BOARD_FORMAT and retains the sticky /60 bit across reopen.
    set(&mut s, &records).unwrap();
    let with_profiles = encode_documents(s.snapshot().unwrap()).unwrap();
    let profile_board: Value = serde_json::from_slice(&with_profiles[&path]).unwrap();
    assert_eq!(profile_board["format"], IMPEDANCE_BOARD_FORMAT);
    assert_eq!(profile_board["pad_override_format"], json!(true));
    let reloaded = decode_documents(&with_profiles).unwrap();
    assert_eq!(encode_documents(reloaded.clone()).unwrap(), with_profiles);

    // Clearing the catalog on the reopened board restores the exact pre-catalog /60 bytes.
    let mut reopened = Session::default();
    reopened.open_snapshot(reloaded);
    set(&mut reopened, &json!([])).unwrap();
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), baseline_60);

    // Reject non-canonical pad_override_format flags on IMPEDANCE_BOARD_FORMAT and earlier formats.
    let mut false_flag = with_profiles.clone();
    let mut board = profile_board.clone();
    board["pad_override_format"] = json!(false);
    false_flag.insert(path.clone(), serde_json::to_vec(&board).unwrap());
    assert!(decode_documents(&false_flag).unwrap_err().contains("pad_override_format"));

    let mut on_60 = baseline_60.clone();
    let mut board = base_board;
    board["pad_override_format"] = json!(true);
    on_60.insert(path.clone(), serde_json::to_vec(&board).unwrap());
    assert!(decode_documents(&on_60).unwrap_err().contains("pad_override_format"));

    // Reject pad_override_format: true when actual pad_overrides are also present on IMPEDANCE_BOARD_FORMAT.
    let mut with_override = Session::default();
    with_override.open_snapshot(decode_documents(&overridden_60).unwrap());
    set(&mut with_override, &records).unwrap();
    let overridden_profiles = encode_documents(with_override.snapshot().unwrap()).unwrap();
    let mut overridden_board: Value = serde_json::from_slice(&overridden_profiles[&path]).unwrap();
    assert_eq!(overridden_board["format"], IMPEDANCE_BOARD_FORMAT);
    assert!(overridden_board.get("pad_override_format").is_none());
    overridden_board["pad_override_format"] = json!(true);
    let mut redundant = overridden_profiles;
    redundant.insert(path, serde_json::to_vec(&overridden_board).unwrap());
    assert!(decode_documents(&redundant).unwrap_err().contains("pad_override_format"));
}

fn add_board_text(s: &mut Session) {
    use crate::board::setup::LayerPurpose;
    let target = s.project().unwrap().board_target().unwrap();
    let layer = s.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap().id;
    let text = json!({
        "content": "REV B 50R",
        "height_nm": 1_200_000,
        "width_nm": 1_000_000,
        "rotation_mdeg": 90_000,
        "horizontal": "middle",
        "vertical": "middle",
        "mirrored": false,
    });
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "board": target.board,
            "layer": layer,
            "points": [{"x_nm": 2_000_000, "y_nm": 3_000_000}],
            "closed": false,
            "stroke_nm": 150_000,
            "text": text,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
}

#[test]
fn board_text_survives_catalog_edit_reopen_and_clear() {
    let (mut s, _, records) = fixture();
    add_board_text(&mut s);
    let target = s.project().unwrap().board_target().unwrap();
    let baseline = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&baseline);
    assert_eq!(serde_json::from_slice::<Value>(&baseline[&path]).unwrap()["format"], "pcbcraft-board/65");
    let before_text = s.project().unwrap().board_view(target).unwrap().drawings()[0].text.clone();
    assert!(before_text.is_some());

    // Prepare and commit via the cooperative ProfileJob path so copy_board preserves Drawing::text.
    let prepared = s.prepare_impedance_profiles(json!({"profiles": records, "expected_revision": s.revision()})).unwrap().finish().unwrap();
    s.commit_impedance_profiles(prepared, || Ok::<_, CommandError>(())).unwrap();
    assert_eq!(s.project().unwrap().board_view(target).unwrap().drawings()[0].text, before_text);

    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&combined[&path]).unwrap()["format"], IMPEDANCE_BOARD_FORMAT);
    let reloaded = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reloaded.clone()).unwrap(), combined);
    assert_eq!(reloaded.board_view(target).unwrap().drawings()[0].text, before_text);

    // Format 65 still rejects a board without text drawings, and earlier formats still reject text.
    let mut empty_65 = baseline.clone();
    let mut board_65: Value = serde_json::from_slice(&empty_65[&path]).unwrap();
    board_65.as_object_mut().unwrap().remove("graphics");
    empty_65.insert(path.clone(), serde_json::to_vec(&board_65).unwrap());
    assert!(decode_documents(&empty_65).unwrap_err().contains("format 65 requires a text drawing"));

    let mut text_on_64 = baseline.clone();
    let mut board_64: Value = serde_json::from_slice(&text_on_64[&path]).unwrap();
    board_64["format"] = json!("pcbcraft-board/64");
    text_on_64.insert(path, serde_json::to_vec(&board_64).unwrap());
    assert!(decode_documents(&text_on_64).unwrap_err().contains("text requires board format 65 or later"));

    // Clearing the impedance catalog on the reopened board restores exact pre-catalog /65 bytes.
    let mut reopened = Session::default();
    reopened.open_snapshot(reloaded);
    set(&mut reopened, &json!([])).unwrap();
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), baseline);
}

#[test]
fn pour_keepout_survives_catalog_edit_reopen_and_clear() {
    use crate::{board::zones::PourKeepout, schematic::Point};

    let (mut s, copper, records) = fixture();
    let mut project = s.project().unwrap().clone();
    Arc::make_mut(&mut project.board).pour_keepouts.push(PourKeepout {
        name: "Antenna keepout".into(),
        layers: vec![copper[0]],
        points: vec![
            Point { x_nm: 0, y_nm: 0 },
            Point { x_nm: 4_000_000, y_nm: 0 },
            Point { x_nm: 4_000_000, y_nm: 4_000_000 },
            Point { x_nm: 0, y_nm: 4_000_000 },
        ],
        holes: Vec::new(),
    });
    s.open_snapshot(Arc::new(project));
    let baseline = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&baseline);
    assert_eq!(serde_json::from_slice::<Value>(&baseline[&path]).unwrap()["format"], "pcbcraft-board/64");
    set(&mut s, &records).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&combined[&path]).unwrap()["format"], IMPEDANCE_BOARD_FORMAT);
    let reloaded = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reloaded.clone()).unwrap(), combined);
    s.open_snapshot(reloaded);
    set(&mut s, &json!([])).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), baseline);
}

#[test]
fn ordinary_graphic_edit_on_profile_board_skips_synchronous_board_size_count() {
    use crate::{board::setup::LayerPurpose, persistence::BOARD_SIZE_CHECK_CALLS};

    let (mut s, _, records) = fixture();
    let target = s.project().unwrap().board_target().unwrap();
    let layer = s.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap().id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({
            "board": target.board,
            "layer": layer,
            "points": [{"x_nm":0,"y_nm":0},{"x_nm":1000000,"y_nm":0},{"x_nm":0,"y_nm":1000000}],
            "closed": true,
            "filled": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    set(&mut s, &records).unwrap();

    let mut graphic = s.project().unwrap().board_view(target).unwrap().drawings()[0].clone();
    graphic.points[1].x_nm += 500_000;
    BOARD_SIZE_CHECK_CALLS.with(|calls| calls.set(0));
    s.apply(
        crate::SET_DRAWING,
        &json!({"drawing":graphic.id,"points":graphic.points,"closed":graphic.closed,"filled":graphic.filled,"expected_revision":s.revision()}),
    )
    .unwrap();
    assert_eq!(
        BOARD_SIZE_CHECK_CALLS.with(|calls| calls.get()),
        0,
        "ordinary graphic edit on a profile board must not force synchronous whole-board size counting"
    );
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reloaded = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reloaded).unwrap(), saved);
}

#[test]
fn profile_edit_still_enforces_the_native_board_document_budget() {
    use crate::{
        board::track::{capacity_tests::fill_board_to_slack, tests::routed_fixture},
        persistence::MAX_DOCUMENT_BYTES,
    };

    let mut s = routed_fixture();
    let records = json!([{"id":Uuid::from_u128(1),"name":"Single-ended 50","layers":[],
        "target":{"mode":"single_ended","nominal_milliohm":50000,"tolerance_milliohm":2500}}]);
    let mut project = s.project().unwrap().clone();
    let path = project.board_document_path().unwrap();
    fill_board_to_slack(&mut project, 32);
    let saved = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(saved[&path].len(), MAX_DOCUMENT_BYTES - 32);
    let limit = format!("board document exceeds the {} MiB limit", MAX_DOCUMENT_BYTES >> 20);

    s.open_snapshot(decode_documents(&saved).unwrap());
    let before = s.inspect();
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    for dry_run in [true, false] {
        let error = s.execute(SET, &json!({"profiles":records,"expected_revision":revision,"dry_run":dry_run})).unwrap_err();
        assert!(matches!(&error, CommandError::InvalidParams(reason) if reason.contains(&limit)), "{error:?}");
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
        assert_eq!(s.inspect(), before);
    }
}

mod bindings {
    //! Net classes bound to a profile route with its declared width on each layer, through the
    //! ordinary command boundary and the production native codecs.
    use super::*;
    use crate::board::track::tests::view;
    use crate::nets::{Anchor, AnchorKind, ClassTarget};
    use crate::persistence::IMPEDANCE_BINDING_BOARD_FORMAT;
    use crate::schematic::Point;

    const PREFERRED: i64 = 200_000;

    fn apply(session: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params)
    }

    /// A routed four-layer board with one class assigned to the first resistor's terminal 1.
    fn routed() -> (Session, Vec<Uuid>, Uuid) {
        let mut session = crate::board::ratsnest::tests::fixture();
        let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
        apply(&mut session, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[1],"terminal":"2"},"to":{"symbol":symbols[2],"terminal":"2"}}))
            .unwrap();
        apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":4,"resolve_existing_footprints":true})).unwrap();
        apply(&mut session, crate::board::update::INITIALIZE_BASELINE, json!({})).unwrap();
        let copper: Vec<_> = session.project().unwrap().board_setup().unwrap().copper_stack().map(|row| row.layer).collect();
        let class = new_class(&mut session, "Pair");
        assign(&mut session, &[class]);
        (session, copper, class)
    }

    fn new_class(session: &mut Session, name: &str) -> Uuid {
        new_class_with_rules(session, name, json!({"min_track_width_nm":100000,"preferred_track_width_nm":PREFERRED}))
    }

    fn new_class_with_rules(session: &mut Session, name: &str, rules: Value) -> Uuid {
        let before: BTreeSet<_> = session.project().unwrap().net_classes().definitions.iter().map(|class| class.id).collect();
        apply(session, crate::net_classes::CREATE, json!({"name":name,"rules":rules})).unwrap();
        session.project().unwrap().net_classes().definitions.iter().find(|class| !before.contains(&class.id)).unwrap().id
    }

    fn assign(session: &mut Session, classes: &[Uuid]) {
        let component = *session.project().unwrap().components.keys().next().unwrap();
        assign_terminal_one(session, component, classes);
    }

    fn assign_terminal_one(session: &mut Session, component: u64, classes: &[Uuid]) {
        let project = session.project().unwrap();
        let anchor = Anchor {
            kind: AnchorKind::Terminal,
            project: project.id,
            scope: project.net_scope(),
            occurrence: Uuid::nil(),
            object: component,
            terminal: "1".into(),
        };
        apply(session, crate::nets::SET_CLASSES, json!({"target":ClassTarget::Derived{anchor},"classes":classes})).unwrap();
    }

    /// The real pad center of the classified terminal.
    fn start(session: &Session) -> Point {
        let project = session.project().unwrap();
        let component = *project.components.keys().next().unwrap();
        let terminal = project.component_terminal(component, "1").unwrap();
        project.board.pad_position(project.pad_for_terminal(terminal).unwrap()).unwrap()
    }

    /// One differential profile with declared widths on L1 and L3 only.
    fn profile(copper: &[Uuid], classes: Option<Vec<Uuid>>) -> Value {
        let mut record = json!({"id":Uuid::from_u128(5),"name":"Pair 90","target":{"mode":"differential","nominal_milliohm":90000,"tolerance_milliohm":9000},
            "layers":[{"signal":copper[0],"dimensions":{"width_nm":190000,"gap_nm":160000}},
                      {"signal":copper[2],"dimensions":{"width_nm":160000,"gap_nm":180000}}]});
        if let Some(classes) = classes {
            record["classes"] = json!(classes);
        }
        record
    }

    /// Up from the pad on L1, across on L3, then up again on L4, without a width.
    fn route(session: &mut Session, copper: &[Uuid], width: Option<i64>) -> Result<Vec<(Uuid, i64)>, CommandError> {
        let at = start(session);
        let a = Point { x_nm: at.x_nm, y_nm: at.y_nm + 2_000_000 };
        let b = Point { x_nm: a.x_nm + 3_000_000, y_nm: a.y_nm };
        let c = Point { x_nm: b.x_nm, y_nm: b.y_nm + 2_000_000 };
        let before: BTreeSet<_> = view(session).tracks().iter().map(|track| track.id).collect();
        let mut params = json!({"layer":copper[0],"points":[at,a,b,c],"layer_changes":[{"at":1,"layer":copper[2]},{"at":2,"layer":copper[3]}],
            "via_diameter_nm":600000,"via_drill_nm":300000});
        if let Some(width) = width {
            params["width_nm"] = json!(width);
        }
        apply(session, crate::ADD_TRACKS, params)?;
        let mut added: Vec<_> = view(session)
            .tracks()
            .iter()
            .filter(|track| !before.contains(&track.id))
            .map(|track| (track.start, track.layer, track.width_nm))
            .collect();
        added.sort_by_key(|(start, ..)| (start.y_nm, start.x_nm));
        Ok(added.into_iter().map(|(_, layer, width)| (layer, width)).collect())
    }

    #[test]
    fn pickup_enriches_only_the_contacted_net() {
        let mut session = crate::board::ratsnest::tests::fixture();
        let mut unrelated = Vec::new();
        // Separate two-terminal nets with the same class. Their membership matters for
        // clearance, but their profiles have no bearing on a pickup at the original pad.
        for row in 1..=12 {
            let mut pins = Vec::new();
            for x in [0, 10_000_000] {
                apply(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":x,"y_nm":row * 10_000_000})).unwrap();
                let symbol = session.project().unwrap().symbols.last().unwrap();
                pins.push((symbol.id(), symbol.component));
            }
            apply(&mut session, crate::CONNECT_PINS, json!({"from":{"symbol":pins[0].0,"terminal":"1"},"to":{"symbol":pins[1].0,"terminal":"1"}}))
                .unwrap();
            unrelated.push(pins[0].1);
        }
        apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":4,"resolve_existing_footprints":true})).unwrap();
        let copper: Vec<_> = session.project().unwrap().board_setup().unwrap().copper_stack().map(|row| row.layer).collect();
        let class = new_class(&mut session, "Pair");
        assign(&mut session, &[class]);
        for component in unrelated {
            assign_terminal_one(&mut session, component, &[class]);
        }
        let ids: BTreeSet<_> = session.project().unwrap().classified_terminals().unwrap().into_values().collect();
        assert_eq!(ids.len(), 13);
        set(&mut session, &json!([profile(&copper, Some(vec![class]))])).unwrap();
        PROFILE_VISITS.set(0);
        BINDINGS_BUILT.set(0);
        let board = view(&session);
        assert!(board.route_rules_at(Point { x_nm: -10_000_000, y_nm: -10_000_000 }, Some(copper[0])).unwrap().is_none());
        assert_eq!((PROFILE_VISITS.get(), BINDINGS_BUILT.get()), (0, 0));
        let policy = board.route_rules_at(start(&session), Some(copper[0])).unwrap().unwrap();
        assert_eq!((PROFILE_VISITS.get(), BINDINGS_BUILT.get()), (1, 1));
        assert_eq!(policy.track_width(None, Some(copper[0])).unwrap(), 190_000);
        assert_eq!(policy.impedance_dimensions(copper[0]).unwrap().unwrap().gap_nm, Some(160_000));
    }

    #[test]
    fn captured_policies_share_dimension_maps() {
        let copper = [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)];
        let classes: Vec<_> = (100..164).map(Uuid::from_u128).collect();
        let profiles: Vec<Profile> = classes
            .iter()
            .enumerate()
            .map(|(index, class)| {
                let mut row = profile(&copper, Some(vec![*class]));
                row["id"] = json!(Uuid::from_u128(200 + index as u128));
                serde_json::from_value(row).unwrap()
            })
            .collect();
        PROFILE_VISITS.set(0);
        BINDINGS_BUILT.set(0);
        let index = BindingIndex::new(&profiles);
        let first = index.resolve(&profiles, &classes[..1]);
        for _ in 1..1_000 {
            let next = index.resolve(&profiles, &classes[..1]);
            assert!(Arc::ptr_eq(&first[0], &next[0]));
        }
        assert_eq!((PROFILE_VISITS.get(), BINDINGS_BUILT.get()), (64, 1));
    }

    #[test]
    fn bound_class_routes_each_layer_with_its_declared_width() {
        let (mut s, copper, class) = routed();
        set(&mut s, &json!([profile(&copper, Some(vec![class]))])).unwrap();
        let policy = view(&s).route_rules_at(start(&s), Some(copper[0])).unwrap().unwrap();
        assert_eq!(policy.track_width(None, Some(copper[0])).unwrap(), 190000);
        assert_eq!(policy.track_width(None, Some(copper[1])).unwrap(), PREFERRED);
        assert_eq!(policy.track_width(None, None).unwrap(), PREFERRED);
        assert!(policy.track_width(Some(90000), Some(copper[0])).is_err(), "the class minimum still applies");
        let query =
            s.execute(crate::board::class_rules::ROUTE_RULES, &json!({"board":view(&s).target.board,"at":start(&s),"layer":copper[0]})).unwrap();
        let bound = &query["route_rules"]["applied"]["impedance"][0];
        assert_eq!(bound["profile"], json!(Uuid::from_u128(5)));
        assert_eq!(bound["layers"][copper[2].to_string()], json!({"width_nm":160000,"gap_nm":180000}));
        let tracks = view(&s).tracks().len();
        let widths = route(&mut s, &copper, None).unwrap();
        assert_eq!(widths, vec![(copper[0], 190000), (copper[2], 160000), (copper[3], PREFERRED)]);
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(view(&s).tracks().len(), tracks);
        let widths = route(&mut s, &copper, Some(250000)).unwrap();
        assert!(widths.iter().all(|(_, width)| *width == 250000), "an explicit width wins: {widths:?}");
    }

    #[test]
    fn dielectric_edit_marks_profiles_stale_without_resizing_copper() {
        let (mut s, copper, class) = routed();
        let profiles = json!([profile(&copper, Some(vec![class]))]);
        set(&mut s, &profiles).unwrap();
        route(&mut s, &copper, None).unwrap();
        let tracks = view(&s).tracks().to_vec();
        assert!(!tracks.is_empty());
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let mut setup = json!(s.project().unwrap().board_setup().unwrap());
        setup["stackup"]["strata"][1]["thickness_nm"] = json!(230_000);
        let mut params = json!({"setup":setup,"expected_revision":s.revision()});
        let preview = s.execute(crate::PREVIEW_BOARD_SETUP, &params).unwrap();
        let report = &preview["board_setup_preview"];
        assert_eq!(report["can_apply"], true, "{report}");
        assert_eq!(
            report["changes"]["stale_impedance_profiles"],
            json!([
                {"id":profiles[0]["id"],"name":profiles[0]["name"]}
            ])
        );
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        params["plan_token"] = report["plan_token"].clone();
        s.apply(crate::SET_BOARD_SETUP, &params).unwrap();
        assert_eq!(view(&s).tracks(), tracks.as_slice());
        let query =
            s.execute(crate::board::class_rules::ROUTE_RULES, &json!({"board":view(&s).target.board,"at":start(&s),"layer":copper[0]})).unwrap();
        let binding = &query["route_rules"]["applied"]["impedance"][0];
        assert_eq!(binding["status"], "stale");
        assert_eq!(binding["layers"][copper[2].to_string()], json!({"width_nm":160000,"gap_nm":180000}));
        let applied = encode_documents(s.snapshot().unwrap()).unwrap();
        let path = test_board_path(&applied);
        let mut board: Value = serde_json::from_slice(&applied[&path]).unwrap();
        assert_eq!(board["format"], STALE_IMPEDANCE_BOARD_FORMAT);
        let original: Value = serde_json::from_slice(&before[&path]).unwrap();
        let mut unchanged = original["impedance_profiles"].clone();
        unchanged[0]["status"] = json!("stale");
        assert_eq!(board["impedance_profiles"], unchanged);
        let mut wrong_header = applied.clone();
        board["format"] = json!(IMPEDANCE_BINDING_BOARD_FORMAT);
        wrong_header.insert(path, serde_json::to_vec(&board).unwrap());
        assert!(decode_documents(&wrong_header).is_err());
        assert_eq!(encode_documents(decode_documents(&applied).unwrap()).unwrap(), applied);
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        s.apply("edit.redo", &json!({})).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), applied);
        let revision = s.revision();
        assert_eq!(set(&mut s, &profiles).unwrap(), revision);
        let snapshot = s.inspect();
        for dry_run in [true, false] {
            assert!(s.execute(SET, &json!({"profiles":unchanged,"expected_revision":revision,"dry_run":dry_run})).is_err());
            assert_eq!(s.inspect(), snapshot);
        }
    }

    #[test]
    fn terminal_via_needs_a_destination_width_only_when_routing_onward() {
        let (mut s, copper, class) = routed();
        apply(
            &mut s,
            crate::net_classes::UPDATE,
            json!({"class":class,"name":"Pair","rules":{"min_track_width_nm":170000,"preferred_track_width_nm":PREFERRED}}),
        )
        .unwrap();
        set(&mut s, &json!([profile(&copper, Some(vec![class]))])).unwrap();
        let at = start(&s);
        let via = Point { x_nm: at.x_nm, y_nm: at.y_nm + 2_000_000 };
        let end = Point { x_nm: via.x_nm + 3_000_000, y_nm: via.y_nm };
        let mut params = json!({"layer":copper[0],"points":[at,via],"layer_changes":[{"at":1,"layer":copper[2]}],
            "via_diameter_nm":600000,"via_drill_nm":300000});
        apply(&mut s, crate::ADD_TRACKS, params.clone()).unwrap();
        assert!(view(&s).tracks().iter().any(|t| t.layer == copper[0] && t.end == via && t.width_nm == 190_000));
        assert!(view(&s).vias().iter().any(|v| v.at == via));
        s.apply("edit.undo", &json!({})).unwrap();
        params["points"] = json!([at, via, end]);
        let error = apply(&mut s, crate::ADD_TRACKS, params.clone()).unwrap_err().to_string();
        assert!(error.contains("minimum"), "{error}");
        params["width_nm"] = json!(250_000);
        apply(&mut s, crate::ADD_TRACKS, params).unwrap();
        assert!(view(&s).tracks().iter().any(|t| t.layer == copper[2] && t.end == end && t.width_nm == 250_000));
    }

    #[test]
    fn bound_profile_respects_class_minimum_empty_class_rules_and_target_only_fallback() {
        let (mut s, copper, class) = routed();
        // Profile L3 width (160k) below class minimum (170k) refuses cleanly without mutating state.
        apply(
            &mut s,
            crate::net_classes::UPDATE,
            json!({"class":class,"name":"Pair","rules":{"min_track_width_nm":170000,"preferred_track_width_nm":PREFERRED}}),
        )
        .unwrap();
        set(&mut s, &json!([profile(&copper, Some(vec![class]))])).unwrap();
        let before = s.inspect();
        let snapshot = s.snapshot().unwrap();
        let error = route(&mut s, &copper, None).unwrap_err().to_string();
        assert!(error.contains("minimum"), "{error}");
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
        assert_eq!(s.inspect(), before);
        // Target-only bound profile falls back to the class preferred width while still reporting its binding.
        let mut target_only = profile(&copper, Some(vec![class]));
        target_only["layers"] = json!([]);
        set(&mut s, &json!([target_only])).unwrap();
        let query =
            s.execute(crate::board::class_rules::ROUTE_RULES, &json!({"board":view(&s).target.board,"at":start(&s),"layer":copper[0]})).unwrap();
        assert_eq!(query["route_rules"]["applied"]["impedance"][0]["layers"], json!({}));
        let widths = route(&mut s, &copper, None).unwrap();
        assert_eq!(widths, vec![(copper[0], PREFERRED), (copper[2], PREFERRED), (copper[3], PREFERRED)]);
        s.apply("edit.undo", &json!({})).unwrap();
        // An empty-rule class bound to a profile still uses per-layer profile widths and board default elsewhere.
        let empty = new_class_with_rules(&mut s, "EmptyRule", json!({}));
        assign(&mut s, &[empty]);
        set(&mut s, &json!([profile(&copper, Some(vec![empty]))])).unwrap();
        let at = start(&s);
        let l1_plan = s
            .execute(crate::board::route::PLAN_ROUTE, &json!({"from":at,"to":{"x_nm":at.x_nm,"y_nm":at.y_nm + 2_000_000},"layer":copper[0]}))
            .unwrap();
        assert_eq!(l1_plan["route_plan"]["width_nm"], json!(190000));
        let board_default = view(&s).effective_rules().values.preferred_track_width_nm;
        let widths = route(&mut s, &copper, None).unwrap();
        assert_eq!(widths, vec![(copper[0], 190000), (copper[2], 160000), (copper[3], board_default)]);
        // From the via on L3, route planning picks the bound L3 profile width directly.
        let via_at = Point { x_nm: at.x_nm, y_nm: at.y_nm + 2_000_000 };
        let l3_plan = s
            .execute(
                crate::board::route::PLAN_ROUTE,
                &json!({"from":via_at,"to":{"x_nm":via_at.x_nm - 2_000_000,"y_nm":via_at.y_nm},"layer":copper[2]}),
            )
            .unwrap();
        assert_eq!(l3_plan["route_plan"]["width_nm"], json!(160000));
    }

    #[test]
    fn unbound_profiles_and_unclassified_copper_keep_their_defaults() {
        let (mut s, copper, _) = routed();
        set(&mut s, &json!([profile(&copper, None)])).unwrap();
        let widths = route(&mut s, &copper, None).unwrap();
        assert!(widths.iter().all(|(_, width)| *width == PREFERRED), "{widths:?}");
        let query =
            s.execute(crate::board::class_rules::ROUTE_RULES, &json!({"board":view(&s).target.board,"at":start(&s),"layer":copper[0]})).unwrap();
        assert!(query["route_rules"]["applied"].get("impedance").is_none());
    }

    #[test]
    fn classes_bound_to_two_profiles_refuse_an_omitted_width() {
        let (mut s, copper, class) = routed();
        let other = new_class(&mut s, "Other");
        let mut second = profile(&copper, Some(vec![other]));
        second["id"] = json!(Uuid::from_u128(6));
        second["name"] = json!("Pair 100");
        set(&mut s, &json!([profile(&copper, Some(vec![class])), second])).unwrap();
        assign(&mut s, &[class, other]);
        let before = s.inspect();
        assert!(route(&mut s, &copper, None).is_err());
        assert_eq!(s.inspect(), before);
        assert!(route(&mut s, &copper, Some(250000)).is_ok());
    }

    #[test]
    fn invalid_bindings_never_replace_the_catalog() {
        let (mut s, copper, class) = routed();
        let before = s.inspect();
        let id = "deadbeef-0000-4000-8000-000000000001";
        for (classes, expected) in [
            (json!([Uuid::from_u128(77)]), "must exist"),
            (json!([]), "1 to"),
            (json!([Uuid::nil()]), "non-nil"),
            (json!(null), "1 to"),
            (json!([id, id]), "only one profile"),
            (json!([id.to_uppercase()]), "lowercase"),
            (json!([id, id.to_uppercase()]), "lowercase"),
        ] {
            let mut record = profile(&copper, None);
            record["classes"] = classes;
            for dry_run in [true, false] {
                let error = s.execute(SET, &json!({"profiles":[record],"expected_revision":s.revision(),"dry_run":dry_run})).unwrap_err().to_string();
                assert!(error.contains(expected), "{error}");
                assert_eq!(s.inspect(), before);
            }
            let prepared = s.prepare_impedance_profiles(json!({"profiles":[record],"expected_revision":s.revision()})).unwrap().finish();
            let error = match prepared {
                Err(error) => error.to_string(),
                Ok(_) => panic!("preparing invalid bindings should have failed: {expected}"),
            };
            assert!(error.contains(expected), "{error}");
            assert_eq!(s.inspect(), before);
        }
        let mut second = profile(&copper, Some(vec![class]));
        second["id"] = json!(Uuid::from_u128(6));
        second["name"] = json!("Pair 100");
        let error = set(&mut s, &json!([profile(&copper, Some(vec![class])), second])).unwrap_err().to_string();
        assert!(error.contains("only one profile"), "{error}");
        assert_eq!(s.inspect(), before);
    }

    #[test]
    fn removing_a_bound_class_needs_rebind_which_moves_the_binding() {
        // The bound class is never assigned to a net, so only the profile binding holds it.
        let (mut s, copper, _) = routed();
        let class = new_class(&mut s, "Bound");
        let replacement = new_class(&mut s, "Replacement");
        let other_bound = new_class(&mut s, "OtherBound");
        let mut second = profile(&copper, Some(vec![other_bound]));
        second["id"] = json!(Uuid::from_u128(6));
        second["name"] = json!("Pair 100");
        set(&mut s, &json!([profile(&copper, Some(vec![class])), second])).unwrap();
        let before = s.inspect();
        let error = apply(&mut s, crate::net_classes::REMOVE, json!({"class":class})).unwrap_err().to_string();
        assert!(error.contains("impedance profile"), "{error}");
        assert_eq!(s.inspect(), before);
        // Rebinding onto a class already owned by a different profile is refused atomically.
        let conflict = apply(&mut s, crate::net_classes::REMOVE, json!({"class":class,"rebind":other_bound})).unwrap_err().to_string();
        assert!(conflict.contains("only one profile"), "{conflict}");
        assert_eq!(s.inspect(), before);
        apply(&mut s, crate::net_classes::REMOVE, json!({"class":class,"rebind":replacement})).unwrap();
        assert_eq!(s.project().unwrap().board.impedance_profiles[0].classes, Some(vec![replacement]));
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project().unwrap().board.impedance_profiles[0].classes, Some(vec![class]));
        // Rebinding onto a sibling class already on the same profile deduplicates cleanly.
        let sibling = new_class(&mut s, "Sibling");
        set(&mut s, &json!([profile(&copper, Some(vec![class, sibling]))])).unwrap();
        apply(&mut s, crate::net_classes::REMOVE, json!({"class":class,"rebind":sibling})).unwrap();
        assert_eq!(s.project().unwrap().board.impedance_profiles[0].classes, Some(vec![sibling]));
    }

    #[test]
    fn bindings_reopen_as_the_binding_header_and_unbinding_returns_to_the_profile_header() {
        let (mut s, copper, class) = routed();
        add_board_text(&mut s);
        let text_only = encode_documents(s.snapshot().unwrap()).unwrap();
        set(&mut s, &json!([profile(&copper, None)])).unwrap();
        let unbound = encode_documents(s.snapshot().unwrap()).unwrap();
        let path = test_board_path(&unbound);
        set(&mut s, &json!([profile(&copper, Some(vec![class]))])).unwrap();
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
        assert_eq!(board["format"], IMPEDANCE_BINDING_BOARD_FORMAT);
        assert_eq!(board["impedance_profiles"][0]["classes"], json!([class]));
        let loaded = decode_documents(&saved).unwrap();
        assert_eq!(encode_documents(loaded.clone()).unwrap(), saved);
        let mut reopened = Session::default();
        reopened.open_snapshot(loaded);
        assert_eq!(route(&mut reopened, &copper, None).unwrap()[1], (copper[2], 160000));
        set(&mut s, &json!([profile(&copper, None)])).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), unbound);
        let check = |mutate: &dyn Fn(&mut Value), expected: &str| {
            let mut edited = board.clone();
            mutate(&mut edited);
            let mut malformed = saved.clone();
            malformed.insert(path.clone(), serde_json::to_vec(&edited).unwrap());
            let error = decode_documents(&malformed).unwrap_err();
            assert!(error.contains(expected), "{error}");
        };
        check(&|board| board["format"] = json!(IMPEDANCE_BOARD_FORMAT), IMPEDANCE_BINDING_BOARD_FORMAT);
        check(
            &|board| {
                board["impedance_profiles"][0].as_object_mut().unwrap().remove("classes");
            },
            IMPEDANCE_BINDING_BOARD_FORMAT,
        );
        check(&|board| board["impedance_profiles"][0]["classes"] = json!([Uuid::from_u128(77)]), "must exist");
        let unbound_board: Value = serde_json::from_slice(&unbound[&path]).unwrap();
        assert_eq!(unbound_board["format"], IMPEDANCE_BOARD_FORMAT);
        let mut cleared = Session::default();
        cleared.open_snapshot(decode_documents(&saved).unwrap());
        set(&mut cleared, &json!([])).unwrap();
        assert_eq!(encode_documents(cleared.snapshot().unwrap()).unwrap(), text_only);
    }

    #[test]
    fn hatched_zones_survive_impedance_profiles_reopen_and_clear() {
        let (mut s, copper, class) = routed();
        let project = s.project().unwrap();
        let component = *project.components.keys().next().unwrap();
        let anchor = Anchor {
            kind: AnchorKind::Terminal,
            project: project.id,
            scope: project.net_scope(),
            occurrence: Uuid::nil(),
            object: component,
            terminal: "1".into(),
        };
        let points = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]]
            .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        let options = crate::board::zones::Options {
            hatch: Some(crate::board::zones::Hatch { line_width_nm: 250_000, gap_nm: 750_000, angle_mdeg: 45_000 }),
            ..Default::default()
        };
        apply(
            &mut s,
            crate::board::zones::ADD_ZONE,
            json!({"layer":copper[0],"target":ClassTarget::Derived{anchor},"points":points,"options":options}),
        )
        .unwrap();
        let hatched_only = encode_documents(s.snapshot().unwrap()).unwrap();
        let path = test_board_path(&hatched_only);
        assert_eq!(serde_json::from_slice::<Value>(&hatched_only[&path]).unwrap()["format"], "pcbcraft-board/95");

        set(&mut s, &json!([profile(&copper, None)])).unwrap();
        let unbound = encode_documents(s.snapshot().unwrap()).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&unbound[&path]).unwrap()["format"], IMPEDANCE_BOARD_FORMAT);
        let decoded_unbound = decode_documents(&unbound).unwrap();
        assert_eq!(encode_documents(decoded_unbound.clone()).unwrap(), unbound);
        assert!(decoded_unbound.board.zones[0].options.hatch.is_some());

        set(&mut s, &json!([profile(&copper, Some(vec![class]))])).unwrap();
        let bound = encode_documents(s.snapshot().unwrap()).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bound[&path]).unwrap()["format"], IMPEDANCE_BINDING_BOARD_FORMAT);
        let decoded_bound = decode_documents(&bound).unwrap();
        assert_eq!(encode_documents(decoded_bound.clone()).unwrap(), bound);
        assert!(decoded_bound.board.zones[0].options.hatch.is_some());

        let mut cleared = Session::default();
        cleared.open_snapshot(decoded_bound);
        set(&mut cleared, &json!([])).unwrap();
        assert_eq!(encode_documents(cleared.snapshot().unwrap()).unwrap(), hatched_only);
    }
}
