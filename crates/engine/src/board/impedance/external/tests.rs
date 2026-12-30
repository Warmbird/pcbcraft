//! Tests for external impedance result import, validation, stackup staleness, band comparison,
//! native board format 103 persistence, and Undo/Redo.

use super::*;
use crate::{
    ADD_TRACKS, INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, SET_RULES, Session,
    board::setup::LayerPurpose,
    persistence::{Documents, decode_documents, encode_documents, test_board_path},
};
use serde_json::{Value, json};
use uuid::Uuid;

fn apply(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap()
}

/// Four-layer stackup with pinned prepreg material, copper thickness, dielectric thickness and front solder mask.
fn fixture() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 4}));
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    let source = json!({"document": "Synthetic stackup datasheet", "locator": "external/tests.rs"});
    let mat_ref = json!({"id": Uuid::from_u128(0x5501), "revision": 1});
    setup["materials"] = json!([{
        "id": mat_ref["id"],
        "revision": 1,
        "name": "Synthetic 3313 Prepreg",
        "dielectric": [{
            "dk_millionths": 4_100_000,
            "df_millionths": 16_000,
            "frequency_hz": 1_000_000_000,
            "basis": "typical",
            "source": source
        }]
    }]);
    let strata = setup["stackup"]["strata"].as_array_mut().unwrap();
    for (index, stratum) in strata.iter_mut().enumerate() {
        if index % 2 == 0 {
            stratum["thickness_nm"] = json!(35_000);
            stratum["thickness_tolerance_nm"] = json!(3_000);
        } else {
            stratum["thickness_nm"] = json!(if index == 3 { 1_000_000 } else { 180_000 });
        }
    }
    strata[1]["construction"] = json!({"kind": "prepreg", "plies": [{"id": Uuid::from_u128(0x6601), "material": mat_ref}]});
    setup["stackup"]["front_solder_mask"] = json!({"thickness_nm": 20_000, "dk_millionths": 3_600_000});
    apply(&mut s, SET_BOARD_SETUP, json!({"setup": setup}));
    s
}

fn copper_layers(s: &Session) -> Vec<Uuid> {
    s.project().unwrap().board_setup().unwrap().copper_stack().map(|facts| facts.layer).collect()
}

fn current_stack_rev(s: &Session) -> String {
    stack_revision(s.project().unwrap().board_setup().unwrap())
}

fn sample_provenance() -> Value {
    json!({
        "source": "Polar Si9000e",
        "source_id": "JLC04161H-3313-L1-50R",
        "source_revision": "rev-3",
        "method": "2D BEM field solver",
        "date": "2026-12-12",
        "notes": "Solved with trapezoidal etch factor 0.85"
    })
}

fn save(s: &Session) -> Documents {
    encode_documents(s.snapshot().unwrap()).unwrap()
}

fn board_format(docs: &Documents) -> String {
    let path = test_board_path(docs);
    serde_json::from_slice::<Value>(&docs[&path]).unwrap()["format"].as_str().unwrap().to_owned()
}

