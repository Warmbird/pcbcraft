//! Model states: each placed footprint reports exactly one state, built here only through
//! shared commands and ordinary saves, as `docs/design/3d-model-records.md#model-states` lists.
use super::*;
use crate::{
    board::model_states::INSPECT_MODEL_STATES,
    persistence::{decode_packed, encode_packed},
};

/// A STEP file the reader accepts, with one solid.
const BOX: &[u8] = include_bytes!("../../../../../geometry/tests/fixtures/step/box.step");

/// [`BOX`] with a second, empty solid that the reader refuses as `#900`.
fn refused_solid() -> Vec<u8> {
    let text = String::from_utf8(BOX.to_vec()).unwrap().replace("\r\n", "\n");
    let footer = "ENDSEC;\nEND-ISO-10303-21;";
    let spliced = text.replacen("('box',(#159,#167", "('box',(#159,#900,#167", 1).replacen(
        footer,
        &format!("#900=SHELL_BASED_SURFACE_MODEL('',(#901));\n#901=CLOSED_SHELL('',());\n{footer}"),
        1,
    );
    assert!(spliced.contains("#159,#900,#167") && spliced.contains("#901=CLOSED_SHELL"));
    spliced.into_bytes()
}

/// One library part: its id and its package's model binding, or `Null` for none.
struct Part<'a> {
    id: &'a str,
    model: Json,
}

/// A part bound to model record `model` revision 1 of `parts-demo`.
fn bound(id: &str) -> Json {
    json!({"kind":"library","definition":{"library":"parts-demo","id":id,"revision":1}})
}

/// Install `parts` with the model records `records` (each describing its bytes), answer byte
/// requests from `library` by SHA-256, counting each in `reads`, then place each part and its
/// footprint, in order.
fn board(parts: &[Part], records: &[(&str, &[u8], &str)], library: BTreeMap<String, Vec<u8>>, reads: Arc<AtomicUsize>) -> Session {
    let records: Vec<_> = records.iter().map(|(model, bytes, redistribution)| record(model, bytes, redistribution)).collect();
    let mut session = unplaced_board(parts, &records, library, reads);
    for (index, part) in parts.iter().enumerate() {
        place_with_footprint(&mut session, part.id, index);
    }
    session
}

/// Install `parts` and `records` as [`board`] does, without placing any part.
fn unplaced_board(parts: &[Part], records: &[ModelRecord], library: BTreeMap<String, Vec<u8>>, reads: Arc<AtomicUsize>) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut documents = documents();
    let template: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    for part in parts {
        let mut document = template.clone();
        document["id"] = json!(part.id);
        if !part.model.is_null() {
            document["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
            document["packages"]["0603"]["model"] = part.model.clone();
        }
        documents.insert(format!("parts/{}.json", part.id), document.to_string());
    }
    for record in records {
        documents.insert(format!("models/{}.json", record.id), record.encode().unwrap());
    }
    let source = NativeSource::load(&documents).unwrap().with_model_reader(move |record: &ModelRecord| {
        reads.fetch_add(1, Ordering::SeqCst);
        library.get(&record.geometry.sha256).cloned().ok_or_else(|| "not in this library".into())
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();
    session
}

/// Place library part `id` and its assigned footprint, 10 mm right per `index`.
fn place_with_footprint(session: &mut Session, id: &str, index: usize) {
    let reference = Reference { library: "parts-demo".into(), id: id.into(), revision: 1 };
    let resolved = session.libraries.resolve_part(&reference).unwrap();
    let x_nm = 10_000_000 * index as i64;
    let params = json!({"library":"parts-demo","definition":id,"definition_revision":1,"package":"0603",
        "definition_digest":sources::part_digest(resolved),"x_nm":x_nm,"y_nm":0});
    apply(session, PLACE_PART, params);
    let component = session.project().unwrap().components.values().last().unwrap().id();
    apply(session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x_nm,"y_nm":0}));
}

/// `(reference, state, mode)` of each footprint, in board order, as the shared command reports.
fn states(session: &mut Session) -> Vec<(String, String, Option<String>)> {
    let reply = session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap();
    let rows = reply["model_states"]["footprints"].as_array().unwrap();
    rows.iter()
        .map(|row| {
            (row["reference"].as_str().unwrap().to_owned(), row["state"].as_str().unwrap().to_owned(), row["mode"].as_str().map(str::to_owned))
        })
        .collect()
}

/// The reported state of the footprint whose reference is `reference`.
fn state_of(session: &mut Session, reference: &str) -> String {
    states(session).into_iter().find(|(name, _, _)| name == reference).unwrap().1
}

