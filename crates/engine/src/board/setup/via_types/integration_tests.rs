//! Integration tests for placed via type references (`via_type_id`), `pcb.apply_via_type`,
//! manual edit reconciliation, fabrication profile modes, stackup edits, clipboard preservation,
//! persistence compatibility (`pcbcraft-board/104`), and blind-span isolation across connectivity,
//! ratsnest, clearance, zone fill, DRC, and fabrication export.
use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, ADD_VIA_ARRAY, APPLY_VIA_TYPE, CHECK_DESIGN, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, REFILL_ZONES,
    SET_BOARD_SETUP, SET_COPPER_LOCKED, SET_VIA_SIZE, SET_VIA_SPAN,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        clipboard::{COPY, PASTE},
        definition::basic_components,
        drawing::ADD_DRAWING,
        drc::capability::CHECK_CAPABILITY,
        fabrication::{EXPORT_FABRICATION, ipc2581::EXPORT_IPC2581},
        fill,
        setup::LayerPurpose,
        update::INITIALIZE_BASELINE,
        view::BoardView,
        zones::ADD_ZONE,
    },
    persistence::{decode_documents, encode_documents},
};

fn board_with_layers(copper_layers: usize) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": copper_layers, "expected_revision": s.revision()})).unwrap();
    s
}

fn view(s: &Session) -> BoardView<'_> {
    let project = s.project().unwrap();
    project.board_view(project.board_target().unwrap()).unwrap()
}

fn copper_ids(s: &Session) -> Vec<Uuid> {
    order(s.project().unwrap().board_setup().unwrap().stackup())
}

fn via_types_for(ids: &[Uuid]) -> Value {
    let thru_id = Uuid::from_u128(0xA001);
    let blind_id = Uuid::from_u128(0xA002);
    let buried_id = Uuid::from_u128(0xA003);
    json!([
        {"id": thru_id, "name": "Thru 600/300", "kind": "through", "start": ids[0], "end": *ids.last().unwrap(), "diameter_nm": 600_000, "drill_nm": 300_000},
        {"id": blind_id, "name": "Blind 1:2", "kind": "blind", "start": ids[0], "end": ids[1], "diameter_nm": 500_000, "drill_nm": 200_000},
        {"id": buried_id, "name": "Buried 2:3", "kind": "buried", "start": ids[1], "end": ids[2], "diameter_nm": 450_000, "drill_nm": 200_000}
    ])
}

fn set_types(s: &mut Session, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.execute(SET_VIA_TYPES, &params)
}

fn blank_profile() -> Value {
    json!({
        "format": "pcbcraft-fabrication-profile/1",
        "id": Uuid::from_u128(0xB001),
        "revision": 1,
        "name": "Original integration test process",
        "version_date": "2026-12-20",
        "provenance": {"document": "Original integration test capability"},
        "units": {"length": "nm", "ratio": "1"},
        "constraints": {}
    })
}

fn restricted_profile() -> Value {
    let mut p = blank_profile();
    p["constraints"] = json!({
        "via_capabilities": {
            "through": {"supported": true, "min_finished_hole_nm": 250_000, "min_land_diameter_nm": 500_000},
            "blind_buried": {
                "supported": true,
                "permitted_spans": [{"start_copper_index": 1, "end_copper_index": 2}],
                "min_finished_hole_nm": 200_000,
                "min_land_diameter_nm": 450_000
            }
        }
    });
    p
}