/// Importing a single-ended and differential result stores full provenance, marks them `external`
/// (distinct from PCBCraft-calculated estimates), and exposes them through both inspection commands
/// and `session.inspect()`.
#[test]
fn imports_single_ended_and_differential_results_with_provenance() {
    let mut s = fixture();
    let layers = copper_layers(&s);
    let rev = current_stack_rev(&s);

    let se = apply(
        &mut s,
        IMPORT_EXTERNAL_IMPEDANCE,
        json!({
            "name": "L1 50 ohm single-ended",
            "layer": layers[0],
            "mode": "single_ended",
            "width_nm": 210_000,
            "reference_layers": [layers[1]],
            "impedance_milliohm": 50_150,
            "uncertainty_milliohm": 1_250,
            "effective_dk_millionths": 3_420_000,
            "delay_fs_per_mm": 6_160,
            "provenance": sample_provenance(),
            "stack_revision": rev,
        }),
    );
    assert_eq!(se["dry_run"], false);
    assert_eq!(se["current_stack_revision"], rev);
    let se_entry = &se["external_impedance_result"];
    assert_eq!(se_entry["status"], "external");
    assert_eq!(se_entry["stale"], false);
    assert_eq!(se_entry["reasons"], json!([]));
    assert_eq!(se_entry["label"], crate::board::impedance::EXTERNAL_LABEL);
    assert_eq!(se_entry["unverified"], false);
    assert_eq!(se_entry["board"]["board"], se["board"]);
    assert_eq!(se_entry["method"]["provenance"], sample_provenance());
    assert_eq!(se_entry["method"]["name"], sample_provenance()["method"]);
    assert_eq!(se_entry["method"]["uncertainty_milliohm"], 1_250);
    assert_eq!(se_entry["inputs"]["stack_revision"], rev);
    assert_eq!(se_entry["estimate"], json!({"z0_ohms": 50.15, "effective_dk": 3.42, "delay_ps_per_mm": 6.16, "width_nm": 210_000}));
    assert_eq!(se_entry["interval_ohms"], json!([48.9, 51.4]));
    assert_eq!(se_entry["band"], Value::Null);

    let diff = apply(
        &mut s,
        IMPORT_EXTERNAL_IMPEDANCE,
        json!({
            "name": "L3 90 ohm USB differential",
            "layer": layers[2],
            "mode": "differential",
            "width_nm": 125_000,
            "gap_nm": 150_000,
            "reference_layers": [layers[3], layers[1]],
            "impedance_milliohm": 89_800,
            "provenance": {
                "source": "Fab Impedance Table 4L",
                "source_id": "FAB-4L-90D",
                "source_revision": "2026.2",
                "method": "fab impedance report",
                "date": "2024-02-29"
            },
            "stack_revision": rev,
        }),
    );
    let diff_id = diff["external_impedance_result"]["id"].clone();
    assert_eq!(diff["external_impedance_result"]["status"], "external");
    assert_eq!(diff["external_impedance_result"]["estimate"], json!({"zdiff_ohms": 89.8, "width_nm": 125_000, "gap_nm": 150_000}));
    // reference_layers are normalized into canonical ascending UUID order.
    let mut expected_refs = vec![layers[1], layers[3]];
    expected_refs.sort();
    assert_eq!(diff["external_impedance_result"]["inputs"]["reference_layers"], json!(expected_refs));

    let inspected = s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({})).unwrap();
    assert_eq!(inspected["external_impedance"]["counts"], json!({"total": 2, "current": 2, "stale": 0}));
    assert_eq!(inspected["external_impedance"]["current_stack_revision"], rev);

    let one = s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({"id": diff_id})).unwrap();
    assert_eq!(one["external_impedance"]["counts"], json!({"total": 1, "current": 1, "stale": 0}));
    assert_eq!(one["external_impedance"]["results"][0], diff["external_impedance_result"]);

    let project_inspect = s.inspect();
    assert_eq!(project_inspect["project"]["boards"][0]["external_impedance_results"], inspected["external_impedance"]["results"]);
}

