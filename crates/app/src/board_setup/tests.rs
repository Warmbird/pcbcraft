use super::*;
use crate::tests::click;

/// Page navigation uses a rail on wide hosts and the same labelled chooser on compact hosts.
/// Advance bounded frames because an active file spinner intentionally never becomes idle.
fn page(h: &mut Harness<'_, PcbApp>, title: &str) {
    if h.query_by_label("Board setup page").is_some() {
        h.get_by_label("Board setup page").click();
        h.run_steps(2);
    }
    h.get_by_role_and_label(egui::accesskit::Role::Button, title).click();
    h.run_steps(2);
}

/// Copper counts all use the schema's single chooser, including the former starter presets.
fn count(h: &mut Harness<'_, PcbApp>, count: u64) {
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Copper layers").click();
    h.run();
    h.get_by_label(&count.to_string()).scroll_to_me();
    h.run();
    click(h, &count.to_string());
}

use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP,
    persistence::{decode_documents, encode_documents},
};

/// Exercise the real board ribbon and modal without a platform window or filesystem writes.
fn harness(width: f32) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.start_new_project_in(Workspace::Board);
    let mut h = Harness::builder().with_size(egui::vec2(width, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// The designer reaches profile authoring from the Board ribbon, previews and applies through
/// the shared transaction, then reopens the editor to inspect the saved target and undoes it.
#[test]
fn board_ribbon_can_author_preview_and_reopen_impedance_profiles() {
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    click(&mut h, "Apply board setup");
    let before = h.state().session.inspect();
    crate::tests::click_ribbon(&mut h, "Impedance Profiles", "Board", "Impedance Profiles");
    assert!(matches!(h.state().dialog, Dialog::ImpedanceProfiles(_)));
    click(&mut h, "Add profile");
    replace(&mut h, "Profile name", " Target 50 ");
    click(&mut h, "Preview");
    h.run();
    assert_eq!(h.state().session.inspect(), before);
    let error = "impedance profile names must be unique, with 1 to 80 characters and no padding or controls";
    h.run_steps(3);
    h.get_by_label(error);
    replace(&mut h, "Profile name", "Target 50");
    assert!(h.query_by_label(error).is_none());
    click(&mut h, "Preview");
    h.run();
    let valid = "Preview valid. Apply profiles to save this draft.";
    h.run_steps(3);
    h.get_by_label(valid);
    click(&mut h, "Add signal layer");
    assert!(h.query_by_label(valid).is_none());
    assert_eq!(h.state().session.inspect(), before);
    click(&mut h, "Apply profiles");
    h.run();
    assert_eq!(h.state().session.project().unwrap().impedance_profiles()[0].name, "Target 50");
    assert_eq!(h.state().session.revision(), before["revision"].as_u64().unwrap() + 1);
    crate::tests::click_ribbon(&mut h, "Impedance Profiles", "Board", "Impedance Profiles");
    h.get_by_label("Target 50");
    click(&mut h, "Close");
    click(&mut h, "Undo");
    assert!(h.state().session.project().unwrap().impedance_profiles().is_empty());
}

/// Modal entry refuses to overwrite an active dialog or open from a non-board view, and
/// publishes its captured source view while open.
#[test]
fn impedance_profiles_modal_guard_preserves_active_dialog_and_requires_board_view() {
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    click(&mut h, "Apply board setup");
    let view = h.state().views.active.id();

    click(&mut h, "Board setup");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    h.state_mut().begin_impedance_profiles(view);
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));

    h.state_mut().apply_workspace(view, Workspace::Schematic, pcbcraft_chrome::workspace::Placement::Here);
    h.run();
    // Opening a document can focus a different tab without changing the original board view.
    let sheet = h.state().views.active.id();
    assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
    h.state_mut().begin_impedance_profiles(sheet);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().rule_dialog_source(), None);

    h.state_mut().apply_workspace(sheet, Workspace::Board, pcbcraft_chrome::workspace::Placement::Here);
    h.run();
    let view = h.state().views.active.id();
    let expected = h.state().views.active.input(&h.state().session).unwrap();
    crate::tests::click_ribbon(&mut h, "Impedance Profiles", "Board", "Impedance Profiles");
    assert!(matches!(h.state().dialog, Dialog::ImpedanceProfiles(_)));
    assert_eq!(h.state().rule_dialog_source(), Some(expected));
    h.state_mut().begin_board_setup(view);
    assert!(matches!(h.state().dialog, Dialog::ImpedanceProfiles(_)));
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().rule_dialog_source(), None);
}