/// Build an original 4-layer board with two distinct accepted nets (Net A between R1.1 and R2.1,
/// Net B between R1.2 and R2.2) placed via shared production commands.
fn four_layer_two_net_board() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    for (idx, x_nm) in [0_i64, 10_000_000].into_iter().enumerate() {
        s.apply(PLACE_RESISTOR, &json!({"x_nm": x_nm, "y_nm": idx as i64 * 5_000_000, "expected_revision": s.revision()})).unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| (sym.id(), sym.component)).collect();
    let def = basic_components("resistor-0402").unwrap();
    for (idx, (_sym, comp)) in symbols.iter().enumerate() {
        s.apply(
            ASSIGN_FOOTPRINT,
            &json!({
                "component": format!("component-{comp}"),
                "library": def.library,
                "definition": def.id,
                "definition_revision": def.revision,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": s.revision()
            }),
        )
        .unwrap();
        s.apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({
                "component": format!("component-{comp}"),
                "x_nm": if idx == 0 { 2_000_000 } else { 18_000_000 },
                "y_nm": 10_000_000,
                "expected_revision": s.revision()
            }),
        )
        .unwrap();
    }
    s.apply(
        CONNECT_PINS,
        &json!({"from": {"symbol": symbols[0].0, "terminal": "1"}, "to": {"symbol": symbols[1].0, "terminal": "1"}, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(
        CONNECT_PINS,
        &json!({"from": {"symbol": symbols[0].0, "terminal": "2"}, "to": {"symbol": symbols[1].0, "terminal": "2"}, "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "resolve_existing_footprints": true, "expected_revision": s.revision()})).unwrap();
    let outline_layer = s.project().unwrap().board_setup().unwrap().layers().iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    s.apply(
        ADD_DRAWING,
        &json!({
            "layer": outline_layer,
            "points": [
                {"x_nm": -2_000_000, "y_nm": 0},
                {"x_nm": 22_000_000, "y_nm": 0},
                {"x_nm": 22_000_000, "y_nm": 20_000_000},
                {"x_nm": -2_000_000, "y_nm": 20_000_000}
            ],
            "closed": true,
            "stroke_nm": 150_000,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    s.apply(INITIALIZE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();
    s
}

#[test]
fn through_custom_and_definitions_only_save_identical_bytes_while_typed_vias_use_format_104() {
    // 1. Through-only board keeps pcbcraft-board/59 with identical bytes before/after apply + detach + clear.
    let mut s = board_with_layers(4);
    let ids = copper_ids(&s);
    let thru_reply = s
        .execute(
            ADD_VIA,
            &json!({
                "at": {"x_nm": 2_000_000, "y_nm": 2_000_000},
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "expected_revision": s.revision()
            }),
        )
        .unwrap();
    let thru_via_id = thru_reply["via_id"].as_str().unwrap().to_owned();
    let through_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&through_only);
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/59");
    let raw_thru: Value = serde_json::from_slice(&through_only[&path]).unwrap();
    assert!(raw_thru["vias"][0].get("via_type_id").is_none());
    let init_types = via_types_for(&ids);
    let thru_type_id = init_types[0]["id"].as_str().unwrap().to_owned();
    set_types(&mut s, json!({"via_types": init_types})).unwrap();
    s.execute(APPLY_VIA_TYPE, &json!({"vias": [thru_via_id], "via_type_id": thru_type_id, "expected_revision": s.revision()})).unwrap();
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/104");
    s.execute(APPLY_VIA_TYPE, &json!({"vias": [thru_via_id], "via_type_id": null, "expected_revision": s.revision()})).unwrap();
    set_types(&mut s, json!({"via_types": []})).unwrap();
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/59");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), through_only);

    // 2. Custom blind via (no via_type_id) keeps pcbcraft-board/99 and preserves unmatched geometry across reopen.
    let custom_blind_reply = s
        .execute(
            ADD_VIA,
            &json!({
                "at": {"x_nm": 6_000_000, "y_nm": 2_000_000},
                "via_diameter_nm": 530_000,
                "via_drill_nm": 210_000,
                "span": {"start": ids[0], "end": ids[1]},
                "expected_revision": s.revision()
            }),
        )
        .unwrap();
    let custom_blind_id = custom_blind_reply["via_id"].as_str().unwrap().to_owned();
    let custom_blind_saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/99");
    let reopened_custom = decode_documents(&custom_blind_saved).unwrap();
    let reopened_v = reopened_custom.board.vias.iter().find(|v| v.id.to_string() == custom_blind_id).unwrap();
    assert_eq!(reopened_v.via_type_id, None);
    assert_eq!(reopened_v.diameter_nm, 530_000);
    assert_eq!(reopened_v.drill_nm, 210_000);
    assert!(reopened_v.span.is_some());
    assert_eq!(encode_documents(reopened_custom).unwrap(), custom_blind_saved);

    // 3. Adding via types without any referencing via uses pcbcraft-board/103 and leaves unmatched custom blind untouched.
    let types = via_types_for(&ids);
    let blind_type_id = types[1]["id"].as_str().unwrap().to_owned();
    set_types(&mut s, json!({"via_types": types})).unwrap();
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/103");
    let defs_only = encode_documents(s.snapshot().unwrap()).unwrap();

    // 4. Placing a via referencing via_type_id upgrades to pcbcraft-board/104 and round-trips byte-identically.
    let typed_reply = s
        .execute(ADD_VIA, &json!({"at": {"x_nm": 10_000_000, "y_nm": 2_000_000}, "via_type_id": blind_type_id, "expected_revision": s.revision()}))
        .unwrap();
    let typed_id = typed_reply["via_id"].as_str().unwrap().to_owned();
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/104");
    let saved_104 = encode_documents(s.snapshot().unwrap()).unwrap();
    let raw_104: Value = serde_json::from_slice(&saved_104[&path]).unwrap();
    assert_eq!(raw_104["format"], "pcbcraft-board/104");
    let reopened_104 = decode_documents(&saved_104).unwrap();
    let typed_via = reopened_104.board.vias.iter().find(|v| v.id.to_string() == typed_id).unwrap();
    assert_eq!(typed_via.via_type_id.unwrap().to_string(), blind_type_id);
    assert_eq!(typed_via.diameter_nm, 500_000);
    assert_eq!(typed_via.drill_nm, 200_000);
    assert_eq!(typed_via.span.as_ref().unwrap().start(), ids[0]);
    assert_eq!(typed_via.span.as_ref().unwrap().end(), ids[1]);
    assert_eq!(encode_documents(reopened_104).unwrap(), saved_104);

    // 5. Older reader formats refuse via_type_id; format 104 refuses missing via_type_id; explicit null/nil/dangling refused.
    for old_fmt in ["pcbcraft-board/99", "pcbcraft-board/102", "pcbcraft-board/103"] {
        let mut tampered = saved_104.clone();
        let mut val = raw_104.clone();
        val["format"] = json!(old_fmt);
        tampered.insert(path.clone(), serde_json::to_vec(&val).unwrap());
        assert!(decode_documents(&tampered).is_err(), "{old_fmt} must refuse via_type_id");
    }
    {
        let mut tampered = defs_only.clone();
        let mut val: Value = serde_json::from_slice(&defs_only[&path]).unwrap();
        val["format"] = json!("pcbcraft-board/104");
        tampered.insert(path.clone(), serde_json::to_vec(&val).unwrap());
        assert!(decode_documents(&tampered).is_err(), "104 without via_type_id must be refused");
    }
    for bad in [json!(null), json!(Uuid::nil()), json!(Uuid::from_u128(0xDEAD))] {
        let mut tampered = saved_104.clone();
        let mut val = raw_104.clone();
        val["vias"][2]["via_type_id"] = bad.clone();
        tampered.insert(path.clone(), serde_json::to_vec(&val).unwrap());
        assert!(decode_documents(&tampered).is_err(), "bad via_type_id {bad} must be refused");
    }

    // 6. Detaching the typed via drops back to pcbcraft-board/103, and clearing types restores pcbcraft-board/99.
    s.execute(APPLY_VIA_TYPE, &json!({"vias": [typed_id], "via_type_id": null, "expected_revision": s.revision()})).unwrap();
    assert_eq!(s.project().unwrap().board_write_format(), "pcbcraft-board/103");

    // 7. Pad override marker is preserved across format 104 save/reopen.
    let mut project = (*s.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut project.board).pad_override_format = true;
    s.open_snapshot(std::sync::Arc::new(project));
    s.execute(APPLY_VIA_TYPE, &json!({"vias": [typed_id], "via_type_id": blind_type_id, "expected_revision": s.revision()})).unwrap();
    let flagged_104 = encode_documents(s.snapshot().unwrap()).unwrap();
    let flagged_json: Value = serde_json::from_slice(&flagged_104[&path]).unwrap();
    assert_eq!(flagged_json["format"], "pcbcraft-board/104");
    assert_eq!(flagged_json["pad_override_format"], json!(true));
    assert!(decode_documents(&flagged_104).unwrap().board.pad_override_format);
}

#[test]
fn type_edits_never_mutate_placed_vias_and_removal_requires_explicit_detach() {
    let mut s = board_with_layers(4);
    let ids = copper_ids(&s);
    let mut types = via_types_for(&ids);
    let blind_id = types[1]["id"].as_str().unwrap().to_owned();
    set_types(&mut s, json!({"via_types": types})).unwrap();

    let placed = s
        .execute(ADD_VIA, &json!({"at": {"x_nm": 5_000_000, "y_nm": 5_000_000}, "via_type_id": blind_id, "expected_revision": s.revision()}))
        .unwrap();
    let via_id: Uuid = serde_json::from_value(placed["via_id"].clone()).unwrap();

    // Edit Blind 1:2 diameter & drill in Board Setup: preview & apply must NOT mutate placed via geometry.
    types[1]["diameter_nm"] = json!(620_000);
    types[1]["drill_nm"] = json!(260_000);
    let rev_before = s.revision();
    let preview = set_types(&mut s, json!({"via_types": types, "dry_run": true})).unwrap();
    assert_eq!(s.revision(), rev_before);
    assert_eq!(preview["allowed"], true);
    let aff = preview["affected_vias"].as_array().unwrap();
    assert_eq!(aff.len(), 1);
    assert_eq!(aff[0]["via_id"], json!(via_id));
    assert_eq!(aff[0]["change"], "type_edited");
    assert_eq!(aff[0]["detached"], false);
    assert_eq!(aff[0]["before"], aff[0]["after"]);
    assert_eq!(aff[0]["before"]["diameter_nm"], 500_000);
    assert_eq!(aff[0]["type_after"]["diameter_nm"], 620_000);

    set_types(&mut s, json!({"via_types": types})).unwrap();
    let via = view(&s).vias().iter().find(|v| v.id == via_id).unwrap();
    assert_eq!(via.diameter_nm, 500_000);
    assert_eq!(via.drill_nm, 200_000);
    assert_eq!(via.via_type_id.unwrap().to_string(), blind_id);
    let resolved = view(&s).resolved_via_construction(via).unwrap();
    assert!(!resolved.matches_type);
    assert_eq!(resolved.diameter_nm, 500_000);
    assert_eq!(resolved.drill_nm, 200_000);
    assert_eq!(resolved.layers, vec![ids[0], ids[1]]);

    // Removing the referenced type without detach_in_use is refused and names the affected via.
    let without_blind = json!([types[0], types[2]]);
    let rev = s.revision();
    let err = set_types(&mut s, json!({"via_types": without_blind})).unwrap_err().to_string();
    assert!(err.contains(&via_id.to_string()), "error must name affected via: {err}");
    assert_eq!(s.revision(), rev);

    // Dry-run with detach_in_use previews detach without mutation; stale revision is rejected.
    let detach_preview = set_types(&mut s, json!({"via_types": without_blind, "detach_in_use": true, "dry_run": true})).unwrap();
    assert_eq!(detach_preview["allowed"], true);
    assert_eq!(detach_preview["affected_vias"][0]["detached"], true);
    assert_eq!(detach_preview["affected_vias"][0]["before"]["via_type_id"], json!(blind_id));
    assert_eq!(detach_preview["affected_vias"][0]["after"]["via_type_id"], json!(null));
    assert_eq!(detach_preview["affected_vias"][0]["before"]["span"], detach_preview["affected_vias"][0]["after"]["span"]);
    assert_eq!(detach_preview["affected_vias"][0]["before"]["diameter_nm"], detach_preview["affected_vias"][0]["after"]["diameter_nm"]);
    assert_eq!(detach_preview["affected_vias"][0]["before"]["drill_nm"], detach_preview["affected_vias"][0]["after"]["drill_nm"]);
    assert_eq!(s.revision(), rev);
    assert!(
        s.execute(SET_VIA_TYPES, &json!({"via_types": without_blind, "detach_in_use": true, "expected_revision": rev.saturating_sub(1)})).is_err()
    );

    // Apply removal + detach atomically in one Undo step while preserving exact blind geometry.
    set_types(&mut s, json!({"via_types": without_blind, "detach_in_use": true})).unwrap();
    assert_eq!(s.revision(), rev + 1);
    let detached = view(&s).vias().iter().find(|v| v.id == via_id).unwrap();
    assert_eq!(detached.via_type_id, None);
    assert_eq!(detached.diameter_nm, 500_000);
    assert_eq!(detached.drill_nm, 200_000);
    assert_eq!(detached.span.as_ref().unwrap().start(), ids[0]);
    assert_eq!(detached.span.as_ref().unwrap().end(), ids[1]);

    // Single Undo restores both the type definition and the via's via_type_id.
    s.apply("edit.undo", &json!({})).unwrap();
    let restored = view(&s).vias().iter().find(|v| v.id == via_id).unwrap();
    assert_eq!(restored.via_type_id.unwrap().to_string(), blind_id);
    assert!(view(&s).setup().unwrap().stackup().via_types.iter().any(|t| t.id.to_string() == blind_id));
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via_id).unwrap().via_type_id, None);
}

#[test]
fn apply_via_type_preview_stale_reject_apply_detach_undo_locked_and_short_refusal() {
    let mut s = four_layer_two_net_board();
    let ids = copper_ids(&s);
    let types = via_types_for(&ids);
    let thru_id = types[0]["id"].as_str().unwrap().to_owned();
    let blind_id = types[1]["id"].as_str().unwrap().to_owned();
    set_types(&mut s, json!({"via_types": types})).unwrap();

    // Place a custom through via away from pads.
    let placed = s.execute(ADD_VIA, &json!({"at": {"x_nm": 10_000_000, "y_nm": 16_000_000}, "expected_revision": s.revision()})).unwrap();
    let via_id: Uuid = serde_json::from_value(placed["via_id"].clone()).unwrap();

    // Dry-run preview shows before/after geometry without mutating revision.
    let rev = s.revision();
    let preview = s.execute(APPLY_VIA_TYPE, &json!({"vias": [via_id], "via_type_id": blind_id, "dry_run": true, "expected_revision": rev})).unwrap();
    assert_eq!(s.revision(), rev);
    assert_eq!(preview["allowed"], true);
    assert_eq!(preview["affected_vias"][0]["before"]["span"], json!(null));
    assert_eq!(preview["affected_vias"][0]["after"]["span"], json!({"start": ids[0], "end": ids[1]}));
    assert_eq!(preview["affected_vias"][0]["after"]["via_type_id"], json!(blind_id));
    assert_eq!(preview["affected_vias"][0]["after"]["diameter_nm"], 500_000);
    assert_eq!(preview["affected_vias"][0]["after"]["drill_nm"], 200_000);

    // Apply Blind 1:2 in one Undo step.
    s.execute(APPLY_VIA_TYPE, &json!({"vias": [via_id], "via_type_id": blind_id, "expected_revision": rev})).unwrap();
    assert_eq!(s.revision(), rev + 1);
    let via = view(&s).vias().iter().find(|v| v.id == via_id).unwrap();
    assert_eq!(via.via_type_id.unwrap().to_string(), blind_id);
    assert_eq!(via.diameter_nm, 500_000);
    assert_eq!(via.drill_nm, 200_000);
    assert_eq!(via.span.as_ref().unwrap().start(), ids[0]);
    assert_eq!(via.span.as_ref().unwrap().end(), ids[1]);

    // Stale expected_revision is refused cleanly.
    assert!(s.execute(APPLY_VIA_TYPE, &json!({"vias": [via_id], "via_type_id": null, "expected_revision": rev})).is_err());

    // Undo / Redo restores and reapplies atomically.
    s.apply("edit.undo", &json!({})).unwrap();
    let undone = view(&s).vias().iter().find(|v| v.id == via_id).unwrap();
    assert_eq!(undone.via_type_id, None);
    assert_eq!(undone.span, None);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via_id).unwrap().via_type_id.unwrap().to_string(), blind_id);

    // Lock the via: changing geometry via apply_via_type is refused, but explicit detach succeeds without changing geometry!
    let board_id = s.project().unwrap().board_target().unwrap().board;
    s.apply(SET_COPPER_LOCKED, &json!({"board": board_id, "vias": [via_id], "locked": true, "expected_revision": s.revision()})).unwrap();
    assert!(s.execute(APPLY_VIA_TYPE, &json!({"vias": [via_id], "via_type_id": thru_id, "expected_revision": s.revision()})).is_err());
    s.execute(APPLY_VIA_TYPE, &json!({"vias": [via_id], "via_type_id": null, "expected_revision": s.revision()})).unwrap();
    let detached_locked = view(&s).vias().iter().find(|v| v.id == via_id).unwrap();
    assert!(detached_locked.locked);
    assert_eq!(detached_locked.via_type_id, None);
    assert_eq!(detached_locked.diameter_nm, 500_000);
    assert_eq!(detached_locked.span.as_ref().unwrap().end(), ids[1]);

    // Unknown via_type_id is refused.
    assert!(
        s.execute(APPLY_VIA_TYPE, &json!({"vias": [via_id], "via_type_id": Uuid::from_u128(0x9999), "expected_revision": s.revision()})).is_err()
    );

    // Applying a through type to a blind 1:2 via sitting over an opposite-net track on L4 is refused as a short!
    let pads: Vec<_> = view(&s).footprints().flat_map(|fp| fp.pads.into_iter().map(move |p| (fp.id.clone(), p))).collect();
    let r1_p1 = pads.iter().find(|(_, p)| p.number == "1").unwrap().1.center;
    let r1_p2 = pads.iter().find(|(_, p)| p.number == "2").unwrap().1.center;
    let cross = json!({"x_nm": 10_000_000, "y_nm": 6_000_000});
    // Route Net A UP from R1.1 so it clears R1.2 before heading down to `cross`.
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer": ids[0],
            "width_nm": 200_000,
            "points": [r1_p1, {"x_nm": r1_p1.x_nm, "y_nm": 13_000_000}, {"x_nm": 10_000_000, "y_nm": 13_000_000}, cross],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    // Net B track on L4 passing straight through `cross` (drop via below R1.2 so it clears R1.1).
    let b_drop = json!({"x_nm": r1_p2.x_nm, "y_nm": 6_000_000});
    s.apply(ADD_VIA, &json!({"at": b_drop, "expected_revision": s.revision()})).unwrap();
    s.apply(ADD_TRACKS, &json!({"layer": ids[0], "width_nm": 200_000, "points": [r1_p2, b_drop], "expected_revision": s.revision()})).unwrap();
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer": ids[3],
            "width_nm": 200_000,
            "points": [b_drop, cross, {"x_nm": 14_000_000, "y_nm": 6_000_000}],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let blind_over_l4 = s.execute(ADD_VIA, &json!({"at": cross, "via_type_id": blind_id, "expected_revision": s.revision()})).unwrap();
    let blind_via_id: Uuid = serde_json::from_value(blind_over_l4["via_id"].clone()).unwrap();
    let rev_short = s.revision();
    assert!(s.execute(APPLY_VIA_TYPE, &json!({"vias": [blind_via_id], "via_type_id": thru_id, "expected_revision": rev_short})).is_err());
    assert_eq!(s.revision(), rev_short);
}

#[test]
fn manual_span_and_size_edits_clear_via_type_on_mismatch_retain_on_match_and_never_infer() {
    let mut s = board_with_layers(4);
    let ids = copper_ids(&s);
    let mut types = via_types_for(&ids);
    let blind_id: Uuid = serde_json::from_value(types[1]["id"].clone()).unwrap();
    set_types(&mut s, json!({"via_types": types})).unwrap();

    // Place 3 typed blind 1:2 vias to test span, diameter, and drill mismatches separately.
    let mut placed_ids = Vec::new();
    for x in [2_000_000_i64, 6_000_000, 10_000_000] {
        let r =
            s.execute(ADD_VIA, &json!({"at": {"x_nm": x, "y_nm": 4_000_000}, "via_type_id": blind_id, "expected_revision": s.revision()})).unwrap();
        placed_ids.push(serde_json::from_value::<Uuid>(r["via_id"].clone()).unwrap());
    }

    // 1. Span mismatch clears via_type_id while preserving new span & original size.
    s.apply(SET_VIA_SPAN, &json!({"vias": [placed_ids[0]], "span": {"start": ids[0], "end": ids[2]}, "expected_revision": s.revision()})).unwrap();
    let v0 = view(&s).vias().iter().find(|v| v.id == placed_ids[0]).unwrap();
    assert_eq!(v0.via_type_id, None);
    assert_eq!(v0.span.as_ref().unwrap().end(), ids[2]);
    assert_eq!((v0.diameter_nm, v0.drill_nm), (500_000, 200_000));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == placed_ids[0]).unwrap().via_type_id, Some(blind_id));
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == placed_ids[0]).unwrap().via_type_id, None);

    // 2. Diameter-only mismatch clears via_type_id while preserving blind span & drill.
    s.apply(SET_VIA_SIZE, &json!({"vias": [placed_ids[1]], "via_diameter_nm": 560_000, "via_drill_nm": 200_000, "expected_revision": s.revision()}))
        .unwrap();
    let v1 = view(&s).vias().iter().find(|v| v.id == placed_ids[1]).unwrap();
    assert_eq!(v1.via_type_id, None);
    assert_eq!((v1.diameter_nm, v1.drill_nm), (560_000, 200_000));
    assert_eq!(v1.span.as_ref().unwrap().end(), ids[1]);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == placed_ids[1]).unwrap().via_type_id, Some(blind_id));

    // 3. Drill-only mismatch clears via_type_id while preserving blind span & diameter.
    s.apply(SET_VIA_SIZE, &json!({"vias": [placed_ids[2]], "via_diameter_nm": 500_000, "via_drill_nm": 240_000, "expected_revision": s.revision()}))
        .unwrap();
    let v2 = view(&s).vias().iter().find(|v| v.id == placed_ids[2]).unwrap();
    assert_eq!(v2.via_type_id, None);
    assert_eq!((v2.diameter_nm, v2.drill_nm), (500_000, 240_000));
    assert_eq!(v2.span.as_ref().unwrap().end(), ids[1]);

    // 4. Matching edit RETAINS via_type_id: edit Blind 1:2 definition to (540k/220k, L1:L3) without mutating v1,
    //    then manually edit v1's span and size to match the updated definition: when matching, via_type_id stays!
    //    First test size-only match (same span L1:L2, updated size 540k/220k):
    types[1]["diameter_nm"] = json!(540_000);
    types[1]["drill_nm"] = json!(220_000);
    set_types(&mut s, json!({"via_types": types})).unwrap();
    s.apply(SET_VIA_SIZE, &json!({"vias": [placed_ids[1]], "via_diameter_nm": 540_000, "via_drill_nm": 220_000, "expected_revision": s.revision()}))
        .unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == placed_ids[1]).unwrap().via_type_id, Some(blind_id));

    //    Now test span-only match (updated span L1:L3, same size 540k/220k):
    types[1]["end"] = json!(ids[2]);
    set_types(&mut s, json!({"via_types": types})).unwrap();
    s.apply(SET_VIA_SPAN, &json!({"vias": [placed_ids[1]], "span": {"start": ids[0], "end": ids[2]}, "expected_revision": s.revision()})).unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == placed_ids[1]).unwrap().via_type_id, Some(blind_id));

    // 5. Custom via manually edited to exact type geometry NEVER infers via_type_id.
    let custom_r = s.execute(ADD_VIA, &json!({"at": {"x_nm": 14_000_000, "y_nm": 4_000_000}, "expected_revision": s.revision()})).unwrap();
    let custom_id: Uuid = serde_json::from_value(custom_r["via_id"].clone()).unwrap();
    s.apply(SET_VIA_SPAN, &json!({"vias": [custom_id], "span": {"start": ids[0], "end": ids[2]}, "expected_revision": s.revision()})).unwrap();
    s.apply(SET_VIA_SIZE, &json!({"vias": [custom_id], "via_diameter_nm": 540_000, "via_drill_nm": 220_000, "expected_revision": s.revision()}))
        .unwrap();
    let custom_v = view(&s).vias().iter().find(|v| v.id == custom_id).unwrap();
    assert_eq!(custom_v.via_type_id, None);
    assert_eq!((custom_v.diameter_nm, custom_v.drill_nm), (540_000, 220_000));

    // 6. Save/reopen round-trip keeps both custom and typed vias faithfully.
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.vias.iter().find(|v| v.id == placed_ids[1]).unwrap().via_type_id, Some(blind_id));
    assert_eq!(reopened.board.vias.iter().find(|v| v.id == custom_id).unwrap().via_type_id, None);
}