/// Invalid provenance, dates, bounds, mode/gap combinations, non-copper layers, missing setup,
/// positional arrays and stale stack_revision authority are all refused without mutating state.
#[test]
fn refuses_invalid_fields_layers_and_stale_stack_authority() {
    let mut s = fixture();
    let layers = copper_layers(&s);
    let rev = current_stack_rev(&s);
    let silk = s.project().unwrap().board_setup().unwrap().layers().iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen).unwrap().id;
    let before_rev = s.revision();
    let before_saved = save(&s);

    let base = || {
        json!({
            "expected_revision": before_rev,
            "name": "L1 50 ohm",
            "layer": layers[0],
            "mode": "single_ended",
            "width_nm": 200_000,
            "impedance_milliohm": 50_000,
            "provenance": sample_provenance(),
            "stack_revision": rev,
        })
    };

    // Stale stack_revision is rejected (commit rejects stale authority).
    let mut stale = base();
    stale["stack_revision"] = json!(format!("v1:{}", "0".repeat(64)));
    let err = s.execute(IMPORT_EXTERNAL_IMPEDANCE, &stale).unwrap_err();
    assert!(err.to_string().contains("stale stack_revision"), "{err}");

    for date in ["2026-+1-05", "2026-01-+5", "2026-+1-+5", "1899-12-31", "1900-02-29"] {
        let mut bad = base();
        bad["provenance"]["date"] = json!(date);
        assert!(s.execute(IMPORT_EXTERNAL_IMPEDANCE, &bad).is_err(), "{date}");
    }
    for date in ["1900-01-01", "2000-02-29", "9999-12-31"] {
        assert!(valid_iso_date(date), "{date}");
    }

    // Bad provenance fields and invalid dates.
    for mut bad in [
        {
            let mut p = base();
            p["provenance"]["source"] = json!("  padded ");
            p
        },
        {
            let mut p = base();
            p["provenance"]["source_id"] = json!("");
            p
        },
        {
            let mut p = base();
            p["provenance"]["source_revision"] = json!("rev\n1");
            p
        },
        {
            let mut p = base();
            p["provenance"]["date"] = json!("2026-02-29");
            p
        },
        {
            let mut p = base();
            p["provenance"]["date"] = json!("2026-13-01");
            p
        },
        {
            let mut p = base();
            p["provenance"] = json!(["Polar", "id", "rev", "BEM", "2026-12-12"]);
            p
        },
        {
            let mut p = base();
            p["gap_nm"] = json!(100_000);
            p
        },
        {
            let mut p = base();
            p["mode"] = json!("differential");
            p
        },
        {
            let mut p = base();
            p["uncertainty_milliohm"] = json!(50_000);
            p
        },
        {
            let mut p = base();
            p["layer"] = json!(silk);
            p
        },
        {
            let mut p = base();
            p["reference_layers"] = json!([layers[0]]);
            p
        },
        {
            let mut p = base();
            p["reference_layers"] = json!([silk]);
            p
        },
        {
            let mut p = base();
            p["reference_layers"] = json!([layers[1], layers[1]]);
            p
        },
        {
            let mut p = base();
            p["effective_dk_millionths"] = json!(1_000_000);
            p
        },
    ] {
        bad["expected_revision"] = json!(s.revision());
        assert!(s.execute(IMPORT_EXTERNAL_IMPEDANCE, &bad).is_err(), "expected refusal for {bad}");
    }

    // Dry run validates and previews without editing the board.
    let mut dry = base();
    dry["dry_run"] = json!(true);
    let preview = s.execute(IMPORT_EXTERNAL_IMPEDANCE, &dry).unwrap();
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["external_impedance_result"]["status"], "external");
    assert_eq!(s.revision(), before_rev);
    assert_eq!(save(&s), before_saved);

    // Board without setup refuses import.
    let mut empty = Session::default();
    empty.apply("project.new", &json!({"create_board": true})).unwrap();
    let mut no_setup = base();
    no_setup["expected_revision"] = json!(empty.revision());
    assert!(empty.execute(IMPORT_EXTERNAL_IMPEDANCE, &no_setup).is_err());
}