/// Linked models report each state their record and library bytes give, in the contract's
/// order; a model never blocks electrical editing.
#[test]
fn each_linked_footprint_reports_its_model_state() {
    let refused = refused_solid();
    let other = b"ISO-10303-21;\n/* not the recorded bytes */\nEND-ISO-10303-21;\n".to_vec();
    let parts = [
        Part { id: "plain", model: Json::Null },
        Part { id: "fiducial", model: json!({"kind":"no_body"}) },
        Part { id: "lost", model: bound("lost-body") },
        Part { id: "offline", model: bound("offline-body") },
        Part { id: "changed", model: bound("changed-body") },
        Part { id: "junk", model: bound("junk-body") },
        Part { id: "partial", model: bound("partial-body") },
        Part { id: "box", model: bound("box-body") },
    ];
    let records = [
        ("offline-body", TALL, "allowed"),
        ("changed-body", WIDE, "allowed"),
        ("junk-body", BODY, "allowed"),
        ("partial-body", refused.as_slice(), "allowed"),
        ("box-body", BOX, "unknown"),
    ];
    let mut held = library(&[BODY, refused.as_slice(), BOX]);
    held.insert(format!("{:x}", Sha256::digest(WIDE)), other);
    let mut session = board(&parts, &records, held, Arc::default());
    let reply = session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap();
    let report = &reply["model_states"];
    let rows = report["footprints"].as_array().unwrap();
    let got: Vec<_> = rows.iter().map(|row| row["state"].as_str().unwrap()).collect();
    assert_eq!(
        got,
        ["unbound", "no_body", "record_missing", "geometry_unavailable", "hash_mismatch", "unreadable", "unreadable", "bound"],
        "{reply:#}"
    );
    assert!(rows.iter().all(|row| row["footprint"].as_str().unwrap().starts_with("footprint-") && row["component"].is_string()));
    assert_eq!(rows[2]["model"], json!({"library":"parts-demo","id":"lost-body","revision":1}));
    assert!(rows[2].get("mode").is_none(), "an unpinned record has no storage mode");
    assert!(rows[6]["reason"].as_str().unwrap().contains("#900"), "{}", rows[6]);
    // An `unknown` record stays linked even with an Embed default, and is still checked.
    assert_eq!(rows[7]["mode"], "link");
    assert!(rows[7].get("reason").is_none());
    assert_eq!(
        report["counts"],
        json!({"no_body":1,"unbound":1,"record_missing":1,"geometry_unavailable":1,"hash_mismatch":1,"unreadable":2,"bound":1})
    );
    assert_eq!(reply["revision"], json!(session.revision()));

    // Reading changes nothing, and electrical editing continues with every state present.
    let revision = session.revision();
    assert_eq!(session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap(), reply, "a second check differs");
    assert_eq!(session.revision(), revision);
    place_with_footprint(&mut session, "plain", parts.len());
    assert_eq!(states(&mut session).len(), parts.len() + 1);
}

/// Embedded models are checked from the project's own bytes: present and readable bytes are
/// `bound` offline, missing bytes `geometry_unavailable`, and bytes that differ `hash_mismatch`,
/// in a folder or an archive. The project still opens and saves.
#[test]
fn embedded_bytes_report_their_state_after_reopening() {
    let parts = [Part { id: "box", model: bound("box-body") }];
    let mut session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), Arc::default());
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    assert_eq!(states(&mut session), [("R1".to_owned(), "bound".to_owned(), Some("embed".to_owned()))]);

    let native = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut tampered = native.clone();
    tampered.insert(asset(BOX), WIDE.to_vec());
    session.open_snapshot(decode_documents(&tampered).unwrap());
    assert_eq!(state_of(&mut session, "R1"), "hash_mismatch");
    let mut missing = native.clone();
    missing.remove(&asset(BOX));
    session.open_snapshot(decode_documents(&missing).unwrap());
    assert_eq!(state_of(&mut session, "R1"), "geometry_unavailable");

    // An archive whose asset differs from its manifest entry opens without it, as a mismatch.
    let mut entries = unzip(&encode_packed(decode_documents(&native).unwrap()).unwrap());
    entries.insert(asset(BOX), WIDE.to_vec());
    let unpacked = decode_packed(&zip(&entries)).unwrap();
    assert!(unpacked.project.asset_payload(&asset(BOX)).is_none());
    session.open_snapshot(unpacked.project);
    assert_eq!(state_of(&mut session, "R1"), "hash_mismatch");
    let mut entries = unzip(&encode_packed(decode_documents(&native).unwrap()).unwrap());
    entries.remove(&asset(BOX));
    session.open_snapshot(decode_packed(&zip(&entries)).unwrap().project);
    assert_eq!(state_of(&mut session, "R1"), "geometry_unavailable");
}

/// A canceled job reports nothing, and the editor's capture reads no model bytes.
#[test]
fn capture_reads_nothing_and_a_canceled_job_reports_nothing() {
    let parts = [Part { id: "box", model: bound("box-body") }];
    let reads = Arc::new(AtomicUsize::new(0));
    let mut session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), reads.clone());
    reads.store(0, Ordering::SeqCst);
    let mut job = session.model_states_job(&json!({})).unwrap();
    assert_eq!((reads.load(Ordering::SeqCst), job.progress().total), (0, 1));
    job.cancellation().store(true, Ordering::Release);
    assert!(job.step());
    assert!(job.take_report().is_none());
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert_eq!(state_of(&mut session, "R1"), "bound");
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