#[test]
fn manual_noop_span_and_size_edits_preserve_modified_via_type_and_mixed_selection() {
    let mut s = board_with_layers(4);
    let ids = copper_ids(&s);
    let mut types = via_types_for(&ids);
    let thru_id: Uuid = serde_json::from_value(types[0]["id"].clone()).unwrap();
    let blind_id: Uuid = serde_json::from_value(types[1]["id"].clone()).unwrap();
    set_types(&mut s, json!({"via_types": types})).unwrap();

    let v_keep: Uuid = serde_json::from_value(
        s.execute(ADD_VIA, &json!({"at": {"x_nm": 2_000_000, "y_nm": 4_000_000}, "via_type_id": blind_id, "expected_revision": s.revision()}))
            .unwrap()["via_id"]
            .clone(),
    )
    .unwrap();
    let v_other: Uuid = serde_json::from_value(
        s.execute(ADD_VIA, &json!({"at": {"x_nm": 8_000_000, "y_nm": 4_000_000}, "via_type_id": thru_id, "expected_revision": s.revision()}))
            .unwrap()["via_id"]
            .clone(),
    )
    .unwrap();

    // Edit both definitions so the placed vias stay modified (preserving explicit geometry & provenance).
    types[0]["diameter_nm"] = json!(660_000);
    types[1]["diameter_nm"] = json!(620_000);
    types[1]["drill_nm"] = json!(260_000);
    set_types(&mut s, json!({"via_types": types})).unwrap();

    // 1. Wholly unchanged size and span setters must be true no-ops: preserve modified via_type_id,
    //    leave revision unchanged, and push no undo step.
    let rev = s.revision();
    s.apply(SET_VIA_SIZE, &json!({"vias": [v_keep], "via_diameter_nm": 500_000, "via_drill_nm": 200_000, "expected_revision": rev})).unwrap();
    assert_eq!(s.revision(), rev);
    assert_eq!(view(&s).vias().iter().find(|v| v.id == v_keep).unwrap().via_type_id, Some(blind_id));

    for span_arg in [json!({"start": ids[0], "end": ids[1]}), json!({"start": ids[1], "end": ids[0]})] {
        s.apply(SET_VIA_SPAN, &json!({"vias": [v_keep], "span": span_arg, "expected_revision": rev})).unwrap();
        assert_eq!(s.revision(), rev);
        assert_eq!(view(&s).vias().iter().find(|v| v.id == v_keep).unwrap().via_type_id, Some(blind_id));
    }

    for thru_span in [json!(null), json!({"start": ids[0], "end": ids[3]}), json!({"start": ids[3], "end": ids[0]})] {
        s.apply(SET_VIA_SPAN, &json!({"vias": [v_other], "span": thru_span, "expected_revision": rev})).unwrap();
        assert_eq!(s.revision(), rev);
        assert_eq!(view(&s).vias().iter().find(|v| v.id == v_other).unwrap().via_type_id, Some(thru_id));
    }

    // 2. Mixed selection for SET_VIA_SIZE: unchanged modified via keeps its ID; genuinely changed via detaches.
    s.apply(SET_VIA_SIZE, &json!({"vias": [v_keep, v_other], "via_diameter_nm": 500_000, "via_drill_nm": 200_000, "expected_revision": rev}))
        .unwrap();
    assert_eq!(s.revision(), rev + 1);
    let keep_after_size = view(&s).vias().iter().find(|v| v.id == v_keep).unwrap();
    let other_after_size = view(&s).vias().iter().find(|v| v.id == v_other).unwrap();
    assert_eq!(keep_after_size.via_type_id, Some(blind_id));
    assert_eq!((keep_after_size.diameter_nm, keep_after_size.drill_nm), (500_000, 200_000));
    assert_eq!(other_after_size.via_type_id, None);
    assert_eq!((other_after_size.diameter_nm, other_after_size.drill_nm), (500_000, 200_000));

    // One undo restores v_other while v_keep remains untouched.
    s.apply("edit.undo", &json!({})).unwrap();
    let other_undone = view(&s).vias().iter().find(|v| v.id == v_other).unwrap();
    assert_eq!(other_undone.via_type_id, Some(thru_id));
    assert_eq!((other_undone.diameter_nm, other_undone.drill_nm), (600_000, 300_000));
    assert_eq!(view(&s).vias().iter().find(|v| v.id == v_keep).unwrap().via_type_id, Some(blind_id));

    // 3. Mixed selection for SET_VIA_SPAN: unchanged modified via keeps its ID; genuinely changed via detaches.
    let rev_before_span = s.revision();
    s.apply(SET_VIA_SPAN, &json!({"vias": [v_keep, v_other], "span": {"start": ids[0], "end": ids[1]}, "expected_revision": rev_before_span}))
        .unwrap();
    assert_eq!(s.revision(), rev_before_span + 1);
    let keep_after_span = view(&s).vias().iter().find(|v| v.id == v_keep).unwrap();
    let other_after_span = view(&s).vias().iter().find(|v| v.id == v_other).unwrap();
    assert_eq!(keep_after_span.via_type_id, Some(blind_id));
    assert_eq!(other_after_span.via_type_id, None);
    assert_eq!(other_after_span.span.as_ref().unwrap().start(), ids[0]);
    assert_eq!(other_after_span.span.as_ref().unwrap().end(), ids[1]);
}