/// Physical stackup edits (dielectric thickness, material Dk, copper thickness, solder mask)
/// change `stack_revision` and mark imported results `stale` while preserving provenance.
/// Display-only layer renames and copper routing do NOT invalidate imported results.
/// Re-importing via `replace_id` with the fresh `stack_revision` clears staleness in place.
#[test]
fn stackup_material_copper_and_mask_edits_invalidate_while_display_edits_stay_current() {
    let mut s = fixture();
    let layers = copper_layers(&s);
    let initial_rev = current_stack_rev(&s);

    let imported = apply(
        &mut s,
        IMPORT_EXTERNAL_IMPEDANCE,
        json!({
            "name": "L1 50 ohm",
            "layer": layers[0],
            "mode": "single_ended",
            "width_nm": 200_000,
            "reference_layers": [layers[1]],
            "impedance_milliohm": 50_000,
            "uncertainty_milliohm": 1_000,
            "provenance": sample_provenance(),
            "stack_revision": initial_rev,
        }),
    );
    let id = imported["external_impedance_result"]["id"].clone();

    // Non-electrical edits: rename copper layer and add a track -> stays imported!
    let mut renamed = s.inspect()["project"]["board"]["setup"].clone();
    let target_layer = json!(layers[0]);
    renamed["layers"].as_array_mut().unwrap().iter_mut().find(|layer| layer["id"] == target_layer).unwrap()["name"] = json!("Top Signal Renamed");
    apply(&mut s, SET_BOARD_SETUP, json!({"setup": renamed}));
    apply(&mut s, ADD_TRACKS, json!({"layer": layers[0], "width_nm": 200_000, "points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": 10_000_000, "y_nm": 0}]}));
    assert_eq!(current_stack_rev(&s), initial_rev);
    let after_display = s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({})).unwrap();
    assert_eq!(after_display["external_impedance"]["counts"], json!({"total": 1, "current": 1, "stale": 0}));
    assert_eq!(after_display["external_impedance"]["results"][0]["inputs"]["layer_name"], "Top Signal Renamed");

    // 1) Dielectric thickness edit -> stale!
    let mut dielectric_edit = s.inspect()["project"]["board"]["setup"].clone();
    dielectric_edit["stackup"]["strata"][1]["thickness_nm"] = json!(220_000);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup": dielectric_edit}));
    let after_dielectric = s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({})).unwrap();
    assert_eq!(after_dielectric["external_impedance"]["counts"], json!({"total": 1, "current": 0, "stale": 1}));
    let entry = &after_dielectric["external_impedance"]["results"][0];
    assert_eq!(entry["status"], "external");
    assert_eq!(entry["stale"], true);
    assert_eq!(entry["method"]["provenance"], sample_provenance());
    assert!(!entry["reasons"].as_array().unwrap().is_empty());

    // Undo restores exact stack_revision -> back to imported!
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({})).unwrap()["external_impedance"]["results"][0]["stale"], false);

    // 2) Material Dk edit (new material revision + explicit ply reference update) -> stale!
    let mut dk_edit = s.inspect()["project"]["board"]["setup"].clone();
    dk_edit["materials"][0]["revision"] = json!(2);
    dk_edit["materials"][0]["dielectric"][0]["dk_millionths"] = json!(4_300_000);
    dk_edit["stackup"]["strata"][1]["construction"]["plies"][0]["material"]["revision"] = json!(2);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup": dk_edit}));
    assert_eq!(s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({})).unwrap()["external_impedance"]["results"][0]["stale"], true);
    s.apply("edit.undo", &Value::Null).unwrap();

    // 3) Copper thickness edit -> stale!
    let mut cu_edit = s.inspect()["project"]["board"]["setup"].clone();
    cu_edit["stackup"]["strata"][0]["thickness_nm"] = json!(18_000);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup": cu_edit}));
    assert_eq!(s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({})).unwrap()["external_impedance"]["results"][0]["stale"], true);
    s.apply("edit.undo", &Value::Null).unwrap();

    // 4) Solder mask edit -> stale!
    let mut mask_edit = s.inspect()["project"]["board"]["setup"].clone();
    mask_edit["stackup"]["front_solder_mask"]["dk_millionths"] = json!(3_900_000);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup": mask_edit}));
    let stale_after_mask = s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({})).unwrap();
    assert_eq!(stale_after_mask["external_impedance"]["results"][0]["stale"], true);

    // Re-importing with old stack_revision is refused; with new stack_revision via replace_id succeeds in place!
    let new_rev = current_stack_rev(&s);
    assert_ne!(new_rev, initial_rev);
    assert!(
        s.execute(
            IMPORT_EXTERNAL_IMPEDANCE,
            &json!({
                "expected_revision": s.revision(),
                "replace_id": id,
                "name": "L1 50 ohm updated",
                "layer": layers[0],
                "mode": "single_ended",
                "width_nm": 205_000,
                "reference_layers": [layers[1]],
                "impedance_milliohm": 50_050,
                "uncertainty_milliohm": 900,
                "provenance": sample_provenance(),
                "stack_revision": initial_rev,
            })
        )
        .is_err()
    );
    let refreshed = apply(
        &mut s,
        IMPORT_EXTERNAL_IMPEDANCE,
        json!({
            "replace_id": id,
            "name": "L1 50 ohm updated",
            "layer": layers[0],
            "mode": "single_ended",
            "width_nm": 205_000,
            "reference_layers": [layers[1]],
            "impedance_milliohm": 50_050,
            "uncertainty_milliohm": 900,
            "provenance": sample_provenance(),
            "stack_revision": new_rev,
        }),
    );
    assert_eq!(refreshed["external_impedance_result"]["id"], id);
    assert_eq!(refreshed["external_impedance_result"]["status"], "external");
    // Identical re-import is a no-op (revision stays unchanged).
    let rev_before_noop = s.revision();
    let noop = apply(
        &mut s,
        IMPORT_EXTERNAL_IMPEDANCE,
        json!({
            "replace_id": id,
            "name": "L1 50 ohm updated",
            "layer": layers[0],
            "mode": "single_ended",
            "width_nm": 205_000,
            "reference_layers": [layers[1]],
            "impedance_milliohm": 50_050,
            "uncertainty_milliohm": 900,
            "provenance": sample_provenance(),
            "stack_revision": new_rev,
        }),
    );
    assert_eq!(noop["revision"], rev_before_noop);
}