/// One routed net with a saved width target one nanometer wider than its track.
fn width_harness() -> (Harness<'static, PcbApp>, String) {
    use pcbcraft_engine::{ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR};
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    click(&mut h, "Apply board setup");
    let pad = {
        let session = &mut h.state_mut().session;
        for index in 0..2 {
            session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        }
        let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|s| (s.id(), s.component_id())).collect();
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":symbols[0].0,"terminal":"1"},"to":{"symbol":symbols[1].0,"terminal":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
        let definition = session.project().unwrap().footprint_catalog().into_iter().find(|d| d.id == "resistor-0402").unwrap();
        for (index, (_, component)) in symbols.iter().enumerate() {
            let part = component.clone();
            session
                .apply(
                    ASSIGN_FOOTPRINT,
                    &json!({"component":part,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    PLACE_ASSIGNED_FOOTPRINT,
                    &json!({"component":part,"x_nm":index as i64 * 8_000_000,"y_nm":2_000_000,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let (front, pad, from, to) = {
            let view = session.project().unwrap().board_view(target).unwrap();
            let front = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
            let line = view.ratsnest().unwrap().lines[0].clone();
            (front, format!("{}:{}", line.from.footprint, line.from.pad.inspect()["pad"].as_str().unwrap()), line.from.position, line.to.position)
        };
        session
            .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":front,"width_nm":250_000,"points":[from,to],"expected_revision":session.revision()}))
            .unwrap();
        session
            .apply(
                pcbcraft_engine::board::impedance::SET,
                &json!({
                    "expected_revision": session.revision(),
                    "profiles": [{
                        "id": "00000000-0000-0000-0000-000000000050",
                        "name": "Target 50",
                        "target": {"mode":"single_ended","nominal_milliohm":50000,"tolerance_milliohm":2500},
                        "layers": [{"signal": front, "dimensions": {"width_nm": 250_001}}]
                    }]
                }),
            )
            .unwrap();
        pad
    };
    (h, pad)
}

/// Browser admission must select the isolated worker even on a small board. A start failure
/// must not choose the foreground scheduler, and the dedicated worker must agree with execute.
#[test]
fn browser_width_dispatch_preserves_reports_and_refusals_without_inline_projection() {
    use crate::board_drc::jobs::start_width_worker;
    use pcbcraft_engine::board::impedance::{CHECK_WIDTHS, worker};
    let (mut h, pad) = width_harness();
    let session = &mut h.state_mut().session;
    let before = session.inspect();
    for copper in [&pad[..], "footprint-99:1"] {
        let params = json!({"bindings":[{"copper":copper,"profile":"00000000-0000-0000-0000-000000000050"}]});
        let expected = session.execute(CHECK_WIDTHS, &params);
        let job = session.prepare_impedance_width_check(&params).unwrap();
        assert!(matches!(start_width_worker(&job, |_| Err("full".into())), Some(Err(error)) if error == "full"));
        let mut header = String::new();
        let (id, mut upload) = start_width_worker(&job, |params| {
            header = params.to_owned();
            Ok(17)
        })
        .expect("must dispatch off the editor thread")
        .unwrap();
        assert_eq!(id, 17);
        let mut docs = std::collections::BTreeMap::<String, Vec<u8>>::new();
        while !upload
            .step(|path, bytes| {
                assert!(bytes.len() <= 64 * 1024);
                docs.entry(path.to_owned()).or_default().extend_from_slice(bytes);
                Ok(())
            })
            .unwrap()
        {}
        let text: std::collections::BTreeMap<_, _> = docs.into_iter().map(|(path, bytes)| (path, String::from_utf8(bytes).unwrap())).collect();
        let response = worker::execute(&header, &serde_json::to_string(&text).unwrap()).unwrap();
        assert_eq!(job.worker_response(&response).unwrap(), expected);
        assert_eq!(session.inspect(), before);
    }
}

/// Browser input preparation must emit its first fragment immediately and stream large
/// 1024-pad footprint definitions incrementally rather than encoding whole definitions per step.
#[test]
fn browser_width_dispatch_bounds_preparation_for_large_definitions() {
    use crate::board_drc::jobs::start_width_worker;
    use pcbcraft_engine::board::impedance::{CHECK_WIDTHS, worker};
    use serde_json::Value;
    let (mut h, pad) = width_harness();
    let session = &mut h.state_mut().session;
    let snapshot = session.snapshot().unwrap();
    let board_path = snapshot.board_document_path().unwrap();
    let mut encoded = encode_documents(snapshot).unwrap();
    let mut native: Value = serde_json::from_slice(&encoded[&board_path]).unwrap();
    let footprints = native["footprints"].as_array_mut().unwrap();
    let pads: Vec<Value> = (0..1024usize)
        .map(|i| {
            let col = (i % 32) as i64;
            let row = (i / 32) as i64;
            json!({
                "number": (i + 1).to_string(),
                "center": {"x_nm": (col - 16) * 500_000, "y_nm": (row - 16) * 500_000},
                "width_nm": 200_000,
                "height_nm": 200_000,
                "rotation": 0,
                "shape": "rectangle",
                "copper": "component_side"
            })
        })
        .collect();
    let pad_numbers: Vec<String> = (1..=1024usize).map(|n| n.to_string()).collect();
    for i in 0..4usize {
        let def_id = format!("large-bga-{i}");
        let def = json!({
            "format": "pcbcraft-footprint/1",
            "library": "bench-lib",
            "id": def_id,
            "revision": 1,
            "name": format!("Large BGA {i}"),
            "license": "MIT",
            "source": {"kind": "original", "reference": "test", "locator": "synthetic 32x32 grid"},
            "pads": pads,
            "graphics": []
        });
        encoded.insert(format!("library/footprints/bench-lib/{def_id}.r1.json"), serde_json::to_vec(&def).unwrap());
        footprints.push(json!({
            "id": 20_000 + i as u64,
            "board_reference": format!("U{}", 200 + i),
            "definition": def_id,
            "definition_revision": 1,
            "library": "bench-lib",
            "mapping": {},
            "unconnected_pads": pad_numbers,
            "x_nm": -50_000_000 + (i as i64) * 20_000_000,
            "y_nm": -40_000_000
        }));
    }
    encoded.insert(board_path, serde_json::to_vec(&native).unwrap());
    if let Some(raw_project) = encoded.get("project.json").cloned() {
        let mut proj: Value = serde_json::from_slice(&raw_project).unwrap();
        if proj.get("numeric_id_high_water").is_some() {
            proj["numeric_id_high_water"] = json!(30_000);
            encoded.insert("project.json".into(), serde_json::to_vec(&proj).unwrap());
        }
    }
    session.open_snapshot(decode_documents(&encoded).unwrap());

    let before = session.inspect();
    let params = json!({"bindings":[{"copper":pad,"profile":"00000000-0000-0000-0000-000000000050"}]});
    let expected = session.execute(CHECK_WIDTHS, &params);
    let job = session.prepare_impedance_width_check(&params).unwrap();
    let mut header = String::new();
    let (_, mut upload) = start_width_worker(&job, |params| {
        header = params.to_owned();
        Ok(23)
    })
    .expect("must dispatch off the editor thread")
    .unwrap();

    let mut docs = std::collections::BTreeMap::<String, Vec<u8>>::new();
    let mut steps = 0usize;
    let mut first_fragment_step = None;
    let mut max_records_per_step = 0usize;
    loop {
        steps += 1;
        let done = upload
            .step(|path, bytes| {
                assert!(bytes.len() <= 64 * 1024);
                if first_fragment_step.is_none() {
                    first_fragment_step = Some(steps);
                }
                let lines = bytes.iter().filter(|&&b| b == b'\n').count();
                max_records_per_step = max_records_per_step.max(lines);
                docs.entry(path.to_owned()).or_default().extend_from_slice(bytes);
                Ok(())
            })
            .unwrap();
        if done {
            break;
        }
    }
    assert_eq!(first_fragment_step, Some(1), "first fragment must arrive on step 1 without staging whole definitions");
    assert!(max_records_per_step <= 32, "one step must emit at most 32 records, got {max_records_per_step}");
    assert!(steps >= 4 * 1024 / 32, "4x1024 pads must stream across at least 128 steps, got {steps}");

    let text: std::collections::BTreeMap<_, _> = docs.into_iter().map(|(path, bytes)| (path, String::from_utf8(bytes).unwrap())).collect();
    let response = worker::execute(&header, &serde_json::to_string(&text).unwrap()).unwrap();
    assert_eq!(job.worker_response(&response).unwrap(), expected);
    assert_eq!(session.inspect(), before);
}

/// The Impedance Profiles dialog renders summary/counts/findings or lookup errors, leaves the
/// board unchanged, and disables checking while an unsaved profile is selected.
#[test]
fn impedance_profiles_dialog_checks_routed_widths_without_editing() {
    let (mut h, pad) = width_harness();
    h.run();
    let before = h.state().session.inspect();
    let before_snapshot = h.state().session.snapshot().unwrap();

    crate::tests::click_ribbon(&mut h, "Impedance Profiles", "Board", "Impedance Profiles");
    assert!(matches!(h.state().dialog, Dialog::ImpedanceProfiles(_)));
    replace(&mut h, "Copper object", &pad);
    click(&mut h, "Check widths");
    for _ in 0..20 {
        h.run_steps(4);
    }
    h.get_by_label("Checked: 1 | Conforming: 0 | Findings: 1");
    h.get_by_label("width_mismatch: Track width 250000 nm differs from the 250001 nm declared by profile Target 50");
    assert_eq!(h.state().session.inspect(), before);
    assert!(std::sync::Arc::ptr_eq(&before_snapshot, &h.state().session.snapshot().unwrap()));

    // Unknown copper reports an inline error without editing.
    replace(&mut h, "Copper object", "footprint-99:1");
    assert!(h.query_by_label("Checked: 1 | Conforming: 0 | Findings: 1").is_none());
    click(&mut h, "Check widths");
    for _ in 0..20 {
        h.run_steps(4);
    }
    h.get_by_label("Unknown copper object footprint-99:1.");
    assert_eq!(h.state().session.inspect(), before);

    // Adding an unsaved profile clears the previous error and disables Check widths until applied.
    click(&mut h, "Add profile");
    assert!(h.query_by_label("Unknown copper object footprint-99:1.").is_none());
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Check widths").accesskit_node().is_disabled());
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.inspect(), before);
}

/// Replace or clear one real field through ordinary editing keys, retaining its accessible name.
fn replace(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).type_text(text);
    h.run();
}

/// Physical-stack role and group controls stage one shared edit and one Undo restores both.
#[test]
fn layer_group_controls_apply_and_undo_one_complete_candidate() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    click(&mut h, "Apply board setup");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Board setup");
    page(&mut h, "Physical stackup");
    h.get_by_role_and_label(egui::Role::TextInput, "Top thickness").click();
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Copper role").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Copper role").click();
    h.run();
    click(&mut h, "Plane");
    h.get_by_label("Add group").scroll_to_me();
    h.run();
    click(&mut h, "Add group");
    replace(&mut h, "Group name", "Return layers");
    h.get_by_role_and_label(egui::Role::CheckBox, "Top").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::Role::CheckBox, "Top").click();
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Apply board setup");
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    let top = setup.copper_stack().next().unwrap();
    assert_eq!(top.role, Some(CopperRole::Plane));
    assert_eq!(setup.stackup().layer_groups[0].name, "Return layers");
    assert_eq!(setup.stackup().layer_groups[0].layers, vec![top.layer]);
    let grouped = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let board_path = h.state().session.project().unwrap().board_document_path().unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&grouped[&board_path]).unwrap()["format"],
        pcbcraft_engine::persistence::CURRENT_BOARD_FORMAT
    );
    click(&mut h, "Board setup");
    page(&mut h, "Physical stackup");
    h.get_by_label("Remove group").scroll_to_me();
    h.run();
    click(&mut h, "Remove group");
    click(&mut h, "Apply board setup");
    assert!(h.state().session.project().unwrap().board_setup().unwrap().stackup().layer_groups.is_empty());
    let cleared = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&cleared[&board_path]).unwrap()["format"],
        pcbcraft_engine::persistence::CURRENT_BOARD_FORMAT
    );
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), grouped);
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Setup choices use the available value column; the prompt and standard preset names must
/// remain readable on both page layouts instead of clipping inside a default-width combo.
#[test]
fn stackup_dropdown_keeps_prompt_and_preset_names_readable() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        click(&mut h, "Board setup");
        page(&mut h, "Physical stackup");
        let untruncated = |h: &Harness<'_, PcbApp>, label: &str| {
            let text = h
                .output()
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => Some(text),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{width}: missing {label}"));
            assert!(!text.galley.elided, "{width}: {label} must fit the field");
        };
        untruncated(&h, "Choose preset…");
        h.get_by_role_and_label(egui::Role::ComboBox, "Starting stackup").click();
        h.run();
        for preset in pcbcraft_engine::board::setup::StackupPreset::ALL {
            untruncated(&h, preset.name());
        }
    }
}