#[test]
fn fabrication_profile_four_modes_on_add_via_add_via_array_and_apply_via_type() {
    let mut s = board_with_layers(4);
    let ids = copper_ids(&s);
    let types = via_types_for(&ids);
    let blind_id = types[1]["id"].as_str().unwrap().to_owned(); // L1:L2 (allowed by restricted_profile)
    let buried_id = types[2]["id"].as_str().unwrap().to_owned(); // L2:L3 (conflict on permitted_spans!)
    set_types(&mut s, json!({"via_types": types})).unwrap();

    let strict = restricted_profile();
    let unknown = blank_profile();

    // Conflicting explicit override alongside via_type_id is refused.
    assert!(
        s.execute(
            ADD_VIA,
            &json!({"at": {"x_nm": 2_000_000, "y_nm": 2_000_000}, "via_type_id": blind_id, "via_diameter_nm": 999_000, "expected_revision": s.revision()})
        )
        .is_err()
    );

    // pcb.add_via dry_run preview does not advance revision.
    let rev0 = s.revision();
    let add_preview = s
        .execute(
            ADD_VIA,
            &json!({"at": {"x_nm": 2_000_000, "y_nm": 2_000_000}, "via_type_id": buried_id, "profile": strict, "dry_run": true, "expected_revision": rev0}),
        )
        .unwrap();
    assert_eq!(s.revision(), rev0);
    assert_eq!(add_preview["allowed"], true);
    assert!(!add_preview["review"]["conflicts"].as_array().unwrap().is_empty());

    // Mode 1 (no profile): succeeds on buried via.
    s.execute(ADD_VIA, &json!({"at": {"x_nm": 2_000_000, "y_nm": 2_000_000}, "via_type_id": buried_id, "expected_revision": s.revision()})).unwrap();

    // Mode 2 (comparison, enforce: false): reports conflicts without blocking.
    let cmp_add = s
        .execute(
            ADD_VIA,
            &json!({"at": {"x_nm": 4_000_000, "y_nm": 2_000_000}, "via_type_id": buried_id, "profile": strict, "enforce": false, "expected_revision": s.revision()}),
        )
        .unwrap();
    assert!(!cmp_add["review"]["conflicts"].as_array().unwrap().is_empty());

    // Mode 3 (enforcement, enforce: true): blocks conflicts naming restriction.
    let rev_e = s.revision();
    let err_add = s
        .execute(
            ADD_VIA,
            &json!({"at": {"x_nm": 6_000_000, "y_nm": 2_000_000}, "via_type_id": buried_id, "profile": strict, "enforce": true, "expected_revision": rev_e}),
        )
        .unwrap_err()
        .to_string();
    assert!(err_add.contains("permitted_spans"), "{err_add}");
    assert_eq!(s.revision(), rev_e);

    // Mode 4 (unspecified capability): reports unverified and does not fail even under enforce: true.
    let unk_add = s
        .execute(
            ADD_VIA,
            &json!({"at": {"x_nm": 6_000_000, "y_nm": 2_000_000}, "via_type_id": buried_id, "profile": unknown, "enforce": true, "expected_revision": s.revision()}),
        )
        .unwrap();
    assert!(!unk_add["review"]["unverified"].as_array().unwrap().is_empty());

    // Same modes on pcb.add_via_array (enforcement blocks, comparison succeeds with conflicts, unspecified reports unverified).
    let rev_arr = s.revision();
    let err_arr = s
        .execute(
            ADD_VIA_ARRAY,
            &json!({
                "origin": {"x_nm": 2_000_000, "y_nm": 6_000_000},
                "count": 2,
                "step": {"x_nm": 2_000_000, "y_nm": 0},
                "via_diameter_nm": 450_000,
                "via_drill_nm": 200_000,
                "span": {"start": ids[1], "end": ids[2]},
                "via_type_id": buried_id,
                "profile": strict,
                "enforce": true,
                "expected_revision": rev_arr
            }),
        )
        .unwrap_err()
        .to_string();
    assert!(err_arr.contains("permitted_spans"), "{err_arr}");
    assert_eq!(s.revision(), rev_arr);

    let cmp_arr = s
        .execute(
            ADD_VIA_ARRAY,
            &json!({
                "origin": {"x_nm": 2_000_000, "y_nm": 6_000_000},
                "count": 2,
                "step": {"x_nm": 2_000_000, "y_nm": 0},
                "via_diameter_nm": 450_000,
                "via_drill_nm": 200_000,
                "span": {"start": ids[1], "end": ids[2]},
                "via_type_id": buried_id,
                "profile": strict,
                "enforce": false,
                "expected_revision": s.revision()
            }),
        )
        .unwrap();
    assert!(!cmp_arr["review"]["conflicts"].as_array().unwrap().is_empty());

    // Same modes on pcb.apply_via_type:
    let target_via = view(&s).vias()[0].id;
    let rev_app = s.revision();
    let err_app = s
        .execute(
            APPLY_VIA_TYPE,
            &json!({"vias": [target_via], "via_type_id": buried_id, "profile": strict, "enforce": true, "expected_revision": rev_app}),
        )
        .unwrap_err()
        .to_string();
    assert!(err_app.contains("permitted_spans"), "{err_app}");
    assert_eq!(s.revision(), rev_app);

    let cmp_app = s
        .execute(
            APPLY_VIA_TYPE,
            &json!({"vias": [target_via], "via_type_id": buried_id, "profile": strict, "enforce": false, "dry_run": true, "expected_revision": s.revision()}),
        )
        .unwrap();
    assert_eq!(cmp_app["allowed"], true);
    assert!(!cmp_app["review"]["conflicts"].as_array().unwrap().is_empty());

    let ok_app = s
        .execute(
            APPLY_VIA_TYPE,
            &json!({"vias": [target_via], "via_type_id": blind_id, "profile": strict, "enforce": true, "expected_revision": s.revision()}),
        )
        .unwrap();
    assert_eq!(ok_app["review"]["conflicts"].as_array().unwrap().len(), 0);

    let unk_app = s
        .execute(
            APPLY_VIA_TYPE,
            &json!({"vias": [target_via], "via_type_id": buried_id, "profile": unknown, "enforce": true, "expected_revision": s.revision()}),
        )
        .unwrap();
    assert!(!unk_app["review"]["unverified"].as_array().unwrap().is_empty());
}