/// Target band comparison reuses compare_to_band, refuses unqualified point values and stale records.
#[test]
fn band_comparison_distinguishes_qualified_unqualified_and_stale_imports() {
    let mut s = fixture();
    let layers = copper_layers(&s);
    let rev = current_stack_rev(&s);

    // Qualified with ±1 Ω uncertainty: 50 ± 1 Ω = [49, 51].
    let qualified_id = apply(
        &mut s,
        IMPORT_EXTERNAL_IMPEDANCE,
        json!({
            "name": "Qualified 50 ohm",
            "layer": layers[0],
            "mode": "single_ended",
            "width_nm": 200_000,
            "impedance_milliohm": 50_000,
            "uncertainty_milliohm": 1_000,
            "provenance": sample_provenance(),
            "stack_revision": rev,
        }),
    )["external_impedance_result"]["id"]
        .clone();

    // Unqualified point value: 50 Ω with no uncertainty_milliohm.
    let point_id = apply(
        &mut s,
        IMPORT_EXTERNAL_IMPEDANCE,
        json!({
            "name": "Point 50 ohm",
            "layer": layers[0],
            "mode": "single_ended",
            "width_nm": 200_000,
            "impedance_milliohm": 50_000,
            "provenance": sample_provenance(),
            "stack_revision": rev,
        }),
    )["external_impedance_result"]["id"]
        .clone();

    // Keep: [49, 51] inside [48, 52].
    let keep =
        s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({"id": qualified_id, "target": {"min_milliohm": 48_000, "max_milliohm": 52_000}})).unwrap();
    let kept = &keep["external_impedance"]["results"][0];
    assert_eq!(kept["interval_ohms"], json!([49.0, 51.0]));
    assert_eq!(kept["band"], json!({"target": {"min_milliohm": 48_000, "max_milliohm": 52_000}, "decision": "keep", "reason": null}));

    // TooCloseToCall: [49, 51] straddles [50, 55].
    let overlap =
        s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({"id": qualified_id, "target": {"min_milliohm": 50_000, "max_milliohm": 55_000}})).unwrap();
    assert_eq!(overlap["external_impedance"]["results"][0]["band"]["decision"], "too_close_to_call");

    // Change: [49, 51] completely outside [55, 60].
    let change =
        s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({"id": qualified_id, "target": {"min_milliohm": 55_000, "max_milliohm": 60_000}})).unwrap();
    assert_eq!(change["external_impedance"]["results"][0]["band"]["decision"], "change");

    // Unqualified point value without error_bound_millionths gives null decision with reason.
    let unqual = s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({"id": point_id, "target": {"min_milliohm": 45_000, "max_milliohm": 55_000}})).unwrap();
    assert_eq!(unqual["external_impedance"]["results"][0]["band"]["decision"], Value::Null);
    assert!(unqual["external_impedance"]["results"][0]["band"]["reason"].as_str().unwrap().contains("unqualified point"));

    // Same point value WITH explicit 2% error_bound_millionths -> keep inside [45, 55].
    let with_bound = s
        .execute(
            INSPECT_EXTERNAL_IMPEDANCE,
            &json!({"id": point_id, "target": {"min_milliohm": 45_000, "max_milliohm": 55_000}, "error_bound_millionths": 20_000}),
        )
        .unwrap();
    assert_eq!(with_bound["external_impedance"]["results"][0]["band"]["decision"], "keep");

    // error_bound_millionths without target is refused.
    assert!(s.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({"error_bound_millionths": 20_000})).is_err());

    // After a stackup edit, stale import NEVER emits a band decision even with uncertainty + error bound!
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["strata"][1]["thickness_nm"] = json!(250_000);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup": setup}));
    let stale_band = s
        .execute(
            INSPECT_EXTERNAL_IMPEDANCE,
            &json!({"id": qualified_id, "target": {"min_milliohm": 45_000, "max_milliohm": 55_000}, "error_bound_millionths": 20_000}),
        )
        .unwrap();
    let historical = &stale_band["external_impedance"]["results"][0];
    assert_eq!(historical["stale"], true);
    assert_eq!(historical["status"], "external");
    assert_eq!(historical["interval_ohms"], Value::Null);
    assert_eq!(historical["estimate"]["z0_ohms"], 50.0);
    assert_eq!(stale_band["external_impedance"]["results"][0]["band"]["decision"], Value::Null);
    assert!(stale_band["external_impedance"]["results"][0]["band"]["reason"].as_str().unwrap().contains("stale"));
}