/// Setup creation is an explicit undoable edit; opening/cancelling does not dirty the project.
#[test]
fn board_setup_creation_cancel_and_undo_use_real_controls() {
    for (width, copper) in [(1200.0, 2), (700.0, 8)] {
        let mut h = harness(width);
        let before = h.state().session.inspect();
        click(&mut h, "Board setup");
        click(&mut h, "Cancel");
        assert_eq!(h.state().session.inspect(), before);
        click(&mut h, "Board setup…");
        count(&mut h, copper);
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::None));
        let setup = h.state().session.project().unwrap().board_setup().unwrap();
        assert_eq!(setup.layers().iter().filter(|l| l.purpose == LayerPurpose::Copper).count(), copper as usize);
        assert_eq!(setup.stackup().strata[0].thickness_nm(), Some(35_000));
        if copper == 2 {
            assert_eq!(setup.laminate_thickness_nm(), Some(1_600_000));
        }
        let expected = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let roundtrip = decode_documents(&expected).unwrap();
        assert_eq!(encode_documents(roundtrip).unwrap(), expected);
        click(&mut h, "Undo");
        assert!(h.state().session.project().unwrap().board_setup().is_none());
        click(&mut h, "Redo");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), expected);
    }
}

/// Short modals keep actions and editable names reachable. Escape dismisses the page chooser
/// before the draft, and dismissing the draft preserves the applied board setup.
#[test]
fn short_board_setup_forms_keep_actions_and_names_reachable() {
    let mut h = harness(700.0);
    h.set_size(egui::vec2(700.0, 520.0));
    h.run();
    click(&mut h, "Board setup");
    count(&mut h, 4);
    click(&mut h, "Apply board setup");
    click(&mut h, "Board setup");
    let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(700.0, 520.0));
    assert!(viewport.contains_rect(h.get_by_label("Apply board setup").rect()));
    assert!(viewport.contains_rect(h.get_by_label("Cancel").rect()));
    assert!(h.get_by_label("Layer name Top").rect().width() > 200.0);
    page(&mut h, "Physical stackup");
    assert!(h.get_by_label("Top thickness").rect().width() > 100.0);
    assert!(viewport.contains_rect(h.get_by_label("Apply board setup").rect()));
    let before = h.state().session.inspect();
    click(&mut h, "Board setup page");
    h.get_by_label("Profiles");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert!(h.query_by_label("Profiles").is_none());
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.inspect(), before);
}