/// Two Embed records naming the same SHA-256 with different sizes: the bytes match one, which
/// keeps them, and only the other reports `hash_mismatch`, not `geometry_unavailable`.
#[test]
fn a_record_whose_size_differs_from_shared_bytes_reports_a_mismatch() {
    let parts = [Part { id: "box", model: bound("box-body") }, Part { id: "wrong", model: bound("wrong-body") }];
    let mut wrong = serde_json::to_value(record("wrong-body", BOX, "allowed")).unwrap();
    wrong["geometry"]["size_bytes"] = json!(BOX.len() + 1);
    let records = [record("box-body", BOX, "allowed"), serde_json::from_value(wrong).unwrap()];
    let mut session = unplaced_board(&parts, &records, library(&[BOX]), Arc::default());
    place_with_footprint(&mut session, "box", 0);
    try_set(&mut session, json!({"default":"embed"})).unwrap();
    // Placing a part whose model cannot be embedded is not refused; it stays Embed without bytes.
    place_with_footprint(&mut session, "wrong", 1);
    let reply = session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap();
    let rows = reply["model_states"]["footprints"].as_array().unwrap();
    let got: Vec<_> = rows.iter().map(|row| (row["state"].as_str().unwrap(), row["mode"].as_str().unwrap())).collect();
    assert_eq!(got, [("bound", "embed"), ("hash_mismatch", "embed")], "{reply:#}");
    assert!(rows[1]["reason"].as_str().unwrap().contains(&format!("{} bytes", BOX.len())), "{}", rows[1]);
}

/// A footprint whose component was deleted after the update baseline keeps its component and
/// accepted reference in the report while it waits for review, and is unbound.
#[test]
fn a_footprint_pending_removal_keeps_its_identity() {
    let parts = [Part { id: "box", model: bound("box-body") }];
    let mut session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), Arc::default());
    let component = session.project().unwrap().components.values().next().unwrap().id();
    apply(&mut session, crate::INITIALIZE_UPDATE_BASELINE, json!({}));
    let symbol = session.project().unwrap().symbols()[0].id();
    apply(&mut session, crate::DELETE_SYMBOL, json!({"symbol":symbol}));
    assert!(session.project().unwrap().components.is_empty());
    let reply = session.execute(INSPECT_MODEL_STATES, &json!({})).unwrap();
    let row = &reply["model_states"]["footprints"][0];
    assert_eq!((&row["component"], &row["reference"], &row["state"]), (&json!(component), &json!("R1"), &json!("unbound")), "{reply:#}");
}

#[test]
fn footprint_default_only_fills_packages_without_an_explicit_choice() {
    let parts = [
        Part { id: "plain", model: Json::Null },
        Part { id: "fiducial", model: json!({"kind":"no_body"}) },
        Part { id: "override", model: bound("box-body") },
    ];
    let session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), Arc::default());
    let mut project = session.snapshot().unwrap();
    let catalog = session.libraries();
    let chip = catalog
        .source_items("bundled-basic-components")
        .iter()
        .filter_map(|item| item.model())
        .find(|model| model.id == "chip-resistor-0603")
        .unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    for definition in board.definitions.values_mut() {
        let fp = Arc::make_mut(definition);
        crate::board::footprint_assets::default_step::replace(&mut fp.assets, &mut fp.imported_body_models, Some((&chip, None))).unwrap();
    }
    let models = project.placed_models_with_catalog(catalog);
    assert_eq!(models.len(), 2);
    for id in ["box-body", "chip-resistor-0603"] {
        let group = models.iter().find(|m| m.record.id == id).unwrap();
        assert_eq!(group.placements.len(), 1);
        assert!(group.read(catalog).is_ok());
    }
}

/// The 3D views show models in this order until their triangles run out, so an assigned model comes
/// before a footprint default, whatever their libraries are called. A record used both ways comes
/// twice, so that its defaults don't go before another assigned model.
#[test]
fn assigned_models_come_before_footprint_defaults() {
    let parts = [Part { id: "plain", model: Json::Null }, Part { id: "override", model: bound("box-body") }];
    let session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), Arc::default());
    let catalog = session.libraries();
    for (source, id) in [("bundled-basic-components", "chip-resistor-0603"), ("native-parts", "box-body")] {
        let default = catalog.source_items(source).iter().filter_map(|item| item.model()).find(|model| model.id == id).unwrap();
        let mut project = session.snapshot().unwrap();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        for definition in board.definitions.values_mut() {
            let fp = Arc::make_mut(definition);
            crate::board::footprint_assets::default_step::replace(&mut fp.assets, &mut fp.imported_body_models, Some((&default, None))).unwrap();
        }
        let placed = |component: &str| {
            let (&owner, _) =
                project.components.iter().find(|(_, c)| c.part.as_ref().is_some_and(|part| part.resolved.definition.id == component)).unwrap();
            let footprint = project.board.footprints().iter().find(|footprint| footprint.schematic_owner() == Some(owner)).unwrap();
            (footprint.x_nm, footprint.y_nm)
        };
        let models = project.placed_models_with_catalog(catalog);
        let order: Vec<_> = models
            .iter()
            .map(|model| (model.record.id.as_str(), model.placements.iter().map(|p| (p.position.x_nm, p.position.y_nm)).collect::<Vec<_>>()))
            .collect();
        assert_eq!(order, [("box-body", vec![placed("override")]), (id, vec![placed("plain")])]);
    }
}