/// Native format 103 opt-in persistence, round-trip of current and stale records, header gates,
/// coexistence with format 88 solder mask rules, format 101 outline-tied plane zones and format 102
/// removal limits, and Undo/Redo symmetry.
#[test]
fn persists_under_board_format_103_with_undo_redo_and_strict_header_gates() {
    let mut s = fixture();
    let before = s.snapshot().unwrap();
    let plain = save(&s);
    assert_ne!(board_format(&plain), "pcbcraft-board/103");
    let layers = copper_layers(&s);
    let rev = current_stack_rev(&s);

    let imported = apply(
        &mut s,
        IMPORT_EXTERNAL_IMPEDANCE,
        json!({
            "name": "L1 50 ohm",
            "layer": layers[0],
            "mode": "single_ended",
            "width_nm": 200_000,
            "reference_layers": [layers[1]],
            "impedance_milliohm": 50_000,
            "uncertainty_milliohm": 1_000,
            "provenance": sample_provenance(),
            "stack_revision": rev,
        }),
    );
    let id = imported["external_impedance_result"]["id"].clone();
    let with_import = save(&s);
    assert_eq!(board_format(&with_import), "pcbcraft-board/103");
    let diff = crate::board::diff::compare_all(&before, s.project().unwrap(), before.board_target().unwrap()).unwrap();
    assert_eq!(diff.also_changed, [crate::board::diff::BoardData::ExternalImpedanceResults]);

    // Round-trip preserves bytes and status verbatim.
    let reopened = decode_documents(&with_import).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), with_import);
    let mut reopened_session = Session::default();
    reopened_session.open_snapshot(reopened);
    let inspected = reopened_session.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({})).unwrap();
    assert_eq!(inspected["external_impedance"]["counts"], json!({"total": 1, "current": 1, "stale": 0}));
    assert_eq!(inspected["external_impedance"]["results"][0]["method"]["provenance"], sample_provenance());

    // Neither the hatched-zone nor the reference-only header can carry imported results.
    let path = test_board_path(&with_import);
    let text = String::from_utf8(with_import[&path].clone()).unwrap();
    let mut bad_date = with_import.clone();
    bad_date.insert(path.clone(), text.replacen("2026-12-12", "2026-+1-+5", 1).into_bytes());
    assert!(decode_documents(&bad_date).unwrap_err().contains("provenance.date"));

    let record = &reopened_session.project().unwrap().board.external_impedance_results[0];
    let raw = json!({"min_milliohm": 45_000, "max_milliohm": 55_000});
    let target = (parse_target(&raw).unwrap(), &raw);
    let missing_setup = format_result(record, None, None, Some(target), None);
    assert_eq!(missing_setup["band"]["decision"], Value::Null);
    assert_eq!(missing_setup["band"]["reason"], "imported result is stale: board has no stackup setup");
    let mut missing_layer = record.clone();
    missing_layer.reference_layers = vec![Uuid::from_u128(0xdead)];
    let missing = format_result(&missing_layer, None, reopened_session.project().unwrap().board_setup(), Some(target), None);
    assert!(missing["band"]["reason"].as_str().unwrap().contains("reference copper layer"));
    assert!(!missing["band"]["reason"].as_str().unwrap().contains("changed"));
    assert_eq!(missing_setup["reasons"], json!(["board has no stackup setup"]));
    assert!(!missing_setup["label"].as_str().unwrap().contains("changed"));

    for earlier in [
        "pcbcraft-board/88",
        "pcbcraft-board/95",
        "pcbcraft-board/96",
        "pcbcraft-board/97",
        "pcbcraft-board/100",
        "pcbcraft-board/101",
        "pcbcraft-board/102",
    ] {
        let mut relabeled = with_import.clone();
        relabeled.insert(path.clone(), text.replacen("pcbcraft-board/103", earlier, 1).into_bytes());
        assert!(decode_documents(&relabeled).unwrap_err().contains("external_impedance_results require board format pcbcraft-board/103"));
    }

    let plain_text = String::from_utf8(plain[&path].clone()).unwrap();
    let start = plain_text.find("pcbcraft-board/").unwrap();
    let end = start + plain_text[start..].find('"').unwrap();
    let mut empty_103 = plain.clone();
    empty_103.insert(path.clone(), format!("{}pcbcraft-board/103{}", &plain_text[..start], &plain_text[end..]).into_bytes());
    assert!(decode_documents(&empty_103).unwrap_err().contains("requires a nonempty array"));

    let mut as_104 = with_import.clone();
    as_104.insert(path.clone(), text.replacen("pcbcraft-board/103", "pcbcraft-board/104", 1).into_bytes());
    assert!(decode_documents(&as_104).unwrap_err().contains("saved by a newer PCBCraft in format pcbcraft-board/104"));

    // Coexists with format 88 solder mask rules, and stale historical records persist cleanly!
    let board_id = s.project().unwrap().board_target().unwrap().board;
    apply(
        &mut s,
        SET_RULES,
        json!({"board": board_id, "rules": crate::board::rules::Values::default(), "solder_mask": {"min_mask_sliver_nm": 100_000}}),
    );
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["strata"][1]["thickness_nm"] = json!(240_000);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup": setup}));
    let stale_saved = save(&s);
    assert_eq!(board_format(&stale_saved), "pcbcraft-board/103");
    let reopened_stale = decode_documents(&stale_saved).unwrap();
    assert_eq!(encode_documents(reopened_stale.clone()).unwrap(), stale_saved);
    let mut stale_session = Session::default();
    stale_session.open_snapshot(reopened_stale);
    let stale_report = stale_session.execute(INSPECT_EXTERNAL_IMPEDANCE, &json!({})).unwrap();
    assert_eq!(stale_report["external_impedance"]["results"][0]["stale"], true);

    // Undo back to plain import, then remove the result -> format returns to exact plain bytes!
    s.apply("edit.undo", &Value::Null).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&s), with_import);

    let dry_remove = apply(&mut s, REMOVE_EXTERNAL_IMPEDANCE, json!({"id": id, "dry_run": true}));
    assert_eq!(dry_remove["dry_run"], true);
    assert_eq!(save(&s), with_import);

    apply(&mut s, REMOVE_EXTERNAL_IMPEDANCE, json!({"id": id}));
    assert_eq!(save(&s), plain);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&s), with_import);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(save(&s), plain);
}

