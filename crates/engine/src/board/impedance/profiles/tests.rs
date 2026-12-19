use super::*;
use crate::persistence::{CURRENT_BOARD_FORMAT, IMPEDANCE_BOARD_FORMAT, decode_documents, encode_documents, test_board_path};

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
        let row = &profile["layers"]["items"]["properties"];
        assert_eq!(row["signal"], profile["id"]);
        assert_eq!(row.as_object().unwrap().len(), 2);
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

#[test]
fn board_text_survives_catalog_edit_reopen_and_clear() {
    use crate::board::setup::LayerPurpose;

    let (mut s, _, records) = fixture();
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

#[test]
fn hatched_zone_survives_catalog_edit_reopen_and_clear() {
    use crate::{
        CONNECT_PINS, PLACE_SYMBOL,
        board::zones::{ADD_ZONE, Hatch, Options},
    };

    let (mut s, copper, records) = fixture();
    for x in 0..2 {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x*25_400_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let pins: Vec<Value> = s.project().unwrap().symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect();
    s.apply(CONNECT_PINS, &json!({"from":pins[0],"to":pins[1],"expected_revision":s.revision()})).unwrap();
    let project = s.project().unwrap();
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":project.net_registry.records[0].id});
    let points = json!([
        {"x_nm":0,"y_nm":0},{"x_nm":6_000_000,"y_nm":0},{"x_nm":6_000_000,"y_nm":6_000_000},{"x_nm":0,"y_nm":6_000_000}
    ]);
    let hatched = Options { hatch: Some(Hatch { line_width_nm: 250_000, gap_nm: 500_000, angle_mdeg: 0 }), ..Options::default() };
    s.apply(ADD_ZONE, &json!({"layer":copper[0],"target":target,"points":points,"options":hatched,"expected_revision":s.revision()})).unwrap();
    let baseline = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&baseline);
    assert_eq!(serde_json::from_slice::<Value>(&baseline[&path]).unwrap()["format"], "pcbcraft-board/95");

    set(&mut s, &records).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&combined[&path]).unwrap()["format"], IMPEDANCE_BOARD_FORMAT);
    let reloaded = decode_documents(&combined).unwrap();
    assert_eq!(reloaded.board.zones[0].options.hatch, hatched.hatch);
    assert_eq!(encode_documents(reloaded.clone()).unwrap(), combined);
    s.open_snapshot(reloaded);
    set(&mut s, &json!([])).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), baseline);
}