/// Wide but short windows retain the rail; scrolling its last page into view must expose a
/// clickable row inside the navigation viewport without changing the document.
#[test]
fn short_wide_setup_navigation_reaches_rule_pages() {
    for height in [360., 420.] {
        let mut h = harness(1200.);
        h.set_size(egui::vec2(1200., height));
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        assert!(h.query_by_label("Board setup page").is_none());
        h.get_by_role_and_label(egui::Role::Button, "Net classes").scroll_to_me();
        h.run();
        assert!(crate::tests::fully_visible(&h, "Net classes"), "{height}: last navigation row must scroll into view");
        click(&mut h, "Net classes");
        click(&mut h, "New class");
        h.get_by_role_and_label(egui::Role::TextInput, "Class name");
        click(&mut h, "Cancel");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Invalid names cannot commit, while one valid name/thickness edit retains all IDs and is one undo step.
#[test]
fn board_setup_names_and_stackup_validate_before_atomic_apply() {
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    click(&mut h, "Apply board setup");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let ids: Vec<_> = h.state().session.project().unwrap().board_setup().unwrap().layers().iter().map(|l| l.id).collect();
    click(&mut h, "Board setup");
    replace(&mut h, "Layer name Top", "Bottom");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    replace(&mut h, "Layer name Top", "Signal");
    page(&mut h, "Physical stackup");
    replace(&mut h, "Signal thickness", "0");
    click(&mut h, "Apply board setup");
    assert_eq!(h.state().session.revision(), revision);
    replace(&mut h, "Signal thickness", "0.035 mm");
    replace(&mut h, "Dielectric 1 thickness", "1.53 mm");
    replace(&mut h, "Bottom thickness", "0.035 mm");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    assert_eq!(setup.layers().iter().map(|l| l.id).collect::<Vec<_>>(), ids);
    assert!(setup.layers().iter().any(|l| l.name == "Signal"));
    assert_eq!(setup.laminate_thickness_nm(), Some(1_600_000));
    assert_eq!(h.state().session.revision(), revision + 1);
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Populated boards explicitly create setup through the same binding-resolution command;
/// existing names remain editable, and layer-membership changes retain the engine's guard.
#[test]
fn populated_board_setup_retains_engine_layer_binding_boundaries() {
    for initialized in [false, true] {
        let mut h = harness(1200.0);
        if initialized {
            click(&mut h, "Board setup");
            click(&mut h, "Apply board setup");
        }
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
        let revision = h.state().session.revision();
        let symbol = h.state().session.project().unwrap().symbols().first().unwrap().id().to_owned();
        h.state_mut().run(
            pcbcraft_engine::PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":0,"y_nm":0,"expected_revision":revision}),
        );
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        h.run();
        let before = h.state().session.inspect();
        click(&mut h, "Board setup");
        if initialized {
            assert!(h.query_by_label("Add layer").is_some());
        }
        if initialized {
            replace(&mut h, "Layer name Top", "Signal");
            click(&mut h, "Apply board setup");
            assert!(matches!(h.state().dialog, Dialog::None));
            assert!(h.state().session.project().unwrap().board_setup().unwrap().layers().iter().any(|l| l.name == "Signal"));
        } else {
            count(&mut h, 4);
            click(&mut h, "Apply board setup");
            assert!(matches!(h.state().dialog, Dialog::None));
            let after = h.state().session.inspect();
            assert_eq!(after["project"]["board"]["footprints"], before["project"]["board"]["footprints"]);
            assert_eq!(after["project"]["schematic"], before["project"]["schematic"]);
            assert!(h.state().session.project().unwrap().board_setup().is_some());
            click(&mut h, "Undo");
            assert!(h.state().session.project().unwrap().board_setup().is_none());
            click(&mut h, "Redo");
            click(&mut h, "Board setup");
            replace(&mut h, "Layer name Top", "Signal");
            click(&mut h, "Apply board setup");
            assert!(matches!(h.state().dialog, Dialog::None));
        }
    }
}

/// A newly staged technical layer has no model effect until Apply, and a concurrent edit cannot
/// turn its old form into authority over the new project revision.
#[test]
fn technical_layer_draft_and_stale_form_preserve_authored_data() {
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    click(&mut h, "Apply board setup");
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Board setup");
    replace(&mut h, "Layer name", "Assembly notes");
    click(&mut h, "Add layer");
    assert_eq!(h.state().session.revision(), revision);
    click(&mut h, "Cancel");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Board setup");
    replace(&mut h, "Layer name", "Assembly notes");
    click(&mut h, "Add layer");
    click(&mut h, "Apply board setup");
    assert!(
        h.state()
            .session
            .project()
            .unwrap()
            .board_setup()
            .unwrap()
            .layers()
            .iter()
            .any(|l| l.name == "Assembly notes" && l.purpose == LayerPurpose::User)
    );
    click(&mut h, "Board setup");
    h.state_mut().run("project.rename", &json!({"name":"Changed while editing"}));
    h.run();
    let current = h.state().session.inspect();
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert_eq!(h.state().session.inspect(), current);
    click(&mut h, "Cancel");
}

/// Untouched unit strings retain nanometer precision and existing dielectric tolerance metadata.
#[test]
fn rounded_display_does_not_rewrite_exact_setup_dimensions() {
    let mut s = pcbcraft_engine::Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let mut value = serde_json::to_value(s.project().unwrap().board_setup().unwrap()).unwrap();
    value["stackup"]["strata"][0]["thickness_nm"] = json!(1_234_567);
    value["stackup"]["strata"][1]["thickness_nm"] = json!(1_000_000);
    value["stackup"]["strata"][1]["thickness_tolerance_nm"] = json!(100_000);
    s.apply(SET_BOARD_SETUP, &json!({"setup":value,"expected_revision":s.revision()})).unwrap();
    let setup = s.project().unwrap().board_setup().unwrap();
    for unit in [units::Unit::Mm, units::Unit::Mil] {
        assert_eq!(&Candidate::new(setup.clone(), unit).value(unit).unwrap(), setup);
    }
}

/// Material characterization is staged through real controls and pinned by explicit revision;
/// changing copper count and adding Tg/Dk/Df never commits until the overall Apply action.
#[test]
fn expanded_count_and_sourced_material_reports_use_the_real_form() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    count(&mut h, 6);
    click(&mut h, "Apply board setup");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Board setup");
    count(&mut h, 8);
    page(&mut h, "Materials");
    click(&mut h, "Add material");
    click(&mut h, "Technical properties");
    for (label, value) in [
        ("Material name", "Test laminate"),
        ("Tg (°C)", "180"),
        ("Dk", "4.2"),
        ("Df", "0.018"),
        ("Frequency (Hz)", "1000000000"),
        ("Source document", "Original test specification"),
    ] {
        replace(&mut h, label, value);
    }
    for (field, choice) in [("Tg method", "DSC"), ("Basis", "Typical")] {
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, field).scroll_to_me();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, field).click();
        h.run();
        click(&mut h, choice);
    }
    h.get_by_label("Save material to draft").scroll_to_me();
    h.run();
    click(&mut h, "Save material to draft");
    assert_eq!(h.state().session.revision(), revision);
    if let Dialog::BoardSetup(edit) = &h.state().dialog {
        assert!(edit.material_edit.is_none(), "{:?}", edit.error);
        assert_eq!(edit.candidate.materials.len(), 2);
    }
    page(&mut h, "Physical stackup");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Dielectric 1").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Construction").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Construction").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Core").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Material specification").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Material specification").click();
    h.run();
    click(&mut h, "Test laminate · r1");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    assert_eq!(setup.stackup().strata.len(), 15);
    let material = setup.materials().iter().find(|m| m.name == "Test laminate").unwrap();
    assert_eq!(material.tg[0].temperature_milli_c, 180000);
    assert_eq!(material.dielectric[0].dk_millionths, Some(4200000));
    assert_eq!(material.dielectric[0].df_millionths, Some(18000));
    assert!(
        matches!(&setup.stackup().strata[1],Stratum::Dielectric{construction:Some(Construction::Core{material:Some(reference),..}),..} if *reference==material.reference())
    );
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&bytes).unwrap()).unwrap(), bytes);
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Thickness fitting preserves locked dielectric dimensions and all copper, distributes the
/// exact residual nanometers, and rejects impossible targets without partial draft changes.
#[test]
fn dielectric_fitting_respects_locks_and_rejects_invalid_targets() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    count(&mut h, 6);
    click(&mut h, "Apply board setup");
    click(&mut h, "Board setup");
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    let candidate = &mut edit.candidate;
    for i in (0..candidate.thickness.len()).step_by(2) {
        candidate.thickness[i] = Length::new(Some(35000), edit.unit);
    }
    let Stratum::Dielectric { id, .. } = candidate.setup.stackup().strata[1] else { panic!("gap") };
    candidate.thickness[1] = Length::new(Some(300000), edit.unit);
    edit.locked.insert(id.to_string());
    edit.target_thickness = "1.6 mm".into();
    edit.fit().unwrap();
    let value = edit.candidate.value(edit.unit).unwrap();
    assert_eq!(value.laminate_thickness_nm(), Some(1600000));
    assert_eq!(value.stackup().strata[1].thickness_nm(), Some(300000));
    edit.target_thickness = "0.1 mm".into();
    assert!(edit.fit().is_err());
    assert_eq!(edit.candidate.value(edit.unit).unwrap(), value);
    edit.target_thickness = "-1 mm".into();
    assert!(edit.fit().is_err());
    assert_eq!(edit.candidate.value(edit.unit).unwrap(), value);
}