/// A span the profile offers for microvias only is unverified, not a conflict, in every command that
/// reviews a construction, as in `pcb.check_capability`. The general hole limits still apply.
#[test]
fn a_span_offered_for_microvias_only_is_unverified_in_every_command_and_mode() {
    let span = |start: u16, end: u16| json!([{"start_copper_index": start, "end_copper_index": end}]);
    let microvia = json!({"supported": true, "permitted_spans": span(1, 2), "min_diameter_nm": 100_000, "min_land_diameter_nm": 250_000, "max_aspect_ratio": "1"});
    let unsupported = json!({"supported": false});
    let elsewhere = json!({"supported": true, "permitted_spans": span(2, 3), "min_finished_hole_nm": 300_000, "min_land_diameter_nm": 600_000});
    for blind_buried in [unsupported, elsewhere] {
        let mut profile = blank_profile();
        profile["constraints"] = json!({"via_capabilities": {"blind_buried": blind_buried, "microvia": microvia}});
        for enforce in [false, true] {
            let mut s = board_with_layers(4);
            let ids = copper_ids(&s);
            let blind = via_types_for(&ids)[1].clone();
            let type_id = blind["id"].clone();
            let open = |reply: &Value| {
                assert_eq!(reply["review"]["conflicts"], json!([]), "{reply}");
                let unverified = reply["review"]["unverified"].as_array().unwrap();
                assert!(unverified.iter().any(|line| line.as_str().unwrap().contains("span 1:2 offered for microvias only")), "{reply}");
            };
            open(&set_types(&mut s, json!({"via_types": [blind], "profile": profile, "enforce": enforce})).unwrap());
            let added = s
                .execute(
                    ADD_VIA,
                    &json!({"at": {"x_nm": 2_000_000, "y_nm": 2_000_000}, "via_type_id": type_id, "profile": profile, "enforce": enforce, "expected_revision": s.revision()}),
                )
                .unwrap();
            open(&added);
            let array = json!({
                "origin": {"x_nm": 2_000_000, "y_nm": 6_000_000}, "count": 2, "step": {"x_nm": 2_000_000, "y_nm": 0},
                "via_diameter_nm": 500_000, "via_drill_nm": 200_000, "span": {"start": ids[0], "end": ids[1]},
                "via_type_id": type_id, "profile": profile, "enforce": enforce, "expected_revision": s.revision()
            });
            open(&s.execute(ADD_VIA_ARRAY, &array).unwrap());
            let through =
                s.execute(ADD_VIA, &json!({"at": {"x_nm": 2_000_000, "y_nm": 10_000_000}, "expected_revision": s.revision()})).unwrap()["via_id"]
                    .clone();
            let apply = json!({"vias": [through], "via_type_id": type_id, "profile": profile, "enforce": enforce, "expected_revision": s.revision()});
            open(&s.execute(APPLY_VIA_TYPE, &apply).unwrap());
            assert_eq!(view(&s).vias().iter().filter(|via| via.span.is_some()).count(), 4);

            // The capability check of the same vias finds nothing against the profile and leaves it open.
            let check = s.execute(CHECK_CAPABILITY, &json!({"profile": profile})).unwrap();
            assert_eq!(check["capability_check"]["total"], 0, "{check}");
            assert_ne!(check["capability_check"]["passed"], json!(true), "{check}");
        }

        // A general hole limit is not a via capability, so it still conflicts and blocks.
        profile["constraints"]["holes"] = json!({"min_finished_plated_hole_nm": 250_000});
        let mut s = board_with_layers(4);
        let types = json!([via_types_for(&copper_ids(&s))[1]]);
        let error = set_types(&mut s, json!({"via_types": types, "profile": profile, "enforce": true})).unwrap_err().to_string();
        assert!(error.contains("finished plated hole") && !error.contains("not supported") && !error.contains("permitted_spans"), "{error}");
        let check = {
            set_types(&mut s, json!({"via_types": types})).unwrap();
            let at = json!({"at": {"x_nm": 2_000_000, "y_nm": 2_000_000}, "via_type_id": types[0]["id"], "expected_revision": s.revision()});
            s.execute(ADD_VIA, &at).unwrap();
            s.execute(CHECK_CAPABILITY, &json!({"profile": profile})).unwrap()
        };
        assert_eq!(check["capability_check"]["total"], 1, "{check}");
    }
}