/// Format 103 accepts format-101 outline-tied plane zones and format-102 removal limits, still
/// validates stored ties and non-default limits on reopen, and returns verbatim to format 102
/// (then format 101) as higher-priority features are removed.
#[test]
fn coexists_with_outline_tied_plane_and_removal_limit_under_format_103() {
    use crate::{
        ADD_DRAWING, SET_REMOVAL_LIMIT,
        board::{
            plane_zone::{APPLY_PLANE_ZONE, PREVIEW_PLANE_ZONE, PlaneZoneReview},
            track::tests::{routed_fixture, view},
            zones::Options,
        },
        schematic::Point,
    };

    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let rows = s.project().unwrap().inspect_net_registry().unwrap();
    let net: Uuid = rows["nets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| serde_json::from_value(row["id"].clone()).ok())
        .find(|id| view(&s).zone_net_state(*id) == "active")
        .unwrap();
    let stock = vec![
        Point { x_nm: -5_000_000, y_nm: -5_000_000 },
        Point { x_nm: 25_000_000, y_nm: -5_000_000 },
        Point { x_nm: 25_000_000, y_nm: 35_000_000 },
        Point { x_nm: -5_000_000, y_nm: 35_000_000 },
    ];
    apply(&mut s, ADD_DRAWING, json!({"layer": outline_layer, "points": stock, "closed": true}));
    let board = view(&s).target.board;
    let preview_args = json!({
        "board": board,
        "layer": layers[0],
        "net": net,
        "options": Options::default(),
        "pullback_nm": 500_000,
        "tie_to_outline": true,
        "expected_revision": s.revision(),
    });
    let review: PlaneZoneReview = serde_json::from_value(s.execute(PREVIEW_PLANE_ZONE, &preview_args).unwrap()).unwrap();
    let mut apply_args = preview_args;
    apply_args["acceptance"] = json!(review.acceptance);
    s.execute(APPLY_PLANE_ZONE, &apply_args).unwrap();
    let tied_only = save(&s);
    assert_eq!(board_format(&tied_only), "pcbcraft-board/101");

    apply(&mut s, SET_REMOVAL_LIMIT, json!({"board": board, "limit": 4}));
    let tied_and_limited = save(&s);
    assert_eq!(board_format(&tied_and_limited), "pcbcraft-board/102");

    let rev = current_stack_rev(&s);
    let imported = apply(
        &mut s,
        IMPORT_EXTERNAL_IMPEDANCE,
        json!({
            "name": "L1 tied-plane 50 ohm",
            "layer": layers[0],
            "mode": "single_ended",
            "width_nm": 200_000,
            "reference_layers": [layers[1]],
            "impedance_milliohm": 50_000,
            "uncertainty_milliohm": 1_000,
            "provenance": sample_provenance(),
            "stack_revision": rev,
        }),
    );
    let id = imported["external_impedance_result"]["id"].clone();
    let all_three = save(&s);
    assert_eq!(board_format(&all_three), "pcbcraft-board/103");
    let reopened = decode_documents(&all_three).unwrap();
    assert_eq!(reopened.board.removal_limit, Some(4));
    assert_eq!(encode_documents(reopened).unwrap(), all_three);

    // Earlier formats (101, 102) refuse the imported result, and format 103 still validates stored
    // outline ties and refuses a stored default removal_limit.
    let path = test_board_path(&all_three);
    let text = String::from_utf8(all_three[&path].clone()).unwrap();
    for earlier in ["pcbcraft-board/101", "pcbcraft-board/102"] {
        let mut relabeled = all_three.clone();
        relabeled.insert(path.clone(), text.replacen("pcbcraft-board/103", earlier, 1).into_bytes());
        assert!(decode_documents(&relabeled).unwrap_err().contains("external_impedance_results require board format pcbcraft-board/103"));
    }

    let mut bad_limit = all_three.clone();
    let mut record: Value = serde_json::from_slice(&all_three[&path]).unwrap();
    record["removal_limit"] = json!(crate::board::update::DEFAULT_REMOVAL_LIMIT);
    bad_limit.insert(path.clone(), serde_json::to_vec(&record).unwrap());
    assert!(decode_documents(&bad_limit).unwrap_err().contains("removal_limit"));

    let mut bad_tie = all_three.clone();
    let mut record: Value = serde_json::from_slice(&all_three[&path]).unwrap();
    record["zones"][0]["points"][0]["x_nm"] = json!(0);
    bad_tie.insert(path, serde_json::to_vec(&record).unwrap());
    assert!(decode_documents(&bad_tie).is_err());

    // Removing the imported result reverts verbatim to format 102, and resetting the limit to 10
    // reverts verbatim to format 101.
    apply(&mut s, REMOVE_EXTERNAL_IMPEDANCE, json!({"id": id}));
    assert_eq!(save(&s), tied_and_limited);
    apply(&mut s, SET_REMOVAL_LIMIT, json!({"board": board, "limit": crate::board::update::DEFAULT_REMOVAL_LIMIT}));
    assert_eq!(save(&s), tied_only);
}