/// Navigating between layer and print pages retains a single draft; invalid print settings
/// publish neither edit, and a successful Apply/Undo changes and restores them together.
#[test]
fn layer_and_silkscreen_drafts_share_validation_and_undo() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        click(&mut h, "Board setup");
        click(&mut h, "Apply board setup");
        assert!(h.query_by_label("Edit silkscreen settings").is_none());
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        click(&mut h, "Board setup…");
        replace(&mut h, "Layer name Top", "Signal");
        page(&mut h, "Silkscreen");
        replace(&mut h, "Stroke width", "2 mm");
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        replace(&mut h, "Stroke width", "0.2 mm");
        page(&mut h, "Board editor layers");
        assert_eq!(h.get_by_label("Layer name Top").value().as_deref(), Some("Signal"));
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(h.state().session.revision(), revision + 1);
        assert_eq!(h.state().session.inspect()["project"]["board"]["silkscreen"]["stroke_width_nm"], 200_000);
        click(&mut h, "Undo");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A board without saved setup opens the complete form immediately. All pages share one
/// disposable draft, and reopening after Apply exposes the same controls and adopted values.
#[test]
fn first_and_subsequent_setup_openings_share_the_complete_editor() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup…");
        assert!(h.get_by_label("Board setup…").rect().height() >= pcbcraft_chrome::Tokens::get().control_height);
        h.get_by_label("Apply board setup");
        replace(&mut h, "Layer name Top", "Signal");
        page(&mut h, "Physical stackup");
        replace(&mut h, "Signal thickness", "0.035 mm");
        page(&mut h, "Silkscreen");
        replace(&mut h, "Text height", "1.2 mm");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Cancel");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Board setup…");
        replace(&mut h, "Layer name Top", "Signal");
        page(&mut h, "Silkscreen");
        replace(&mut h, "Text height", "1.2 mm");
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::None));
        click(&mut h, "Board setup…");
        assert_eq!(h.get_by_label("Layer name Signal").value().as_deref(), Some("Signal"));
        page(&mut h, "Silkscreen");
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Text height");
        click(&mut h, "Cancel");
        click(&mut h, "Undo");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Profile imports preview only in their owning form; Apply/Undo share the existing board