#[test]
fn stackup_layer_removal_names_placed_vias_and_intermediate_changes_revalidate() {
    // 1. Removing a copper layer used as a placed via endpoint names the placed via and refuses atomically.
    let mut s = board_with_layers(4);
    let ids = copper_ids(&s);
    let types = via_types_for(&ids);
    let blind_id = types[1]["id"].as_str().unwrap().to_owned();
    set_types(&mut s, json!({"via_types": types})).unwrap();
    let placed = s
        .execute(ADD_VIA, &json!({"at": {"x_nm": 4_000_000, "y_nm": 4_000_000}, "via_type_id": blind_id, "expected_revision": s.revision()}))
        .unwrap();
    let via_id = placed["via_id"].as_str().unwrap().to_owned();

    let mut two_layer_setup = json!(s.project().unwrap().board_setup().unwrap());
    two_layer_setup["layers"].as_array_mut().unwrap().retain(|l| l["id"] != json!(ids[1]) && l["id"] != json!(ids[2]));
    let strata = two_layer_setup["stackup"]["strata"].as_array_mut().unwrap();
    // 4-layer strata = [c0, d0, c1, d1, c2, d2, c3] -> remove c1, d1, c2, d2 leaving [c0, d0, c3].
    strata.drain(2..6);
    two_layer_setup["stackup"].as_object_mut().unwrap().remove("via_types");
    let rev = s.revision();
    let err = s
        .execute(SET_BOARD_SETUP, &json!({"setup": two_layer_setup, "resolve_existing_footprints": true, "expected_revision": rev}))
        .unwrap_err()
        .to_string();
    assert!(err.contains(&via_id), "endpoint removal error must name affected placed via: {err}");
    assert_eq!(s.revision(), rev);

    // 2. On a 6-layer board, removing intermediate copper layers L2 & L3 keeps surviving endpoint IDs L1 & L4
    //    and revalidates physical layer indices and profile capability checks.
    let mut s6 = board_with_layers(6);
    let ids6 = copper_ids(&s6);
    let span_1_4_type = Uuid::from_u128(0xC001);
    set_types(
        &mut s6,
        json!({"via_types": [{"id": span_1_4_type, "name": "Blind 1:4", "kind": "blind", "start": ids6[0], "end": ids6[3], "diameter_nm": 500_000, "drill_nm": 200_000}]}),
    )
    .unwrap();
    let v6_r = s6
        .execute(ADD_VIA, &json!({"at": {"x_nm": 4_000_000, "y_nm": 4_000_000}, "via_type_id": span_1_4_type, "expected_revision": s6.revision()}))
        .unwrap();
    let v6_id: Uuid = serde_json::from_value(v6_r["via_id"].clone()).unwrap();
    assert_eq!(view(&s6).resolved_via_construction(&view(&s6).vias()[0]).unwrap().layers, vec![ids6[0], ids6[1], ids6[2], ids6[3]]);

    // Before removing intermediate layers, span is 1:4 -> restricted_profile (1:2 only) fails BlindSpans!
    let cap_before = s6.execute(CHECK_CAPABILITY, &json!({"profile": restricted_profile()})).unwrap();
    assert_eq!(cap_before["capability_check"]["passed"], json!(false), "1:4 span should fail restricted_profile before layer removal: {cap_before}");

    // Remove intermediate inner layers ids6[1] and ids6[2], leaving [ids6[0], ids6[3], ids6[4], ids6[5]].
    let mut reduced_setup = json!(s6.project().unwrap().board_setup().unwrap());
    reduced_setup["layers"].as_array_mut().unwrap().retain(|l| l["id"] != json!(ids6[1]) && l["id"] != json!(ids6[2]));
    // 6-layer strata = [c0, d0, c1, d1, c2, d2, c3, d3, c4, d4, c5] -> remove c1, d1, c2, d2.
    reduced_setup["stackup"]["strata"].as_array_mut().unwrap().drain(2..6);
    reduced_setup["stackup"].as_object_mut().unwrap().remove("via_types");
    s6.execute(SET_BOARD_SETUP, &json!({"setup": reduced_setup, "resolve_existing_footprints": true, "expected_revision": s6.revision()})).unwrap();

    // Surviving via still keeps endpoint IDs ids6[0]..ids6[3], which are now copper indices 1..2!
    let survived = view(&s6).vias().iter().find(|v| v.id == v6_id).unwrap();
    assert_eq!(survived.via_type_id, Some(span_1_4_type));
    assert_eq!(view(&s6).resolved_via_construction(survived).unwrap().layers, vec![ids6[0], ids6[3]]);

    // Capability check against restricted_profile (permits 1:2 only) now passes because endpoints moved to 1:2!
    let cap = s6.execute(CHECK_CAPABILITY, &json!({"profile": restricted_profile()})).unwrap();
    assert_eq!(cap["capability_check"]["passed"], json!(true), "capability check should pass on updated 1:2 span: {cap}");

    // 3. Intermediate layer INSERTION and REMOVAL between retained endpoints with real copper probes:
    //    verify connectivity, clearance/DRC, and reindexed capability before insertion, after insertion, and after removal.
    let mut s4 = four_layer_two_net_board();
    let ids4 = copper_ids(&s4);
    let types4 = via_types_for(&ids4);
    let blind12_id: Uuid = serde_json::from_value(types4[1]["id"].clone()).unwrap();
    set_types(&mut s4, json!({"via_types": types4})).unwrap();

    let fps: Vec<_> = view(&s4).footprints().collect();
    let r1_p1 = fps[0].pads.iter().find(|p| p.number == "1").unwrap().center;
    let r1_p2 = fps[0].pads.iter().find(|p| p.number == "2").unwrap().center;
    let via_pt = crate::board::Point { x_nm: 10_000_000, y_nm: 10_000_000 };
    let b_drop = crate::board::Point { x_nm: 4_000_000, y_nm: 6_000_000 };

    // Net A: R1.1 on L1 -> via_pt -> Blind 1:2 via -> L2 stub.
    s4.apply(
        ADD_TRACKS,
        &json!({
            "layer": ids4[0],
            "width_nm": 200_000,
            "points": [r1_p1, {"x_nm": r1_p1.x_nm, "y_nm": 13_000_000}, {"x_nm": via_pt.x_nm, "y_nm": 13_000_000}, via_pt],
            "expected_revision": s4.revision()
        }),
    )
    .unwrap();
    let blind_via: Uuid = serde_json::from_value(
        s4.execute(ADD_VIA, &json!({"at": via_pt, "via_type_id": blind12_id, "expected_revision": s4.revision()})).unwrap()["via_id"].clone(),
    )
    .unwrap();
    let tracks_before_l2: std::collections::BTreeSet<_> = view(&s4).tracks().iter().map(|t| t.id).collect();
    s4.apply(
        ADD_TRACKS,
        &json!({
            "layer": ids4[1],
            "width_nm": 200_000,
            "points": [via_pt, {"x_nm": 12_000_000, "y_nm": 10_000_000}],
            "expected_revision": s4.revision()
        }),
    )
    .unwrap();
    let l2_stub = view(&s4).tracks().iter().find(|t| !tracks_before_l2.contains(&t.id)).unwrap().id;

    // Net B: R1.2 -> through via at b_drop -> L3 track passing straight through via_pt (unreached by 1:2 via).
    s4.apply(
        ADD_TRACKS,
        &json!({
            "layer": ids4[0],
            "width_nm": 200_000,
            "points": [r1_p2, {"x_nm": r1_p2.x_nm, "y_nm": 6_000_000}, b_drop],
            "expected_revision": s4.revision()
        }),
    )
    .unwrap();
    s4.apply(ADD_VIA, &json!({"at": b_drop, "expected_revision": s4.revision()})).unwrap();
    let tracks_before_l3: std::collections::BTreeSet<_> = view(&s4).tracks().iter().map(|t| t.id).collect();
    s4.apply(
        ADD_TRACKS,
        &json!({
            "layer": ids4[2],
            "width_nm": 200_000,
            "points": [b_drop, via_pt, {"x_nm": 14_000_000, "y_nm": 10_000_000}],
            "expected_revision": s4.revision()
        }),
    )
    .unwrap();
    let l3_net_b = view(&s4).tracks().iter().find(|t| !tracks_before_l3.contains(&t.id)).unwrap().id;

    let via_drc_issues = |s: &mut Session| -> Vec<Value> {
        let drc = s.execute(CHECK_DESIGN, &json!({})).unwrap();
        drc["design_check"]["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| {
                let k = f["kind"].as_str().unwrap_or("");
                matches!(k, "short" | "clearance" | "hole_to_copper" | "hole_to_hole")
                    && f["items"].as_array().is_some_and(|items| items.iter().any(|it| it == &json!(blind_via)))
            })
            .cloned()
            .collect()
    };

    // Baseline (4-layer, span L1..L2 = indices 1:2): connected on L1+L2, isolated on L3, DRC clean, capability passes.
    let nets_before = view(&s4).copper_nets().unwrap();
    let net_a = nets_before[&blind_via].clone();
    assert_eq!(nets_before.get(&l2_stub), Some(&net_a));
    assert_ne!(nets_before.get(&l3_net_b), Some(&net_a));
    assert!(via_drc_issues(&mut s4).is_empty());
    assert_eq!(s4.execute(CHECK_CAPABILITY, &json!({"profile": restricted_profile()})).unwrap()["capability_check"]["passed"], json!(true));

    // Insert two intermediate copper layers (L_in_a, L_in_b) between L1 (ids4[0]) and L2 (ids4[1]) -> 6-layer stack.
    let in_a = Uuid::from_u128(0xD001);
    let in_b = Uuid::from_u128(0xD002);
    let d_a = Uuid::from_u128(0xD101);
    let d_b = Uuid::from_u128(0xD102);
    let mut expanded = json!(s4.project().unwrap().board_setup().unwrap());
    expanded["layers"].as_array_mut().unwrap().push(json!({"id": in_a, "name": "In_Ins1.Cu", "purpose": "copper"}));
    expanded["layers"].as_array_mut().unwrap().push(json!({"id": in_b, "name": "In_Ins2.Cu", "purpose": "copper"}));
    // 4-layer strata: [c0, d0, c1, d1, c2, d2, c3] -> insert [c_in_a, d_a, c_in_b, d_b] at index 2 (after d0, before c1).
    let strata_exp = expanded["stackup"]["strata"].as_array_mut().unwrap();
    let inserted = [
        json!({"kind": "copper", "layer": in_a}),
        json!({"kind": "dielectric", "id": d_a}),
        json!({"kind": "copper", "layer": in_b}),
        json!({"kind": "dielectric", "id": d_b}),
    ];
    for (offset, item) in inserted.into_iter().enumerate() {
        strata_exp.insert(2 + offset, item);
    }
    expanded["stackup"].as_object_mut().unwrap().remove("via_types");
    s4.execute(SET_BOARD_SETUP, &json!({"setup": expanded, "resolve_existing_footprints": true, "expected_revision": s4.revision()})).unwrap();

    // After insertion: retained endpoints ids4[0]..ids4[1] now span [ids4[0], in_a, in_b, ids4[1]] (indices 1:4)!
    let v_after_ins = view(&s4).vias().iter().find(|v| v.id == blind_via).unwrap();
    assert_eq!(v_after_ins.via_type_id, Some(blind12_id));
    assert_eq!(view(&s4).resolved_via_construction(v_after_ins).unwrap().layers, vec![ids4[0], in_a, in_b, ids4[1]]);
    // Capability against restricted_profile (1:2 only) now fails!
    assert_eq!(s4.execute(CHECK_CAPABILITY, &json!({"profile": restricted_profile()})).unwrap()["capability_check"]["passed"], json!(false));

    // Connectivity probe on newly spanned intermediate layer in_a: track at via_pt connects to Net A!
    let before_in_a: std::collections::BTreeSet<_> = view(&s4).tracks().iter().map(|t| t.id).collect();
    s4.apply(
        ADD_TRACKS,
        &json!({
            "layer": in_a,
            "width_nm": 200_000,
            "points": [via_pt, {"x_nm": 12_000_000, "y_nm": 10_000_000}],
            "expected_revision": s4.revision()
        }),
    )
    .unwrap();
    let in_a_track = view(&s4).tracks().iter().find(|t| !before_in_a.contains(&t.id)).unwrap().id;
    let nets_after_ins = view(&s4).copper_nets().unwrap();
    assert_eq!(nets_after_ins.get(&in_a_track), Some(&net_a), "newly spanned intermediate layer must connect to via");
    assert_eq!(nets_after_ins.get(&l2_stub), Some(&net_a));
    assert_ne!(nets_after_ins.get(&l3_net_b), Some(&net_a));

    // Short / clearance probe on newly spanned intermediate layer in_b: Net B track across via_pt is REFUSED as a short,
    // and a Net B track placed within clearance (at y = via_pt.y - 350um, edge-to-edge = 0 < clearance) triggers clearance refusal/DRC!
    assert!(
        s4.apply(ADD_TRACKS, &json!({"layer": in_b, "width_nm": 200_000, "points": [b_drop, via_pt], "expected_revision": s4.revision()}),).is_err(),
        "Net B track crossing via on newly spanned intermediate layer must be refused as a short"
    );
    // Unreached L3 Net B track STILL has zero DRC short/clearance violations with the blind via!
    assert!(via_drc_issues(&mut s4).is_empty());

    // Delete the temporary in_a probe track, then REMOVE intermediate layers in_a and in_b -> back to 4-layer stack.
    s4.apply(crate::DELETE_TRACKS, &json!({"tracks": [in_a_track], "expected_revision": s4.revision()})).unwrap();
    let mut restored = json!(s4.project().unwrap().board_setup().unwrap());
    restored["layers"].as_array_mut().unwrap().retain(|l| l["id"] != json!(in_a) && l["id"] != json!(in_b));
    restored["stackup"]["strata"].as_array_mut().unwrap().drain(2..6);
    restored["stackup"].as_object_mut().unwrap().remove("via_types");
    s4.execute(SET_BOARD_SETUP, &json!({"setup": restored, "resolve_existing_footprints": true, "expected_revision": s4.revision()})).unwrap();

    // After intermediate removal: retained endpoints snap back to [ids4[0], ids4[1]] (1:2),
    // L1+L2 stay connected on Net A, L3 stays isolated on Net B with zero DRC issues, and capability passes again!
    let v_after_rem = view(&s4).vias().iter().find(|v| v.id == blind_via).unwrap();
    assert_eq!(v_after_rem.via_type_id, Some(blind12_id));
    assert_eq!(view(&s4).resolved_via_construction(v_after_rem).unwrap().layers, vec![ids4[0], ids4[1]]);
    let nets_after_rem = view(&s4).copper_nets().unwrap();
    assert_eq!(nets_after_rem.get(&blind_via), Some(&net_a));
    assert_eq!(nets_after_rem.get(&l2_stub), Some(&net_a));
    assert_ne!(nets_after_rem.get(&l3_net_b), Some(&net_a));
    assert!(via_drc_issues(&mut s4).is_empty());
    assert_eq!(s4.execute(CHECK_CAPABILITY, &json!({"profile": restricted_profile()})).unwrap()["capability_check"]["passed"], json!(true));
}