/// A record that is assigned to one package and the default of another is checked once.
#[test]
fn a_record_used_both_ways_is_checked_once() {
    let parts = [Part { id: "plain", model: Json::Null }, Part { id: "override", model: bound("box-body") }];
    let mut session = board(&parts, &[("box-body", BOX, "allowed")], library(&[BOX]), Arc::default());
    let catalog = session.model_catalog();
    let default = catalog.source_items("native-parts").iter().filter_map(|item| item.model()).find(|model| model.id == "box-body").unwrap();
    let mut project = session.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    for definition in board.definitions.values_mut() {
        let fp = Arc::make_mut(definition);
        crate::board::footprint_assets::default_step::replace(&mut fp.assets, &mut fp.imported_body_models, Some((&default, None))).unwrap();
    }
    assert_eq!(project.placed_models_with_catalog(&catalog).len(), 2);
    session.open_snapshot(project);
    let mut job = session.model_states_job(&json!({})).unwrap();
    assert_eq!(job.progress().total, 1);
    assert!(job.step());
    assert_eq!(job.take_report().unwrap().counts, BTreeMap::from([(crate::board::model_states::State::Bound, 2)]));
}

/// End-to-end `pcb.check_component_clearance` over library-bound STEP models:
/// verifies top-vs-bottom finite vertical gap vs infinite vertical check, scoped body heights,
/// `no_body` skipping, `unbound` (`missing`), refused solid (`unsupported`), deterministic output,
/// and that tessellated STEP models never report `verified_clear`.
#[test]
fn bound_step_component_clearance_distinguishes_modes_heights_and_geometry_states() {
    use crate::board::component_clearance::{CHECK_COMPONENT_CLEARANCE, findings::tests::validate_reply};
    if !pcbcraft_geometry::HAS_STEP_KERNEL {
        return;
    }
    let cube_step =
        pcbcraft_geometry::write_step("cube", &[pcbcraft_geometry::Body::cuboid("cube", [0, 0, 0], [1_000_000, 1_000_000, 1_000_000]).unwrap()])
            .unwrap();
    let refused = refused_solid();
    let parts = [
        Part { id: "top-a", model: bound("cube") },
        Part { id: "bottom-b", model: bound("cube") },
        Part { id: "fiducial", model: json!({"kind":"no_body"}) },
        Part { id: "unbound-c", model: Json::Null },
        Part { id: "bad-d", model: bound("bad") },
    ];
    let mut session = board(
        &parts,
        &[("cube", &cube_step, "allowed"), ("bad", &refused, "allowed")],
        library(&[cube_step.as_slice(), refused.as_slice()]),
        Arc::default(),
    );
    // Initialize board setup and move bottom-b to the back side first without declaring finished thickness:
    // bottom-side world pose must report `missing` rather than fabricating t = 0.
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let fps: Vec<String> = session.project().unwrap().board.footprints().iter().map(|f| format!("footprint-{}", f.id)).collect();
    // Place bottom-b directly underneath top-a at (0, 0) on the back side:
    // top-a spans X=[0..1mm], Y=[-1..0mm], Z=[0..1mm];
    // bottom-b (rotated 180 deg about Y at Z=-1.6mm) spans X=[-1..0mm], Y=[-1..0mm], Z=[-2.6..-1.6mm].
    // Shift bottom-b to X=+1mm so it overlaps top-a's XY footprint completely ([0..1mm] x [-1..0mm])
    // with a 1.6 mm vertical Z gap across the board thickness.
    apply(&mut session, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":fps[1],"x_nm":1_000_000,"y_nm":0,"rotation":0,"side":"back"}));

    let no_thickness = session
        .execute(
            CHECK_COMPONENT_CLEARANCE,
            &json!({
                "min_clearance_nm": 500_000,
                "first": {"side": "front", "area": {"min": {"x_nm": -1_000_000, "y_nm": -1_000_000}, "max": {"x_nm": 2_000_000, "y_nm": 1_000_000}}},
                "second": {"side": "back"}
            }),
        )
        .unwrap();
    assert_eq!(no_thickness["component_clearance"]["findings"][0]["outcome"], "missing", "{no_thickness}");

    // Now declare a 1.6 mm finished board thickness so bottom-side world poses are defined.
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    apply(&mut session, crate::SET_BOARD_SETUP, json!({"setup":setup}));

    // Scoped to the two bound STEP components via first={side:front}, second={side:back}.
    let finite_params = json!({
        "min_clearance_nm": 500_000,
        "vertical_mode": "finite",
        "vertical_gap_nm": 1_500_000,
        "max_height_nm": 1_000_000,
        "first": {"side": "front", "area": {"min": {"x_nm": -1_000_000, "y_nm": -1_000_000}, "max": {"x_nm": 2_000_000, "y_nm": 1_000_000}}},
        "second": {"side": "back"}
    });
    let finite = session.execute(CHECK_COMPONENT_CLEARANCE, &finite_params).unwrap();
    let finite_again = session.execute(CHECK_COMPONENT_CLEARANCE, &finite_params).unwrap();
    assert_eq!(finite, finite_again, "component clearance must repeat deterministically");
    let cc = &finite["component_clearance"];
    assert_eq!(cc["checked_pairs"], 1, "{cc}");
    assert!(cc["counts"].get("verified_clear").is_none(), "STEP meshes must never certify verified_clear: {cc}");
    assert_eq!(cc["counts"]["approximate_clear"], 1, "{cc}");
    let finding = &cc["findings"][0];
    assert_eq!(finding["first"]["footprint"], fps[0]);
    assert_eq!(finding["second"]["footprint"], fps[1]);
    assert_eq!(finding["outcome"], "approximate_clear");
    assert_eq!(finding["vertical_gap_nm"], 1_600_000);
    assert_eq!(finding["horizontal_distance_nm"], 0);
    let heights = cc["height_checks"].as_array().unwrap();
    assert_eq!(heights.len(), 2);
    assert_eq!(heights[0]["outcome"], "within_limit");
    assert_eq!(heights[0]["height_nm"], 1_000_000);
    assert_eq!(heights[1]["outcome"], "within_limit");
    assert_eq!(heights[1]["height_nm"], 1_000_000);

    // Tighter finite vertical gap (2.0 mm > 1.6 mm) flags approximate_violation.
    let tight_finite = session
        .execute(
            CHECK_COMPONENT_CLEARANCE,
            &json!({
                "min_clearance_nm": 500_000,
                "vertical_mode": "finite",
                "vertical_gap_nm": 2_000_000,
                "first": {"side": "front", "area": {"min": {"x_nm": -1_000_000, "y_nm": -1_000_000}, "max": {"x_nm": 2_000_000, "y_nm": 1_000_000}}},
                "second": {"side": "back"}
            }),
        )
        .unwrap();
    assert_eq!(tight_finite["component_clearance"]["findings"][0]["outcome"], "approximate_violation");
    assert_eq!(tight_finite["component_clearance"]["findings"][0]["required_nm"], 2_000_000);
    validate_reply(&tight_finite);
    let row = &tight_finite["component_clearance"]["findings"][0];
    assert_eq!((&row["kind"], &row["rule_id"]), (&json!("component_clearance"), &json!("vertical_gap_nm")), "{row}");
    assert_eq!(row["measure"], json!({"value":row["vertical_gap_nm"],"limit":2_000_000}), "{row}");
    assert!(row["message"].as_str().unwrap().starts_with("Mesh estimate: "), "{row}");

    // Same stacked pair under infinite vertical mode ignores the 1.6 mm vertical gap and violates.
    let infinite = session
        .execute(
            CHECK_COMPONENT_CLEARANCE,
            &json!({
                "min_clearance_nm": 500_000,
                "vertical_mode": "infinite",
                "first": {"side": "front", "area": {"min": {"x_nm": -1_000_000, "y_nm": -1_000_000}, "max": {"x_nm": 2_000_000, "y_nm": 1_000_000}}},
                "second": {"side": "back"}
            }),
        )
        .unwrap();
    assert_eq!(infinite["component_clearance"]["findings"][0]["outcome"], "approximate_violation");
    assert_eq!(infinite["component_clearance"]["findings"][0]["horizontal_distance_nm"], 0);
    assert_eq!(infinite["component_clearance"]["findings"][0]["vertical_gap_nm"], 1_600_000);
    validate_reply(&infinite);

    // Full-board check skips `no_body` (fiducial), reports `missing` for unbound-c and `unsupported` for bad-d.
    let full = session.execute(CHECK_COMPONENT_CLEARANCE, &json!({"min_clearance_nm":500_000,"max_height_nm":500_000})).unwrap();
    validate_reply(&full);
    let full_cc = &full["component_clearance"];
    assert_eq!(full_cc["skipped_no_body_components"], 1);
    // 4 non-no_body components -> 6 pairs:
    // (top-a, bottom-b) = approximate_clear
    // (top-a, unbound-c), (bottom-b, unbound-c), (unbound-c, bad-d) = missing (3; missing beats unsupported)
    // (top-a, bad-d), (bottom-b, bad-d) = unsupported (2)
    assert_eq!(full_cc["checked_pairs"], 6, "{full_cc}");
    assert_eq!(full_cc["counts"]["approximate_clear"], 1, "{full_cc}");
    assert_eq!(full_cc["counts"]["missing"], 3, "{full_cc}");
    assert_eq!(full_cc["counts"]["unsupported"], 2, "{full_cc}");
    assert!(full_cc["counts"].get("verified_clear").is_none());
    let full_heights = full_cc["height_checks"].as_array().unwrap();
    assert_eq!(full_heights[0]["outcome"], "exceeds_limit");
    assert_eq!(full_heights[2]["outcome"], "no_body");
    assert_eq!(full_heights[3]["outcome"], "missing");
    assert_eq!(full_heights[4]["outcome"], "unsupported");
}

/// A placement with one short packaged imported STEP body and one taller linked imported STEP body
/// must not falsely report `within_limit` or `approximate_clear` after reopen when the linked STEP
/// is unavailable; both height and pair outcomes must report `missing`.
#[test]
fn imported_placement_with_packaged_and_unavailable_linked_body_reports_missing_after_reopen() {
    use crate::board::{
        component_clearance::CHECK_COMPONENT_CLEARANCE,
        footprint_assets::{Asset, BodyModel, MediaType, Storage},
    };
    if !pcbcraft_geometry::HAS_STEP_KERNEL {
        return;
    }
    let short_step: Arc<[u8]> = Arc::from(
        pcbcraft_geometry::write_step("short", &[pcbcraft_geometry::Body::cuboid("short", [0, 0, 0], [1_000_000, 1_000_000, 1_000_000]).unwrap()])
            .unwrap(),
    );
    let tall_step: Arc<[u8]> = Arc::from(
        pcbcraft_geometry::write_step("tall", &[pcbcraft_geometry::Body::cuboid("tall", [0, 0, 0], [1_000_000, 1_000_000, 5_000_000]).unwrap()])
            .unwrap(),
    );
    let short_sha = format!("{:x}", Sha256::digest(&short_step));
    let tall_sha = format!("{:x}", Sha256::digest(&tall_step));
    let short_path = asset(&short_step);
    let tall_path = format!("parts/{tall_sha}.step");

    let parts = [Part { id: "bound-b", model: bound("short-cube") }];
    let mut session = board(&parts, &[("short-cube", &short_step, "allowed")], library(&[short_step.as_ref()]), Arc::default());
    try_set(&mut session, json!({"default":"embed"})).unwrap();

    // Place a second footprint without a library model binding to host imported STEP bodies.
    apply(&mut session, crate::PLACE_RESISTOR, json!({"x_nm": 10_000_000, "y_nm": 0}));
    let symbol = session.project().unwrap().symbols().last().unwrap().id();
    apply(
        &mut session,
        crate::PLACE_FOOTPRINT,
        json!({"symbol": symbol, "definition": "resistor-0402", "mapping": {"1": "1", "2": "2"}, "x_nm": 10_000_000, "y_nm": 0}),
    );

    // Attach one packaged short body, one linked tall body, and one hidden unavailable body to the second footprint.
    let mut candidate = session.project().unwrap().clone();
    Arc::make_mut(&mut candidate.asset_payloads).insert(short_path.clone(), Arc::clone(&short_step));
    Arc::make_mut(&mut candidate.linked_steps).insert(tall_sha.clone(), Arc::clone(&tall_step));
    let fp_key = candidate.board.footprints()[1].key().unwrap();
    let mut fp_def = (**candidate.board.definitions.get(&fp_key).unwrap()).clone();
    fp_def.format = crate::board::definition::CURRENT_FORMAT.into();
    fp_def.assets = vec![
        Asset { id: "short-pkg".into(), sha256: short_sha, media_type: MediaType::Step, storage: Storage::Packaged, path: short_path.clone() },
        Asset { id: "tall-link".into(), sha256: tall_sha, media_type: MediaType::Step, storage: Storage::LibraryRelative, path: tall_path },
    ];
    fp_def.imported_body_models = vec![
        BodyModel {
            asset: Some("short-pkg".into()),
            source_path: Some("parts/short.step".into()),
            offset: None,
            rotation_mdeg: None,
            scale_ppm: None,
            opacity_ppm: None,
            visible: Some(true),
        },
        BodyModel {
            asset: Some("tall-link".into()),
            source_path: Some("parts/tall.step".into()),
            offset: None,
            rotation_mdeg: None,
            scale_ppm: None,
            opacity_ppm: None,
            visible: Some(true),
        },
        BodyModel {
            asset: None,
            source_path: Some("parts/hidden.step".into()),
            offset: None,
            rotation_mdeg: None,
            scale_ppm: None,
            opacity_ppm: None,
            visible: Some(false),
        },
    ];
    Arc::make_mut(&mut candidate.board).definitions.insert(fp_key, Arc::new(fp_def));
    session.change(candidate).unwrap();

    let params = json!({"min_clearance_nm": 500_000, "max_height_nm": 2_000_000});

    // While linked_steps carries the tall linked body, the imported placement exceeds the 2 mm height limit and clears bound-b.
    let before_reopen = session.execute(CHECK_COMPONENT_CLEARANCE, &params).unwrap();
    let before_cc = &before_reopen["component_clearance"];
    assert_eq!(before_cc["findings"][0]["outcome"], "approximate_clear", "{before_cc}");
    assert_eq!(before_cc["height_checks"][0]["outcome"], "within_limit", "{before_cc}");
    assert_eq!(before_cc["height_checks"][1]["outcome"], "exceeds_limit", "{before_cc}");
    assert_eq!(before_cc["height_checks"][1]["height_nm"], 5_000_000, "{before_cc}");

    // Save and reopen: packaged asset persists, linked STEP is unavailable in the reopened session.
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    session.open_snapshot(decode_documents(&saved).unwrap());
    assert!(session.project().unwrap().asset_payload(&short_path).is_some(), "packaged imported body must survive reopen");

    let after_reopen = session.execute(CHECK_COMPONENT_CLEARANCE, &params).unwrap();
    let after_cc = &after_reopen["component_clearance"];
    assert_eq!(after_cc["checked_pairs"], 1, "{after_cc}");
    assert_eq!(after_cc["findings"][0]["outcome"], "missing", "{after_cc}");
    assert_eq!(after_cc["counts"]["missing"], 1, "{after_cc}");
    assert!(after_cc["counts"].get("approximate_clear").is_none(), "{after_cc}");
    assert!(after_cc["counts"].get("verified_clear").is_none(), "{after_cc}");
    assert_eq!(after_cc["height_checks"][0]["outcome"], "within_limit", "{after_cc}");
    assert_eq!(after_cc["height_checks"][1]["outcome"], "missing", "{after_cc}");
}

/// A board with a single bound STEP placement colliding with a STEP enclosure reports both
/// board-vs-enclosure and component-vs-enclosure findings (`checked_pairs == 2`) through the
/// read-only reference evaluation path.
#[test]
fn single_bound_step_placement_colliding_with_enclosure_reports_reference_violation() {
    use crate::board::component_clearance::{
        ComponentClearanceRule, ComponentGeometry, ComponentScope, PairOutcome, PairOutcomeKind, ReferenceIdentity, ReferenceSubjectIdentity,
        VerticalMode,
    };
    if !pcbcraft_geometry::HAS_STEP_KERNEL {
        return;
    }
    let tall_step =
        pcbcraft_geometry::write_step("u1", &[pcbcraft_geometry::Body::cuboid("u1", [0, 0, 0], [1_000_000, 1_000_000, 2_000_000]).unwrap()]).unwrap();
    let enclosure_step = pcbcraft_geometry::write_step(
        "enclosure",
        &[pcbcraft_geometry::Body::cuboid("enclosure", [-2_000_000, -2_000_000, 1_500_000], [6_000_000, 6_000_000, 1_000_000]).unwrap()],
    )
    .unwrap();
    let enclosure_bodies = pcbcraft_geometry::read_step(&enclosure_step).unwrap().placed_bodies().unwrap();
    let board_body = vec![pcbcraft_geometry::Body::cuboid("board", [-2_000_000, -2_000_000, -1_600_000], [6_000_000, 6_000_000, 1_600_000]).unwrap()];

    let parts = [Part { id: "u1-tall", model: bound("u1-model") }];
    let mut session = board(&parts, &[("u1-model", &tall_step, "allowed")], library(&[tall_step.as_slice()]), Arc::default());
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    apply(&mut session, crate::SET_BOARD_SETUP, json!({"setup":setup}));
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);

    let rule = ComponentClearanceRule {
        min_clearance_nm: 500_000,
        vertical: VerticalMode::Finite { vertical_gap_nm: 1_000_000 },
        max_height_nm: Some(1_500_000),
        first: ComponentScope::default(),
        second: None,
    };
    let reference = ReferenceIdentity { id: "enclosure-step-1".into(), name: Some("Enclosure Lid".into()) };

    let report = session
        .check_reference_clearance(
            None,
            rule,
            reference.clone(),
            ComponentGeometry::Bodies(&enclosure_bodies),
            ComponentGeometry::Bodies(&board_body),
        )
        .unwrap();
    let repeat = session
        .check_reference_clearance(
            None,
            rule,
            reference.clone(),
            ComponentGeometry::Bodies(&enclosure_bodies),
            ComponentGeometry::Bodies(&board_body),
        )
        .unwrap();
    assert_eq!(report, repeat, "reference clearance report must repeat deterministically");
    crate::board::component_clearance::findings::tests::validate_reference_report(&report);
    let finding = report.findings[1].finding.as_ref().unwrap();
    assert_eq!(finding.items, [fp_id.clone(), "enclosure-step-1".to_owned()]);
    assert!(finding.message.starts_with("Mesh estimate: ") && finding.message.contains("Enclosure Lid"), "{}", finding.message);
    assert_eq!(report.checked_pairs, 2);
    assert_eq!(report.counts.get(&PairOutcomeKind::VerifiedClear), None);
    assert_eq!(report.counts.get(&PairOutcomeKind::ApproximateClear), Some(&1));
    assert_eq!(report.counts.get(&PairOutcomeKind::ApproximateViolation), Some(&1));
    assert!(matches!(report.findings[0].subject, ReferenceSubjectIdentity::Board { .. }));
    assert_eq!(report.findings[0].reference, reference);
    assert!(matches!(report.findings[0].outcome, PairOutcome::ApproximateClear { vertical_gap_nm: 1_500_000, .. }));
    assert!(matches!(&report.findings[1].subject, ReferenceSubjectIdentity::Component(c) if c.footprint == fp_id));
    assert!(matches!(report.findings[1].outcome, PairOutcome::ApproximateViolation { distance_nm: 0, .. }));
}