/// transaction. Closing/reopening, stale revisions and lost workers cannot adopt old results.
#[test]
fn profile_import_is_staged_revision_checked_and_owned_by_its_form() {
    use pcbcraft_engine::board::setup::{StackupPreset, profile::SetupProfile};
    let mut h = harness(1200.);
    let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let source =
        h.state().session.project().unwrap().boards().next().unwrap().setup_draft(2).unwrap().with_starting_stackup(StackupPreset::Fr4TwoOz).unwrap();
    let profile = SetupProfile::new("Shared heavy copper".into(), source, Default::default()).unwrap();
    click(&mut h, "Board setup");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::Imported(Box::new(profile.clone())))).unwrap();
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    page(&mut h, "Profiles");
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Profile name").value().as_deref(), Some("Shared heavy copper"));
    click(&mut h, "Apply board setup");
    assert_eq!(h.state().session.project().unwrap().board_setup().unwrap().stackup().strata[0].thickness_nm(), Some(70000));
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    click(&mut h, "Board setup");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    click(&mut h, "Cancel");
    assert!(h.state().board_profile_files.busy());
    send.send(Ok(profile_io::Outcome::Imported(Box::new(profile.clone())))).unwrap();
    click(&mut h, "Board setup");
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert_eq!(edit.profile_name, "Board setup");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    h.state_mut().run("project.rename", &json!({"name":"Changed while importing"}));
    assert!(h.state().message.is_none());
    send.send(Ok(profile_io::Outcome::Imported(Box::new(profile)))).unwrap();
    h.run();
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert_eq!(edit.profile_name, "Board setup");
    assert!(edit.error.as_ref().unwrap().contains("project or view changed"));
    click(&mut h, "Cancel");
    click(&mut h, "Undo");
    click(&mut h, "Board setup");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    drop(send);
    h.run();
    assert!(!h.state().board_profile_files.busy());
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert!(edit.error.as_ref().unwrap().contains("worker stopped"));
    click(&mut h, "Cancel");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
}

/// An abandoned picker reserves the one file slot, but only its owning form waits to Apply.
/// A reopened form can commit initial or existing setup without adopting the old result.
#[test]
fn abandoned_profile_job_does_not_block_reopened_setup_apply() {
    use pcbcraft_engine::board::setup::{StackupPreset, profile::SetupProfile};
    for width in [1200., 700.] {
        for initialized in [false, true] {
            let mut h = harness(width);
            click(&mut h, "Board setup");
            if initialized {
                click(&mut h, "Apply board setup");
                click(&mut h, "Board setup");
            }
            let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            let source = h
                .state()
                .session
                .project()
                .unwrap()
                .boards()
                .next()
                .unwrap()
                .setup_draft(2)
                .unwrap()
                .with_starting_stackup(StackupPreset::Fr4TwoOz)
                .unwrap();
            let profile = SetupProfile::new("Abandoned import".into(), source, Default::default()).unwrap();
            let (ticket, send) = h.state_mut().board_profile_files.stand_in();
            let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
            edit.profile_ticket = Some(ticket);
            h.run();
            assert!(h.get_by_label("Apply board setup").accesskit_node().is_disabled());
            click(&mut h, "Cancel");
            click(&mut h, "Board setup");
            assert!(h.state().board_profile_files.busy());
            assert!(!h.get_by_label("Apply board setup").accesskit_node().is_disabled());
            page(&mut h, "Profiles");
            assert!(h.get_by_label("Import profile…").accesskit_node().is_disabled());
            assert!(h.get_by_label("Export profile…").accesskit_node().is_disabled());
            page(&mut h, "Board editor layers");
            replace(&mut h, "Layer name Top", "Signal");
            click(&mut h, "Apply board setup");
            assert!(matches!(h.state().dialog, Dialog::None));
            assert!(h.state().board_profile_files.busy());
            let setup = h.state().session.project().unwrap().board_setup().unwrap();
            assert!(setup.layers().iter().any(|layer| layer.name == "Signal"));
            assert_eq!(setup.stackup().strata[0].thickness_nm(), Some(35_000));
            let after = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            send.send(Ok(profile_io::Outcome::Imported(Box::new(profile)))).unwrap();
            click(&mut h, "Board setup");
            assert!(!h.state().board_profile_files.busy());
            let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
            assert_eq!(edit.profile_name, "Board setup");
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after);
            click(&mut h, "Cancel");
            click(&mut h, "Undo");
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        }
    }
}

/// Blank, malformed and out-of-range silkscreen dimensions explain the preview failure before
/// Apply. Apply/export share that error and cannot change authored bytes or launch a file job.
#[test]
fn silkscreen_validation_is_visible_before_apply_and_export() {
    for width in [1200., 700.] {
        for initialized in [false, true] {
            let mut h = harness(width);
            click(&mut h, "Board setup");
            if initialized {
                click(&mut h, "Apply board setup");
                click(&mut h, "Board setup");
            }
            let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            let revision = h.state().session.revision();
            page(&mut h, "Silkscreen");
            for (label, value, error) in [
                ("Text height", "", "Enter a text height."),
                ("Stroke width", "", "Enter a stroke width."),
                ("Pad clearance", "", "Enter a pad clearance."),
                ("Stroke width", "nope", "Invalid stroke width: Enter a number, such as 20 mil or 0.5 mm"),
                (
                    "Stroke width",
                    "2 mm",
                    "silkscreen requires positive text height up to 10 mm, stroke width up to half the text height, and clearance from 0 to 10 mm",
                ),
            ] {
                let original = h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).value().unwrap();
                replace(&mut h, label, value);
                h.get_by_label(error);
                assert_eq!(h.state().session.revision(), revision);
                click(&mut h, "Apply board setup");
                let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
                assert_eq!(edit.error.as_deref(), Some(error));
                assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
                page(&mut h, "Profiles");
                click(&mut h, "Export profile…");
                assert!(!h.state().board_profile_files.busy());
                let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
                assert_eq!(edit.error.as_deref(), Some(error));
                page(&mut h, "Silkscreen");
                replace(&mut h, label, &original);
            }
            click(&mut h, "Cancel");
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        }
    }
}

/// Family and copper presets stay disposable until Apply, reuse immutable catalog pins, and
/// make no supplier measurements. Custom material editing keeps characterization optional.
#[test]
fn starting_material_and_copper_presets_stage_real_board_settings() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        page(&mut h, "Materials");
        click(&mut h, "Use High-Tg FR-4");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Use High-Tg FR-4");
        let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
        assert_eq!(edit.candidate.materials.len(), 2);
        assert!(edit.candidate.materials.iter().all(|m| m.tg.is_empty() && m.dielectric.is_empty()));
        click(&mut h, "Add material");
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Material name");
        assert!(h.query_by_role_and_label(egui::accesskit::Role::TextInput, "Tg (°C)").is_none());
        click(&mut h, "Cancel");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Board setup");
        page(&mut h, "Physical stackup");
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Starting stackup").click();
        h.run();
        click(&mut h, "FR-4 · 2 oz copper · 1.6 mm");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Apply board setup");
        let setup = h.state().session.project().unwrap().board_setup().unwrap();
        assert_eq!(setup.stackup().strata[0].thickness_nm(), Some(70000));
        assert_eq!(setup.laminate_thickness_nm(), Some(1600000));
        click(&mut h, "Undo");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Embedded rule pages retain Setup navigation and publish the same one-step commands,