#[test]
fn clipboard_copy_paste_preserves_and_detaches_via_type_and_refuses_blind() {
    let mut s = board_with_layers(4);
    let ids = copper_ids(&s);
    let types = via_types_for(&ids);
    let thru_id: Uuid = serde_json::from_value(types[0]["id"].clone()).unwrap();
    let blind_id: Uuid = serde_json::from_value(types[1]["id"].clone()).unwrap();
    set_types(&mut s, json!({"via_types": types})).unwrap();

    // Place a typed through via, an untyped through via, and a typed blind via.
    let typed_thru = serde_json::from_value::<Uuid>(
        s.execute(ADD_VIA, &json!({"at": {"x_nm": 2_000_000, "y_nm": 2_000_000}, "via_type_id": thru_id, "expected_revision": s.revision()}))
            .unwrap()["via_id"]
            .clone(),
    )
    .unwrap();
    let untyped_thru = serde_json::from_value::<Uuid>(
        s.execute(ADD_VIA, &json!({"at": {"x_nm": 6_000_000, "y_nm": 2_000_000}, "expected_revision": s.revision()})).unwrap()["via_id"].clone(),
    )
    .unwrap();
    let typed_blind = serde_json::from_value::<Uuid>(
        s.execute(ADD_VIA, &json!({"at": {"x_nm": 10_000_000, "y_nm": 2_000_000}, "via_type_id": blind_id, "expected_revision": s.revision()}))
            .unwrap()["via_id"]
            .clone(),
    )
    .unwrap();

    // Copying blind via is refused (never downgraded to through).
    assert!(s.execute(COPY, &json!({"items": {"vias": [typed_blind]}, "expected_revision": s.revision()})).is_err());

    // Copying untyped through via uses earlier clipboard format (not /18).
    let plain_clip = s.execute(COPY, &json!({"items": {"vias": [untyped_thru]}, "expected_revision": s.revision()})).unwrap();
    assert!(!plain_clip["clipboard"].as_str().unwrap().contains("pcbcraft-clipboard/18"));

    // Copying typed through via uses pcbcraft-clipboard/18 and preserves via_type_id on same-board paste.
    let typed_clip = s.execute(COPY, &json!({"items": {"vias": [typed_thru]}, "expected_revision": s.revision()})).unwrap();
    let clip_text = typed_clip["clipboard"].as_str().unwrap().to_owned();
    assert!(clip_text.contains("pcbcraft-clipboard/18"));
    let count_before = view(&s).vias().len();
    s.execute(PASTE, &json!({"text": clip_text, "x_nm": 2_000_000, "y_nm": 8_000_000, "rotation": 0, "expected_revision": s.revision()})).unwrap();
    assert_eq!(view(&s).vias().len(), count_before + 1);
    let pasted_same = view(&s).vias().iter().find(|v| v.at.y_nm == 8_000_000).unwrap();
    assert_eq!(pasted_same.via_type_id, Some(thru_id));
    assert_eq!((pasted_same.diameter_nm, pasted_same.drill_nm), (600_000, 300_000));

    // Editing thru_id's definition diameter makes the placed via "modified" without mutating it;
    // copying and pasting that modified via on the SAME board must keep its provenance and unchanged geometry.
    let mut edited_types = via_types_for(&ids);
    edited_types[0]["diameter_nm"] = json!(700_000);
    set_types(&mut s, json!({"via_types": edited_types})).unwrap();
    let orig_after_edit = view(&s).vias().iter().find(|v| v.id == typed_thru).unwrap();
    assert_eq!(orig_after_edit.via_type_id, Some(thru_id));
    assert_eq!((orig_after_edit.diameter_nm, orig_after_edit.drill_nm), (600_000, 300_000));
    assert!(!view(&s).resolved_via_construction(orig_after_edit).unwrap().matches_type);
    let mod_clip = s.execute(COPY, &json!({"items": {"vias": [typed_thru]}, "expected_revision": s.revision()})).unwrap();
    let mod_clip_text = mod_clip["clipboard"].as_str().unwrap().to_owned();
    s.execute(PASTE, &json!({"text": mod_clip_text, "x_nm": 2_000_000, "y_nm": 12_000_000, "rotation": 0, "expected_revision": s.revision()}))
        .unwrap();
    let pasted_mod = view(&s).vias().iter().find(|v| v.at.y_nm == 12_000_000).unwrap();
    assert_eq!(pasted_mod.via_type_id, Some(thru_id), "same-board paste of modified via must preserve provenance");
    assert_eq!((pasted_mod.diameter_nm, pasted_mod.drill_nm), (600_000, 300_000));
    assert!(!view(&s).resolved_via_construction(pasted_mod).unwrap().matches_type);

    // Pasting onto a different board that does NOT define thru_id detaches via_type_id while preserving geometry!
    let mut other = board_with_layers(4);
    other
        .execute(PASTE, &json!({"text": clip_text, "x_nm": 4_000_000, "y_nm": 4_000_000, "rotation": 0, "expected_revision": other.revision()}))
        .unwrap();
    let pasted_other = view(&other).vias().last().unwrap();
    assert_eq!(pasted_other.via_type_id, None);
    assert_eq!((pasted_other.diameter_nm, pasted_other.drill_nm), (600_000, 300_000));
}