/// Two library-linked placements referencing different libraries that share identical STEP
/// `(sha256, size_bytes)` must not alias in component clearance asset caching: in either board
/// order, the available library's placement resolves its geometry while the unavailable library's
/// placement reports `missing`, agreeing with `pcb.inspect_model_states`.
#[test]
fn component_clearance_isolates_library_assets_by_model_record_reference() {
    use crate::board::component_clearance::CHECK_COMPONENT_CLEARANCE;
    if !pcbcraft_geometry::HAS_STEP_KERNEL {
        return;
    }

    let make_source = |lib_id: &str, part_id: &str, supply_bytes: bool| -> Arc<NativeSource> {
        let mut docs = documents();
        for doc in docs.values_mut() {
            *doc = doc.replace("\"parts-demo\"", &format!("\"{lib_id}\""));
        }

        let mut part_doc: Json = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
        part_doc["id"] = json!(part_id);
        part_doc["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
        part_doc["packages"]["0603"]["model"] = json!({
            "kind": "library",
            "definition": {"library": lib_id, "id": "shared-step", "revision": 1}
        });
        docs.insert(format!("parts/{part_id}.json"), part_doc.to_string());

        let mut model_rec = record("shared-step", BOX, "allowed");
        model_rec.library = lib_id.into();
        docs.insert("models/shared-step.json".into(), model_rec.encode().unwrap());

        let source = NativeSource::load(&docs).unwrap();
        if supply_bytes {
            let expected_lib = lib_id.to_owned();
            Arc::new(source.with_model_reader(move |rec: &ModelRecord| {
                if rec.library == expected_lib && rec.geometry.sha256 == model_rec.geometry.sha256 {
                    Ok(BOX.to_vec())
                } else {
                    Err("Model is not bundled with this library.".into())
                }
            }))
        } else {
            Arc::new(source)
        }
    };

    for available_first in [true, false] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": true})).unwrap();
        session.install_library_source("src-avail", make_source("lib-avail", "part-avail", true)).unwrap();
        session.install_library_source("src-unavail", make_source("lib-unavail", "part-unavail", false)).unwrap();

        let order = if available_first {
            [("lib-avail", "part-avail"), ("lib-unavail", "part-unavail")]
        } else {
            [("lib-unavail", "part-unavail"), ("lib-avail", "part-avail")]
        };
        for (index, (lib_id, part_id)) in order.into_iter().enumerate() {
            let reference = Reference { library: lib_id.into(), id: part_id.into(), revision: 1 };
            let resolved = session.libraries.resolve_part(&reference).unwrap();
            let x_nm = 20_000_000 * index as i64;
            let params = json!({
                "library": lib_id,
                "definition": part_id,
                "definition_revision": 1,
                "package": "0603",
                "definition_digest": sources::part_digest(resolved),
                "x_nm": x_nm,
                "y_nm": 0
            });
            apply(&mut session, PLACE_PART, params);
            let component = session.project().unwrap().components.values().last().unwrap().id();
            apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component": component, "x_nm": x_nm, "y_nm": 0}));
        }

        let ms = states(&mut session);
        assert_eq!(ms.len(), 2);
        let (avail_idx, unavail_idx) = if available_first { (0, 1) } else { (1, 0) };
        assert_eq!(ms[avail_idx].1, "bound", "available_first={available_first}, states={ms:?}");
        assert_eq!(ms[unavail_idx].1, "geometry_unavailable", "available_first={available_first}, states={ms:?}");

        let reply = session.execute(CHECK_COMPONENT_CLEARANCE, &json!({"min_clearance_nm": 500_000, "max_height_nm": 100_000_000})).unwrap();
        let cc = &reply["component_clearance"];
        assert_eq!(cc["checked_pairs"], 1, "available_first={available_first}: {cc}");
        assert_eq!(cc["counts"]["missing"], 1, "available_first={available_first}: {cc}");
        assert!(cc["counts"].get("approximate_clear").is_none(), "available_first={available_first}: {cc}");
        assert!(cc["counts"].get("verified_clear").is_none(), "available_first={available_first}: {cc}");
        assert_eq!(cc["findings"][0]["outcome"], "missing", "available_first={available_first}: {cc}");

        let heights = cc["height_checks"].as_array().unwrap();
        assert_eq!(heights.len(), 2);
        assert_eq!(heights[avail_idx]["outcome"], "within_limit", "available_first={available_first}: {cc}");
        assert_eq!(heights[unavail_idx]["outcome"], "missing", "available_first={available_first}: {cc}");
    }
}