/// without applying an untouched initial layer/stackup suggestion.
#[test]
fn design_rules_pages_share_setup_host_and_command_history() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        page(&mut h, "Board defaults");
        h.run();
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Use built-in defaults");
        replace(&mut h, "Copper clearance", "0.4 mm");
        click(&mut h, "Apply board defaults");
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        assert!(h.state().session.project().unwrap().board_setup().is_none());
        assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().effective_rules().values.clearance_nm, 400000);
        click(&mut h, "Cancel");
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Board setup");
        page(&mut h, "Net classes");
        h.run();
        click(&mut h, "New class");
        replace(&mut h, "Class name", "Signal");
        click(&mut h, "Copper clearance");
        replace(&mut h, "Copper clearance value", "0.35 mm");
        click(&mut h, "Save class");
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        assert_eq!(h.state().session.project().unwrap().net_classes().definitions[0].name, "Signal");
        assert!(h.state().session.project().unwrap().board_setup().is_none());
        click(&mut h, "Cancel");
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Page switches retain all fields; successful rule saves advance only the host's own revision,
/// leaving staged layer/stackup edits available for a subsequent explicit setup Apply.
#[test]
fn design_rules_pages_retain_drafts_across_owned_saves() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        replace(&mut h, "Layer name Top", "My copper");
        page(&mut h, "Board defaults");
        click(&mut h, "Use built-in defaults");
        replace(&mut h, "Copper clearance", "0.4 mm");
        page(&mut h, "Net classes");
        click(&mut h, "New class");
        replace(&mut h, "Class name", "Signal");
        click(&mut h, "Copper clearance");
        replace(&mut h, "Copper clearance value", "0.35 mm");
        page(&mut h, "Board defaults");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Copper clearance").value().as_deref(), Some("0.4 mm"));
        click(&mut h, "Apply board defaults");
        page(&mut h, "Net classes");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Class name").value().as_deref(), Some("Signal"));
        click(&mut h, "Save class");
        page(&mut h, "Board editor layers");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Layer name Top").value().as_deref(), Some("My copper"));
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::None));
        let project = h.state().session.project().unwrap();
        assert_eq!(
            project
                .board_setup()
                .unwrap()
                .layers()
                .iter()
                .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front))
                .unwrap()
                .name,
            "My copper"
        );
        assert_eq!(project.net_classes().definitions[0].name, "Signal");
        for _ in 0..3 {
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
        }
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Setup Apply cannot close over unsaved rule drafts; subsequent rule saves retain authority,
/// and native reopen sees all three explicit edits through their existing shared commands.
#[test]
fn setup_apply_keeps_pending_rule_pages_open() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    replace(&mut h, "Layer name Top", "Saved copper");
    page(&mut h, "Board defaults");
    click(&mut h, "Use built-in defaults");
    replace(&mut h, "Copper clearance", "0.4 mm");
    page(&mut h, "Net classes");
    click(&mut h, "New class");
    replace(&mut h, "Class name", "Power");
    click(&mut h, "Copper clearance");
    replace(&mut h, "Copper clearance value", "0.5 mm");
    page(&mut h, "Board editor layers");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert!(h.state().session.project().unwrap().net_classes().definitions.is_empty());
    page(&mut h, "Net classes");
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Class name").value().as_deref(), Some("Power"));
    click(&mut h, "Save class");
    page(&mut h, "Board defaults");
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Copper clearance").value().as_deref(), Some("0.4 mm"));
    click(&mut h, "Apply board defaults");
    click(&mut h, "Cancel");
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&bytes).unwrap();
    assert_eq!(
        reopened
            .board_setup()
            .unwrap()
            .layers()
            .iter()
            .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front))
            .unwrap()
            .name,
        "Saved copper"
    );
    assert_eq!(reopened.net_classes().definitions[0].name, "Power");
    assert_eq!(reopened.boards().next().unwrap().effective_rules().values.clearance_nm, 400000);
}

/// Partial invalid edits survive navigation and Cancel discards every uncommitted page.
/// An external edit never receives the owned-save rebinding used by these embedded editors.
#[test]
fn design_rules_pages_preserve_invalid_fields_and_refuse_external_revisions() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        replace(&mut h, "Layer name Top", "Pending");
        page(&mut h, "Silkscreen");
        replace(&mut h, "Text height", "invalid");
        page(&mut h, "Net classes");
        click(&mut h, "New class");
        replace(&mut h, "Class name", "Signal");
        click(&mut h, "Copper clearance");
        replace(&mut h, "Copper clearance value", "invalid");
        page(&mut h, "Board defaults");
        click(&mut h, "Use built-in defaults");
        replace(&mut h, "Copper clearance", "invalid");
        page(&mut h, "Silkscreen");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Text height").value().as_deref(), Some("invalid"));
        page(&mut h, "Net classes");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Copper clearance value").value().as_deref(), Some("invalid"));
        assert!(h.get_by_role_and_label(egui::Role::Button, "Save class").accesskit_node().is_disabled());
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Cancel");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Board setup");
        page(&mut h, "Net classes");
        click(&mut h, "New class");
        replace(&mut h, "Class name", "Preserved");
        h.state_mut().run("project.rename", &json!({"name":"Concurrent edit"}));
        h.run();
        let concurrent = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        page(&mut h, "Board defaults");
        page(&mut h, "Net classes");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Class name").value().as_deref(), Some("Preserved"));
        assert!(h.get_by_role_and_label(egui::Role::Button, "Save class").accesskit_node().is_disabled());
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), concurrent);
    }
}