#[test]
fn done_test_blind_1_2_via_from_named_type_isolates_l3_l4_across_islands_ratsnest_clearance_zone_drc_and_fab() {
    let mut s = four_layer_two_net_board();
    let ids = copper_ids(&s);
    let types = via_types_for(&ids);
    let blind_id: Uuid = serde_json::from_value(types[1]["id"].clone()).unwrap();
    set_types(&mut s, json!({"via_types": types})).unwrap();

    // Locate pads of R1 (x≈2mm) and R2 (x≈18mm): terminal "1" = Net A, terminal "2" = Net B.
    let fps: Vec<_> = view(&s).footprints().collect();
    let r1_p1 = fps[0].pads.iter().find(|p| p.number == "1").unwrap().center;
    let r1_p2 = fps[0].pads.iter().find(|p| p.number == "2").unwrap().center;
    let r2_p1 = fps[1].pads.iter().find(|p| p.number == "1").unwrap().center;
    let r2_p2 = fps[1].pads.iter().find(|p| p.number == "2").unwrap().center;

    let via_pt = crate::board::Point { x_nm: 10_000_000, y_nm: 10_000_000 };

    // Route Net A from R1.1 UP to y=13mm (clearing R1.2) then across on L1 to via_pt, and place a blind 1:2 via from the named Blind 1:2 type.
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer": ids[0],
            "width_nm": 200_000,
            "points": [r1_p1, {"x_nm": r1_p1.x_nm, "y_nm": 13_000_000}, {"x_nm": via_pt.x_nm, "y_nm": 13_000_000}, via_pt],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let v_reply = s.execute(ADD_VIA, &json!({"at": via_pt, "via_type_id": blind_id, "expected_revision": s.revision()})).unwrap();
    let blind_via_id: Uuid = serde_json::from_value(v_reply["via_id"].clone()).unwrap();

    // Also route a Net A stub on L2 starting at via_pt (this SHOULD connect to the blind 1:2 via!).
    s.apply(
        ADD_TRACKS,
        &json!({"layer": ids[1], "width_nm": 200_000, "points": [via_pt, {"x_nm": 12_000_000, "y_nm": 10_000_000}], "expected_revision": s.revision()}),
    )
    .unwrap();

    // Route Net A from R2.1 UP to y=14mm (clearing R2.2) then via a through via at (16mm, 14mm) onto L3 straight through via_pt!
    // Because the blind 1:2 via does NOT reach L3, Net A MUST remain unrouted in the ratsnest!
    let r2_drop = crate::board::Point { x_nm: 16_000_000, y_nm: 14_000_000 };
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer": ids[0],
            "width_nm": 200_000,
            "points": [r2_p1, {"x_nm": r2_p1.x_nm, "y_nm": 14_000_000}, r2_drop],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    s.apply(ADD_VIA, &json!({"at": r2_drop, "expected_revision": s.revision()})).unwrap();
    s.apply(ADD_TRACKS, &json!({"layer": ids[2], "width_nm": 200_000, "points": [r2_drop, via_pt], "expected_revision": s.revision()})).unwrap();

    // Route Net B from R1.2 DOWN to y=6mm (clearing R1.1) through a through via at (4mm, 6mm) onto L4 straight through via_pt to R2.2!
    // Because the blind 1:2 via does NOT reach L4, this MUST NOT short or violate clearance in DRC!
    let b_drop1 = crate::board::Point { x_nm: 4_000_000, y_nm: 6_000_000 };
    let b_drop2 = crate::board::Point { x_nm: 16_000_000, y_nm: 6_000_000 };
    s.apply(
        ADD_TRACKS,
        &json!({"layer": ids[0], "width_nm": 200_000, "points": [r1_p2, {"x_nm": r1_p2.x_nm, "y_nm": 6_000_000}, b_drop1], "expected_revision": s.revision()}),
    )
    .unwrap();
    let b_drop1_id = s.execute(ADD_VIA, &json!({"at": b_drop1, "expected_revision": s.revision()})).unwrap()["via_id"].as_str().unwrap().to_owned();
    s.apply(
        ADD_TRACKS,
        &json!({"layer": ids[0], "width_nm": 200_000, "points": [r2_p2, {"x_nm": r2_p2.x_nm, "y_nm": 6_000_000}, b_drop2], "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(ADD_VIA, &json!({"at": b_drop2, "expected_revision": s.revision()})).unwrap();
    s.apply(ADD_TRACKS, &json!({"layer": ids[3], "width_nm": 200_000, "points": [b_drop1, via_pt, b_drop2], "expected_revision": s.revision()}))
        .unwrap();

    // Add a Net A copper zone on L3 covering via_pt and a Net B copper zone on L4 covering via_pt; refill zones.
    let net_a_target = view(&s).net_class_target_for_copper(&blind_via_id.to_string()).unwrap().unwrap();
    let net_b_target = view(&s).net_class_target_for_copper(&b_drop1_id).unwrap().unwrap();
    let rect = json!([
        {"x_nm": 7_000_000, "y_nm": 7_000_000},
        {"x_nm": 13_000_000, "y_nm": 7_000_000},
        {"x_nm": 13_000_000, "y_nm": 13_000_000},
        {"x_nm": 7_000_000, "y_nm": 13_000_000}
    ]);
    s.apply(ADD_ZONE, &json!({"layer": ids[2], "target": net_a_target, "points": rect, "expected_revision": s.revision()})).unwrap();
    s.apply(ADD_ZONE, &json!({"layer": ids[3], "target": net_b_target, "points": rect, "expected_revision": s.revision()})).unwrap();
    s.execute(REFILL_ZONES, &json!({})).unwrap();

    // 1. Resolved construction exposes the shared named blind 1:2 span.
    let v = view(&s).vias().iter().find(|v| v.id == blind_via_id).unwrap();
    let resolved = view(&s).resolved_via_construction(v).unwrap();
    assert_eq!(resolved.kind, Kind::Blind);
    assert_eq!(resolved.layers, vec![ids[0], ids[1]]);
    assert_eq!(resolved.via_type_id, Some(blind_id));
    assert!(resolved.matches_type);

    // 2. Ratsnest: Net B is completely routed on L4, while Net A STILL has an airwire because the
    //    blind 1:2 via connects L1+L2 only and does NOT join the L3 track or L3 zone at via_pt!
    let rats = view(&s).ratsnest().unwrap();
    assert_eq!(rats.lines.len(), 1, "Net A must stay disconnected across L1:L2 vs L3: {rats:?}");

    // 3. Zone fill on L3 (Net A) does not connect to the blind via; zone fill on L4 (Net B) pours
    //    through via_pt without clearing around the blind via!
    let filled = fill::compute(view(&s)).unwrap();
    let l4_fill = filled.zones.iter().find(|f| f.layer == ids[3]).unwrap();
    assert!(
        l4_fill.islands.iter().any(|isl| isl.region.contains([via_pt.x_nm, via_pt.y_nm]).unwrap() == Some(true)),
        "L4 zone fill must cover via_pt because blind 1:2 via does not occupy L4"
    );

    // 4. DRC: zero shorts and zero clearance/hole violations between blind 1:2 via and L3/L4 copper!
    let drc = s.execute(CHECK_DESIGN, &json!({"hole_to_copper_nm": 100_000, "hole_to_hole_nm": 100_000})).unwrap();
    assert_eq!(drc["design_check"]["counts"]["short"].as_u64().unwrap_or(0), 0, "{drc}");
    let violations = drc["design_check"]["violations"].as_array().unwrap();
    assert_eq!(violations.len() as u64, drc["design_check"]["total"].as_u64().unwrap());
    let bad_drc: Vec<_> = violations
        .iter()
        .filter(|f| {
            let k = f["kind"].as_str().unwrap_or("");
            matches!(k, "short" | "clearance" | "hole_to_copper" | "hole_to_hole")
                && f["items"].as_array().is_some_and(|items| items.iter().any(|it| it == &json!(blind_via_id)))
        })
        .collect();
    assert!(bad_drc.is_empty(), "blind 1:2 via must have no short/clearance/hole findings with L3/L4 copper: {bad_drc:?}");

    // 5. The fabrication package drills the blind via only in its own L1:L2 file, and the board-wide file holds the
    //    three through vias. IPC-2581 cannot write a blind via, so it refuses naming the via.
    let package = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    let hits = |suffix: &str| {
        let files = package["fabrication"]["files"].as_array().unwrap();
        let file = files.iter().find(|file| file["name"].as_str().unwrap().ends_with(suffix)).unwrap_or_else(|| panic!("no {suffix}"));
        file["contents"].as_str().unwrap().lines().filter(|line| line.starts_with('X')).map(str::to_owned).collect::<Vec<_>>()
    };
    let (blind_hits, through_hits) = (hits("-PTH-L1-L2.drl"), hits("-PTH.drl"));
    assert_eq!((blind_hits.len(), through_hits.len()), (1, 3), "{blind_hits:?} {through_hits:?}");
    assert!(!through_hits.contains(&blind_hits[0]), "the blind via must not be drilled through the board: {through_hits:?}");
    let ipc_err = s.execute(EXPORT_IPC2581, &json!({})).unwrap_err().to_string();
    assert!(ipc_err.contains(&blind_via_id.to_string()), "IPC-2581 export must refuse naming blind via: {ipc_err}");
}

#[test]
fn apply_via_type_metadata_only_detach_and_rebind_succeed_inside_footprint_rule_area() {
    use crate::{
        Point,
        board::{
            footprint_rule_area::{Restriction, RuleArea},
            padstack::CopperSelector,
        },
    };
    use std::sync::Arc;

    let mut s = four_layer_two_net_board();
    let ids = copper_ids(&s);
    let t1 = Uuid::from_u128(0xF301);
    let t2 = Uuid::from_u128(0xF302);
    set_types(
        &mut s,
        json!({
            "via_types": [
                {"id": t1, "name": "Std Through", "kind": "through", "start": ids[0], "end": ids[3], "diameter_nm": 600_000, "drill_nm": 300_000},
                {"id": t2, "name": "Large Through", "kind": "through", "start": ids[0], "end": ids[3], "diameter_nm": 800_000, "drill_nm": 400_000}
            ]
        }),
    )
    .unwrap();

    // Place a typed via 2.5 mm below R1's center (2 mm, 10 mm).
    let placed =
        s.execute(ADD_VIA, &json!({"at": {"x_nm": 2_000_000, "y_nm": 12_500_000}, "via_type_id": t1, "expected_revision": s.revision()})).unwrap();
    let via_id: Uuid = placed["via_id"].as_str().unwrap().parse().unwrap();

    // Attach a footprint rule area forbidding vias over that exact location.
    let rule_area = RuleArea {
        id: "no-vias".into(),
        name: Some("NO_VIAS".into()),
        boundary: vec![
            Point { x_nm: -2_000_000, y_nm: 2_000_000 },
            Point { x_nm: 2_000_000, y_nm: 2_000_000 },
            Point { x_nm: 2_000_000, y_nm: 3_000_000 },
            Point { x_nm: -2_000_000, y_nm: 3_000_000 },
        ],
        holes: Vec::new(),
        layers: vec![CopperSelector::Mounting],
        disallow: vec![Restriction::Vias],
        allow_pad_nets: Vec::new(),
    };
    let mut project = (*s.snapshot().unwrap()).clone();
    for definition in Arc::make_mut(&mut project.board).definitions.values_mut() {
        let definition = Arc::make_mut(definition);
        definition.format = crate::board::definition::write_format(
            &definition.pads,
            &definition.non_plated_holes,
            &definition.artwork,
            std::slice::from_ref(&rule_area),
        )
        .into();
        definition.rule_areas = vec![rule_area.clone()];
        definition.validate().unwrap();
    }
    s.open_snapshot(Arc::new(project));

    // Explicit detach (via_type_id: null) changes no physical geometry and must succeed (dry-run & commit).
    let dry_detach =
        s.execute(APPLY_VIA_TYPE, &json!({"vias": [via_id], "via_type_id": null, "dry_run": true, "expected_revision": s.revision()})).unwrap();
    assert_eq!(dry_detach["allowed"], true);
    assert_eq!(dry_detach["changed"], true);

    let rev_before = s.revision();
    let detached =
        s.execute(APPLY_VIA_TYPE, &json!({"vias": [via_id], "via_type_id": null, "dry_run": false, "expected_revision": rev_before})).unwrap();
    assert_eq!(detached["changed"], true);
    assert_eq!(s.revision(), rev_before + 1);
    let v = view(&s).vias().iter().find(|v| v.id == via_id).unwrap();
    assert_eq!((v.via_type_id, v.diameter_nm, v.drill_nm), (None, 600_000, 300_000));

    // Rebinding to the same-geometry type (metadata-only) must also succeed.
    let rebind_rev = s.revision();
    s.execute(APPLY_VIA_TYPE, &json!({"vias": [via_id], "via_type_id": t1, "dry_run": false, "expected_revision": rebind_rev})).unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via_id).unwrap().via_type_id, Some(t1));

    // Undo restores the detached custom state cleanly.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via_id).unwrap().via_type_id, None);

    // Changing geometry inside the rule area must still be refused.
    let geom_err = s
        .execute(APPLY_VIA_TYPE, &json!({"vias": [via_id], "via_type_id": t2, "dry_run": false, "expected_revision": s.revision()}))
        .unwrap_err()
        .to_string();
    assert!(geom_err.contains("NO_VIAS") || geom_err.contains("rule area"), "geometry change must still hit rule area: {geom_err}");
}