/// Page-local cancellation does not discard another setup page's pending fields.
#[test]
fn embedded_rule_reverts_keep_other_setup_drafts() {
    let mut h = harness(700.);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Board setup");
    replace(&mut h, "Layer name Top", "Keep this");
    page(&mut h, "Net classes");
    click(&mut h, "New class");
    replace(&mut h, "Class name", "Discard this");
    click(&mut h, "Discard class changes");
    assert!(h.query_by_label("Class name").is_none());
    assert!(!h.get_by_role_and_label(egui::Role::Button, "New class").accesskit_node().is_disabled());
    page(&mut h, "Board defaults");
    click(&mut h, "Use built-in defaults");
    replace(&mut h, "Copper clearance", "invalid");
    click(&mut h, "Revert changes");
    assert!(h.get_by_role_and_label(egui::Role::TextInput, "Copper clearance").accesskit_node().is_disabled());
    page(&mut h, "Board editor layers");
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Layer name Top").value().as_deref(), Some("Keep this"));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Cancel");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Invalid first-board settings remain a disposable draft; error correction creates the
/// configured board in one edit. The existing board-rule pages wait for physical ownership.
#[test]
fn first_board_setup_rejects_invalid_fields_without_creating_ownership() {
    let mut app = PcbApp::default();
    app.start_new_project_in(Workspace::Schematic);
    let view = app.views.active.id();
    app.apply_workspace(view, Workspace::Board, pcbcraft_chrome::workspace::Placement::Here);
    // The new board's side cards take a frame or two to share their columns by height.
    let mut h = Harness::builder().with_size(egui::vec2(1200., 900.)).with_max_steps(8).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Create board");
    assert!(h.get_by_role_and_label(egui::Role::Button, "Board defaults").accesskit_node().is_disabled());
    assert!(h.get_by_role_and_label(egui::Role::Button, "Net classes").accesskit_node().is_disabled());
    page(&mut h, "Silkscreen");
    replace(&mut h, "Text height", "0");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().session.project().unwrap().board_target().is_none());
    replace(&mut h, "Text height", "2 mm");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision + 1);
    let target = h.state().session.project().unwrap().board_target().unwrap();
    assert_eq!(h.state().session.project().unwrap().board_view(target).unwrap().silkscreen().text_height_nm, 2_000_000);
}

#[cfg(not(target_arch = "wasm32"))]
mod reference;

/// At a compact Board Setup width, each solder mask card keeps its short labels, the thickness
/// unit beside the input and the empty-field examples unelided and inside their clip. The
/// examples are presentation only: applying the untouched cards stores no mask entry.
#[test]
fn solder_mask_cards_keep_labels_unit_and_examples_readable_when_narrow() {
    let mut h = harness(700.);
    click(&mut h, "Board setup");
    page(&mut h, "Physical stackup");
    // Return the visible text shapes for `text` on the row of `input`, failing if any is elided.
    let shown = |h: &Harness<'_, PcbApp>, text: &str, input: egui::Rect| -> Vec<egui::Rect> {
        h.output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(drawn) if drawn.galley.job.text == text => {
                    let rect = egui::Rect::from_min_size(drawn.pos, drawn.galley.size());
                    let on_row = rect.center().y > input.top() && rect.center().y < input.bottom();
                    (on_row && shape.clip_rect.contains_rect(rect)).then(|| {
                        assert!(!drawn.galley.elided, "{text} must not be elided");
                        rect
                    })
                }
                _ => None,
            })
            .collect()
    };
    let unit = h.state().preferences.units;
    for side in ["Front", "Back"] {
        for (field, label, example) in [
            ("thickness", "Thickness", solder_mask::thickness_example(unit)),
            ("Dk", "Dk", "e.g. 3.8"),
            ("loss tangent", "Loss tangent", "Optional, e.g. 0.02"),
        ] {
            let name = format!("{side} solder mask {field}");
            h.get_by_role_and_label(egui::Role::TextInput, &name).scroll_to_me();
            h.run();
            assert!(h.query_by_label_contains("Leave a side blank when its mask is unknown").is_some());
            let node = h.get_by_role_and_label(egui::Role::TextInput, &name);
            assert!(node.value().is_none_or(|value| value.is_empty()), "{name} must start blank");
            let input = node.rect();
            assert!(shown(&h, label, input).iter().any(|rect| rect.right() <= input.left()), "{name}: label {label} beside the input");
            assert!(shown(&h, example, input).iter().any(|rect| input.contains_rect(*rect)), "{name}: example inside the input");
            if field == "thickness" {
                assert!(shown(&h, unit.symbol(), input).iter().any(|rect| rect.left() >= input.right()), "{name}: unit beside the input");
            }
        }
    }
    click(&mut h, "Apply board setup");
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    assert!(setup.solder_mask(Side::Front).is_none() && setup.solder_mask(Side::Back).is_none());
}

/// The Silkscreen page lets the user choose reference-designator readability (Off, Bottom or
/// right, Bottom or left), applies it atomically with Undo, and carries it across profile imports.
#[test]
fn silkscreen_text_readability_selector_applies_undoes_and_imports_from_profile() {
    use pcbcraft_engine::board::{
        setup::profile::SetupProfile,
        silkscreen::{Settings, TextReadability},
    };

    let mut h = harness(1200.);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Board setup");
    page(&mut h, "Silkscreen");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Keep readable").click();
    h.run();
    click(&mut h, "Bottom or right");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    let current = |h: &Harness<'_, PcbApp>| {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().silkscreen().text_readability
    };
    assert_eq!(current(&h), TextReadability::BottomOrRight);

    // Reopening shows the saved choice, switching to Bottom or left applies, and Undo steps back.
    click(&mut h, "Board setup");
    page(&mut h, "Silkscreen");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Keep readable").click();
    h.run();
    click(&mut h, "Bottom or left");
    click(&mut h, "Apply board setup");
    assert_eq!(current(&h), TextReadability::BottomOrLeft);

    click(&mut h, "Undo");
    assert_eq!(current(&h), TextReadability::BottomOrRight);
    click(&mut h, "Undo");
    assert_eq!(current(&h), TextReadability::Off);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    // Profile import adopts text_readability into the staged draft and shows it in the summary.
    click(&mut h, "Board setup");
    let source = h.state().session.project().unwrap().boards().next().unwrap().setup_draft(2).unwrap();
    let profile =
        SetupProfile::new("Readable profile".into(), source, Settings { text_readability: TextReadability::BottomOrRight, ..Settings::default() })
            .unwrap();
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::Imported(Box::new(profile)))).unwrap();
    h.run();
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert_eq!(edit.text_readability, TextReadability::BottomOrRight);
    click(&mut h, "Apply board setup");
    assert_eq!(current(&h), TextReadability::BottomOrRight);
}
