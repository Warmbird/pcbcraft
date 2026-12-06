use super::*;
use crate::{
    authoring::{Action, Item as DraftItem, Primitive, Session as AuthoringSession},
    board::definition::{PAD_STACK_TEMPLATE_FORMAT, read_saved},
    library::parts::PAD_STACK_FORMAT,
    persistence::{decode_documents, encode_documents},
};
use serde_json::{Value, json};

fn pad_stack_manifest() -> String {
    json!({
        "format": "pcbcraft-library/1",
        "id": "padstack-demo",
        "name": "Pad Stack Demo",
        "license": "MIT OR Apache-2.0"
    })
    .to_string()
}

fn c200h120_doc() -> String {
    json!({
        "format": PAD_STACK_FORMAT,
        "library": "padstack-demo",
        "id": "c200h120",
        "revision": 1,
        "name": "Circular 2.00 mm pad, 1.20 mm drill",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "IPC-7351B", "locator": "c200h120"},
        "width_nm": 2_000_000,
        "height_nm": 2_000_000,
        "shape": "circle",
        "copper": "all_copper",
        "drill_nm": 1_200_000
    })
    .to_string()
}

fn linked_footprint_doc(id: &str, name: &str, pitch_nm: i64, drill_nm: i64) -> String {
    json!({
        "format": PAD_STACK_TEMPLATE_FORMAT,
        "library": "padstack-demo",
        "id": id,
        "revision": 1,
        "name": name,
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "Pad stack demo", "locator": id},
        "pads": [
            {
                "number": "1",
                "center": {"x_nm": 0, "y_nm": 0},
                "width_nm": 2_000_000,
                "height_nm": 2_000_000,
                "rotation": 0,
                "shape": "circle",
                "copper": "all_copper",
                "drill_nm": drill_nm,
                "pad_stack_template": {"library": "padstack-demo", "id": "c200h120", "revision": 1}
            },
            {
                "number": "2",
                "center": {"x_nm": pitch_nm, "y_nm": 0},
                "width_nm": 2_000_000,
                "height_nm": 2_000_000,
                "rotation": 90,
                "shape": "circle",
                "copper": "all_copper",
                "drill_nm": drill_nm,
                "pad_stack_template": {"library": "padstack-demo", "id": "c200h120", "revision": 1}
            }
        ],
        "graphics": [
            {
                "purpose": "fabrication",
                "center": {"x_nm": pitch_nm / 2, "y_nm": 0},
                "width_nm": pitch_nm + 2_400_000,
                "height_nm": 2_400_000,
                "rotation": 0
            }
        ]
    })
    .to_string()
}

fn demo_library_documents() -> Value {
    json!({
        "library.json": pad_stack_manifest(),
        "pad-stacks/c200h120-r1.json": c200h120_doc(),
        "footprints/header-1x02-r1.json": linked_footprint_doc("header-1x02", "Header 1x02", 2_540_000, 1_200_000),
        "footprints/terminal-1x02-r1.json": linked_footprint_doc("terminal-1x02", "Terminal 1x02", 5_000_000, 1_200_000)
    })
}

fn new_project_with_two_resistors() -> Session {
    let mut session = Session::default();
    let rev = session.apply("project.new", &json!({"name": "PadStackDemo", "create_board": true})).unwrap();
    let rev = session.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 10_000_000, "y_nm": 0, "expected_revision": rev})).unwrap();
    session
}

#[test]
fn two_footprints_resolve_to_same_pinned_c200h120_template_revision() {
    let mut session = new_project_with_two_resistors();
    let sources = session.execute(LOAD, &json!({"source": "padstack-demo", "documents": demo_library_documents()})).unwrap();
    let entry = sources.as_array().unwrap().iter().find(|s| s["source"] == "padstack-demo").unwrap();
    assert_eq!(entry["problems"], json!([]));
    assert_eq!(entry["pad_stacks"], json!(1));
    assert_eq!(entry["footprints"], json!(2));

    let hits = session.execute(SEARCH, &json!({"query": "c200h120", "kind": "pad_stack"})).unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["key"]["id"], "c200h120");
    assert_eq!(hits[0]["key"]["revision"], 1);

    let resolved =
        session.execute(RESOLVE_PAD_STACK, &json!({"library": "padstack-demo", "definition": "c200h120", "definition_revision": 1})).unwrap();
    assert_eq!(resolved["pad_stack"]["id"], "c200h120");
    assert_eq!(resolved["pad_stack"]["revision"], 1);
    let refs = resolved["referencing_footprints"].as_array().unwrap();
    assert_eq!(refs.len(), 2);
    let ref_ids: BTreeSet<_> = refs.iter().map(|k| k["id"].as_str().unwrap()).collect();
    assert_eq!(ref_ids, BTreeSet::from(["header-1x02", "terminal-1x02"]));

    // Assign each footprint to a distinct component and verify both pin the exact same c200h120 revision.
    let components: Vec<_> = session.snapshot().unwrap().components().map(|c| format!("component-{}", c.ordinal)).collect();
    assert_eq!(components.len(), 2);
    let rev = session.revision();
    let rev = session
        .apply(
            crate::board::assignment::ASSIGN_FOOTPRINT,
            &json!({
                "component": components[0],
                "library": "padstack-demo",
                "definition": "header-1x02",
                "definition_revision": 1,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": rev
            }),
        )
        .unwrap();
    session
        .apply(
            crate::board::assignment::ASSIGN_FOOTPRINT,
            &json!({
                "component": components[1],
                "library": "padstack-demo",
                "definition": "terminal-1x02",
                "definition_revision": 1,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": rev
            }),
        )
        .unwrap();

    let snapshot = session.snapshot().unwrap();
    let docs = encode_documents(snapshot.clone()).unwrap();
    let pad_stack_files: Vec<_> = docs.keys().filter(|path| path.starts_with("library/pad-stacks/")).collect();
    assert_eq!(pad_stack_files, vec!["library/pad-stacks/padstack-demo/c200h120.r1.json"]);

    // Remove the external library source and reopen offline: both footprints must still resolve
    // to the same pinned c200h120 revision.
    session.execute(REMOVE, &json!({"source": "padstack-demo"})).unwrap();
    let reopened = decode_documents(&docs).unwrap();
    let mut offline = Session::default();
    offline.open_snapshot(reopened);

    let inv = inventory::Inventory::from_project(offline.project().unwrap()).unwrap();
    let ps_key = Key { library: "padstack-demo".into(), kind: Kind::PadStack, id: "c200h120".into(), revision: 1 };
    let ps_entry = inv.entries().find(|entry| entry.item.key == ps_key).expect("pinned c200h120 in inventory");
    assert_eq!(ps_entry.used_by.len(), 2);

    let where_used = offline
        .execute(WHERE_USED, &json!({"library": "padstack-demo", "kind": "pad_stack", "definition": "c200h120", "definition_revision": 1}))
        .unwrap();
    assert_eq!(where_used["instances"].as_array().unwrap().len(), 2);
}

#[test]
fn every_library_source_command_is_discoverable() {
    for expected in &COMMANDS {
        let found = crate::command(expected.id).unwrap_or_else(|| panic!("missing command {}", expected.id));
        assert_eq!(found.id, expected.id);
    }
    assert!(crate::command(crate::library::check::CHECK).is_some());
    assert!(crate::command(RESOLVE_PAD_STACK).is_some());
    let search = crate::command(SEARCH).expect("library.search registered");
    let kind_param = search.params.iter().find(|param| param.name == "kind").expect("kind param");
    assert!(kind_param.summary.contains("pad_stack"));
}

#[test]
fn board_override_refuses_retarget_and_reopen_checks_the_same_pin() {
    use crate::board::{padstack::SET_PAD_PROPERTIES, track::tests::view};
    let mut session = new_project_with_two_resistors();
    session.execute(LOAD, &json!({"source": "padstack-demo", "documents": demo_library_documents()})).unwrap();
    let component = session.project().unwrap().components().next().unwrap().id();
    for (command, mut args) in [
        (crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2})),
        (
            crate::ASSIGN_FOOTPRINT,
            json!({"component": component, "library": "padstack-demo", "definition": "header-1x02", "definition_revision": 1, "mapping": {"1": "1", "2": "2"}}),
        ),
        (crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component": component, "x_nm": 10_000_000, "y_nm": 10_000_000})),
    ] {
        args["expected_revision"] = json!(session.revision());
        session.apply(command, &args).unwrap();
    }
    let id = view(&session).footprints().next().unwrap().id;
    let default = view(&session).pad_properties(&id, "1").unwrap().default.clone();
    let before = session.snapshot().unwrap();
    let history = (session.revision(), session.undo.len(), session.redo.len());
    let change = |s: &mut Session, properties: Value| {
        s.apply(SET_PAD_PROPERTIES, &json!({"footprint": id, "pad": "1", "properties": properties, "expected_revision": s.revision()}))
    };

    // Retargeting to an unpinned revision (r2) with changed drill must fail cleanly without touching state or Undo.
    let mut forged_retarget = default.clone();
    forged_retarget.pad_stack_template.as_mut().unwrap().revision = 2;
    forged_retarget.drill_nm = Some(1_300_000);
    assert!(change(&mut session, json!(forged_retarget)).unwrap_err().to_string().contains("make local"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(history, (session.revision(), session.undo.len(), session.redo.len()));

    // Retargeting to r2 even with unchanged geometry must also fail without touching state or Undo.
    let mut same_geom_retarget = default.clone();
    same_geom_retarget.pad_stack_template.as_mut().unwrap().revision = 2;
    assert!(change(&mut session, json!(same_geom_retarget)).unwrap_err().to_string().contains("make local"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(history, (session.revision(), session.undo.len(), session.redo.len()));

    // Explicit make-local (clearing pad_stack_template) succeeds and reopens cleanly.
    let mut local_pad = forged_retarget.clone();
    local_pad.pad_stack_template = None;
    change(&mut session, json!(local_pad)).unwrap();
    let local = session.snapshot().unwrap();
    let mut docs = encode_documents(local.clone()).unwrap();
    decode_documents(&docs).unwrap();

    // Forging a retargeted template override on disk must be refused on reopen.
    let path = local.board_document_path().unwrap();
    let mut board: Value = serde_json::from_slice(&docs[&path]).unwrap();
    board["footprints"][0]["pad_overrides"]["1"] = json!(forged_retarget);
    docs.insert(path, serde_json::to_vec(&board).unwrap());
    assert!(decode_documents(&docs).unwrap_err().contains("invalid board override"));

    // Resetting the override via null restores the linked default.
    change(&mut session, Value::Null).unwrap();
    assert_eq!(view(&session).pad_properties(&id, "1").unwrap().effective, &default);

    // Make-local again, then reset by passing the exact default object.
    change(&mut session, json!(local_pad)).unwrap();
    change(&mut session, json!(default)).unwrap();
    assert_eq!(view(&session).pad_properties(&id, "1").unwrap().effective, &default);
}

#[test]
fn shared_template_query_and_save_count_distinct_dependencies() {
    use crate::{
        board::{Footprint, assignment::Assignment, definition::TEMPLATE_REF_VISITS},
        library::parts::ENCODE_CALLS,
        persistence::DocumentsEncoder,
        schematic::{MAX_SYMBOLS, Point},
    };
    use std::time::Instant;

    let template = Arc::new(PadStackTemplate::read(&c200h120_doc()).unwrap());
    let mut definition = read_saved(linked_footprint_doc("header", "Header", 2_540_000, 1_200_000).as_bytes()).unwrap();
    let definition_mut = Arc::make_mut(&mut definition);
    let pad = definition_mut.pads[0].clone();
    definition_mut.pads = (0..1024)
        .map(|i| {
            let mut pad = pad.clone();
            pad.number = (i + 1).to_string();
            pad.center.x_nm = (i % 32) * 2_540_000;
            pad.center.y_nm = (i / 32) * 2_540_000;
            pad
        })
        .collect();
    definition_mut.validate().unwrap();

    // Part 1: 512 valid board placements x 1,024 linked pads (524,288 placed pads) —
    // full library_where_used, Inventory::from_project, bounded Save step(32), and reopen.
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Shared stacks", "create_board": true})).unwrap();
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
    let mut project = session.snapshot().unwrap();
    let p = Arc::make_mut(&mut project);
    Arc::make_mut(&mut p.pad_stacks).insert(template.key(), template.clone());
    let first = p.allocation_high_water() + 1;
    let board = Arc::make_mut(&mut p.board);
    board.definitions.insert(definition.key(), definition.clone());
    let unconnected: Vec<String> = definition.pads.iter().map(|p| p.number.clone()).collect();
    for i in 0..512u64 {
        let mut fp = Footprint::new(first + i, 0, 0, Point { x_nm: 0, y_nm: 0 });
        fp.board_reference = Some(format!("J{}", i + 1));
        fp.library = Some(definition.library.clone());
        fp.definition = definition.id.clone();
        fp.definition_revision = definition.revision;
        fp.mapping = Some(BTreeMap::new());
        fp.unconnected_pads = unconnected.clone();
        if i == 0 {
            assert!(fp.valid());
        }
        board.append_saved(fp).unwrap();
    }
    p.numeric_id_high_water = Some(first + 511);
    session.open_snapshot(project.clone());

    let ps_key = Key { library: template.library.clone(), kind: Kind::PadStack, id: template.id.clone(), revision: 1 };
    TEMPLATE_REF_VISITS.set(0);
    let start = Instant::now();
    let report = session.library_where_used(&ps_key).unwrap();
    let query_512_us = start.elapsed().as_micros();
    assert_eq!(report.instances.len(), 512);
    assert_eq!(TEMPLATE_REF_VISITS.get(), 1024);

    TEMPLATE_REF_VISITS.set(0);
    let inv_start = Instant::now();
    let inv = inventory::Inventory::from_project(&project).unwrap();
    let inv_512_us = inv_start.elapsed().as_micros();
    assert_eq!(inv.entries().find(|e| e.item.key == ps_key).unwrap().used_by.len(), 512);
    assert_eq!(TEMPLATE_REF_VISITS.get(), 1024);

    ENCODE_CALLS.set(0);
    let mut encoder = DocumentsEncoder::new(project.clone());
    let mut longest_step_32_us = 0;
    let saved = loop {
        let start = Instant::now();
        let output = encoder.step(32).unwrap();
        longest_step_32_us = longest_step_32_us.max(start.elapsed().as_micros());
        if let Some(docs) = output {
            break docs;
        }
    };
    assert_eq!(ENCODE_CALLS.get(), 1);
    decode_documents(&saved).unwrap();

    // Part 2: Add MAX_SYMBOLS (4,096) board assignments referencing the same 1,024-pad footprint
    // (4,608 total footprint references / 4,718,592 linked pad references) and verify caching.
    let mut scaled = (*project).clone();
    let scaled_board = Arc::make_mut(&mut scaled.board);
    for i in 0..MAX_SYMBOLS as u64 {
        let component = first + 10_000 + i;
        scaled_board.assignments.insert(
            component,
            Assignment {
                component,
                library: definition.library.clone(),
                definition: definition.id.clone(),
                definition_revision: definition.revision,
                mapping: BTreeMap::new(),
                unconnected_pads: Vec::new(),
            },
        );
    }
    TEMPLATE_REF_VISITS.set(0);
    let inv_scaled_start = Instant::now();
    let inv_scaled = inventory::Inventory::from_project(&scaled).unwrap();
    let inv_scaled_us = inv_scaled_start.elapsed().as_micros();
    assert_eq!(inv_scaled.entries().find(|e| e.item.key == ps_key).unwrap().used_by.len(), 513);
    assert_eq!(TEMPLATE_REF_VISITS.get(), 1024);

    eprintln!(
        "shared_template_perf save_512x1024: visits=1024 encodes=1 where_used_us={query_512_us} inventory_us={inv_512_us} longest_save_step_32_us={longest_step_32_us} | scaled_4608x1024: visits=1024 inventory_us={inv_scaled_us}"
    );
}

#[test]
fn mismatched_or_missing_pad_stack_template_is_refused() {
    let mut session = new_project_with_two_resistors();
    let mismatch_docs = json!({
        "library.json": pad_stack_manifest(),
        "pad-stacks/c200h120-r1.json": c200h120_doc(),
        "footprints/bad-header-r1.json": linked_footprint_doc("bad-header", "Bad Header", 2_540_000, 1_300_000)
    });
    let sources = session.execute(LOAD, &json!({"source": "bad-demo", "documents": mismatch_docs})).unwrap();
    let entry = sources.as_array().unwrap().iter().find(|s| s["source"] == "bad-demo").unwrap();
    assert!(entry["problems"].as_array().unwrap().iter().any(|p| p.as_str().unwrap().contains("does not match referenced pad-stack template")));

    let comp = format!("component-{}", session.snapshot().unwrap().components().next().unwrap().ordinal);
    let rev = session.revision();
    let err = session
        .apply(
            crate::board::assignment::ASSIGN_FOOTPRINT,
            &json!({
                "component": comp,
                "library": "padstack-demo",
                "definition": "bad-header",
                "definition_revision": 1,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": rev
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("does not match referenced pad-stack template"));
}

#[test]
fn aq074_linked_pad_refuses_geometry_edit_until_unlinked_and_never_auto_relinks() {
    let fp = read_saved(linked_footprint_doc("header-1x02", "Header 1x02", 2_540_000, 1_200_000).as_bytes()).unwrap();
    let draft = DraftItem::edit_footprint(&fp).unwrap();
    let mut editor = AuthoringSession::new(draft, false).unwrap();

    // Find pad 1 object ID.
    let (pad_id, mut pad) = editor
        .snapshot()
        .objects
        .iter()
        .find_map(|(&id, p)| {
            if let Primitive::Pad { pad } = p
                && pad.number == "1"
            {
                Some((id, pad.clone()))
            } else {
                None
            }
        })
        .unwrap();
    assert!(pad.pad_stack_template.is_some());

    // Moving, rotating and renumbering a linked pad are allowed (they belong to the pad).
    pad.center.x_nm += 100_000;
    pad.rotation = 90;
    pad.number = "A1".into();
    let rev = editor.execute(editor.revision(), Action::Replace { object: pad_id, primitive: Primitive::Pad { pad: pad.clone() } }).unwrap();

    // Editing template-governed geometry while linked must be refused.
    let mut bad_edit = pad.clone();
    bad_edit.drill_nm = Some(1_300_000);
    let err = editor.execute(rev, Action::Replace { object: pad_id, primitive: Primitive::Pad { pad: bad_edit } }).unwrap_err();
    assert!(err.contains("unlink it (make local) first"), "unexpected error: {err}");

    // Retargeting a linked pad, batch-replacing with a retarget, or inserting/pasting an unvalidated link must be refused with untouched state.
    let before = editor.inspect();
    let mut retarget = pad.clone();
    retarget.pad_stack_template.as_mut().unwrap().revision = 2;
    retarget.drill_nm = Some(1_300_000);
    assert!(editor.execute(rev, Action::Replace { object: pad_id, primitive: Primitive::Pad { pad: retarget.clone() } }).is_err());
    assert!(editor.execute(rev, Action::ReplaceMany { primitives: BTreeMap::from([(pad_id, Primitive::Pad { pad: retarget.clone() })]) }).is_err());
    assert!(editor.execute(rev, Action::Insert { primitive: Primitive::Pad { pad: retarget.clone() } }).is_err());
    assert!(
        editor
            .execute(rev, Action::Paste { primitives: vec![Primitive::Pad { pad: retarget }], offset: crate::schematic::Point { x_nm: 0, y_nm: 0 } })
            .is_err()
    );
    assert_eq!(before, editor.inspect());

    // Explicit unlink ("make local") clears pad_stack_template while preserving geometry.
    let rev = editor.execute(rev, Action::UnlinkPadStackTemplate { objects: vec![pad_id] }).unwrap();
    let Primitive::Pad { pad: local_pad } = &editor.snapshot().objects[&pad_id] else { panic!("expected pad") };
    assert!(local_pad.pad_stack_template.is_none());
    assert_eq!(local_pad.drill_nm, Some(1_200_000));

    // Local geometry edits now succeed, and editing back to the exact template dimensions
    // does NOT automatically re-link.
    let mut edited = local_pad.clone();
    edited.drill_nm = Some(1_300_000);
    let rev = editor.execute(rev, Action::Replace { object: pad_id, primitive: Primitive::Pad { pad: edited.clone() } }).unwrap();
    edited.drill_nm = Some(1_200_000);
    editor.execute(rev, Action::Replace { object: pad_id, primitive: Primitive::Pad { pad: edited } }).unwrap();
    let Primitive::Pad { pad: final_pad } = &editor.snapshot().objects[&pad_id] else { panic!("expected pad") };
    assert!(final_pad.pad_stack_template.is_none(), "local pad must never auto-relink");
}

#[test]
fn non_template_projects_emit_no_pad_stack_documents() {
    let session = new_project_with_two_resistors();
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(docs.keys().all(|path| !path.starts_with("library/pad-stacks/")));
    for (path, bytes) in &docs {
        if path.starts_with("library/footprints/") {
            let text = std::str::from_utf8(bytes).unwrap();
            assert!(!text.contains(PAD_STACK_TEMPLATE_FORMAT), "{path} should not bump to {PAD_STACK_TEMPLATE_FORMAT}");
        }
    }
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
}

#[test]
fn polygon_pad_and_template_format_selection_coexist_cleanly() {
    let fp = read_saved(linked_footprint_doc("header-1x02", "Header 1x02", 2_540_000, 1_200_000).as_bytes()).unwrap();
    let draft = DraftItem::edit_footprint(&fp).unwrap();
    let mut editor = AuthoringSession::new(draft, false).unwrap();
    let poly_pad = crate::board::definition::RectPad::polygon(
        "3".into(),
        &[
            crate::schematic::Point { x_nm: 4_500_000, y_nm: -500_000 },
            crate::schematic::Point { x_nm: 5_500_000, y_nm: -500_000 },
            crate::schematic::Point { x_nm: 5_500_000, y_nm: 500_000 },
            crate::schematic::Point { x_nm: 4_500_000, y_nm: 500_000 },
        ],
    )
    .unwrap();
    let rev = editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad: Box::new(poly_pad) } }).unwrap();
    let published = editor.snapshot().footprint().unwrap();
    assert_eq!(published.format, PAD_STACK_TEMPLATE_FORMAT);
    let saved = crate::board::definition::write_saved(&published).unwrap();
    let reopened = read_saved(&saved).unwrap();
    assert_eq!(reopened.format, PAD_STACK_TEMPLATE_FORMAT);

    // A footprint/10 document carrying a pad_stack_template must be refused.
    let mut wrong_format: Value = serde_json::from_slice(&saved).unwrap();
    wrong_format["format"] = json!("pcbcraft-footprint/10");
    assert!(read_saved(wrong_format.to_string().as_bytes()).is_err());

    // Unlinking all template pads returns to the current non-template write format (pcbcraft-footprint/21).
    let linked_ids: Vec<u64> = editor
        .snapshot()
        .objects
        .iter()
        .filter_map(|(&id, p)| matches!(p, Primitive::Pad { pad } if pad.pad_stack_template.is_some()).then_some(id))
        .collect();
    editor.execute(rev, Action::UnlinkPadStackTemplate { objects: linked_ids }).unwrap();
    let local_poly = editor.snapshot().footprint().unwrap();
    assert_eq!(local_poly.format, crate::board::definition::CURRENT_FORMAT);
}

fn c200h120_doc_rev(revision: u32, drill_nm: i64) -> String {
    json!({
        "format": PAD_STACK_FORMAT,
        "library": "padstack-demo",
        "id": "c200h120",
        "revision": revision,
        "name": format!("Circular 2.00 mm pad, r{revision}"),
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "IPC-7351B", "locator": "c200h120"},
        "width_nm": 2_000_000,
        "height_nm": 2_000_000,
        "shape": "circle",
        "copper": "all_copper",
        "drill_nm": drill_nm
    })
    .to_string()
}

fn linked_footprint_doc_rev(id: &str, name: &str, revision: u32, pitch_nm: i64, drill_nm: i64, template_rev: u32) -> String {
    json!({
        "format": PAD_STACK_TEMPLATE_FORMAT,
        "library": "padstack-demo",
        "id": id,
        "revision": revision,
        "name": name,
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "Pad stack demo", "locator": id},
        "pads": [
            {
                "number": "1",
                "center": {"x_nm": 0, "y_nm": 0},
                "width_nm": 2_000_000,
                "height_nm": 2_000_000,
                "rotation": 0,
                "shape": "circle",
                "copper": "all_copper",
                "drill_nm": drill_nm,
                "pad_stack_template": {"library": "padstack-demo", "id": "c200h120", "revision": template_rev}
            },
            {
                "number": "2",
                "center": {"x_nm": pitch_nm, "y_nm": 0},
                "width_nm": 2_000_000,
                "height_nm": 2_000_000,
                "rotation": 90,
                "shape": "circle",
                "copper": "all_copper",
                "drill_nm": drill_nm,
                "pad_stack_template": {"library": "padstack-demo", "id": "c200h120", "revision": template_rev}
            }
        ],
        "graphics": [
            {
                "purpose": "fabrication",
                "center": {"x_nm": pitch_nm / 2, "y_nm": 0},
                "width_nm": pitch_nm + 2_400_000,
                "height_nm": 2_400_000,
                "rotation": 0
            }
        ]
    })
    .to_string()
}

#[test]
fn pad_stack_template_header_name_and_license_length_bounds() {
    let mut doc: Value = serde_json::from_str(&c200h120_doc()).unwrap();
    doc["name"] = json!("N".repeat(64));
    assert!(PadStackTemplate::read(&doc.to_string()).is_ok());
    doc["name"] = json!("N".repeat(65));
    assert!(PadStackTemplate::read(&doc.to_string()).is_err());
    doc["name"] = json!(" c200");
    assert!(PadStackTemplate::read(&doc.to_string()).is_err());
    doc["name"] = json!("Circular pad");

    doc["license"] = json!("L".repeat(128));
    assert!(PadStackTemplate::read(&doc.to_string()).is_ok());
    doc["license"] = json!("L".repeat(129));
    assert!(PadStackTemplate::read(&doc.to_string()).is_err());
    doc["license"] = json!("MIT ");
    assert!(PadStackTemplate::read(&doc.to_string()).is_err());
}

#[test]
fn footprint_revision_preview_and_apply_pins_and_prunes_pad_stack_templates() {
    let ps_r1 = ("padstack-demo".to_owned(), "c200h120".to_owned(), 1u32);
    let ps_r2 = ("padstack-demo".to_owned(), "c200h120".to_owned(), 2u32);

    // Part A: standalone footprint revision updating from c200h120 r1 to c200h120 r2.
    let mut session = Session::default();
    let rev = session.apply("project.new", &json!({"name": "RevUpdate", "create_board": true})).unwrap();
    let rev = session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    session.execute(LOAD, &json!({"source": "padstack-demo", "documents": demo_library_documents()})).unwrap();
    let component = session.project().unwrap().components().next().unwrap().id();
    let board = session.project().unwrap().board_target().unwrap().board;
    let rev = session
        .apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({
                "component": component,
                "library": "padstack-demo",
                "definition": "header-1x02",
                "definition_revision": 1,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": session.revision()
            }),
        )
        .unwrap();
    session.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": component, "x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    assert!(session.project().unwrap().pad_stacks.contains_key(&ps_r1));

    let target = json!({"board": board, "part_instance": component});
    let before = session.snapshot().unwrap();
    let before_history = (session.revision(), session.undo.len(), session.redo.len());

    // Missing c200h120 r2 must be refused at discovery and preview without touching project state.
    let missing_r2 = json!({
        "library.json": pad_stack_manifest(),
        "footprints/header-1x02-r2.json": linked_footprint_doc_rev("header-1x02", "Header 1x02 r2", 2, 2_540_000, 1_100_000, 2)
    });
    session.execute(LOAD, &json!({"source": "update-r2", "documents": missing_r2})).unwrap();
    let avail = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(avail["outdated_instances"], json!([]));
    assert!(session.execute(PREVIEW_FOOTPRINT_REVISION, &target).unwrap_err().to_string().contains("Unresolved"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), before_history);

    // Geometry-mismatched c200h120 r2 (1.00 mm vs footprint pad 1.10 mm) must also fail preview cleanly.
    let mismatched_r2 = json!({
        "library.json": pad_stack_manifest(),
        "pad-stacks/c200h120-r2.json": c200h120_doc_rev(2, 1_000_000),
        "footprints/header-1x02-r2.json": linked_footprint_doc_rev("header-1x02", "Header 1x02 r2", 2, 2_540_000, 1_100_000, 2)
    });
    session.execute(REMOVE, &json!({"source": "update-r2"})).unwrap();
    session.execute(LOAD, &json!({"source": "update-r2", "documents": mismatched_r2})).unwrap();
    assert!(session.execute(PREVIEW_FOOTPRINT_REVISION, &target).unwrap_err().to_string().contains("does not match referenced pad-stack template"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), before_history);

    // Conflicting c200h120 r1 against the project's pinned r1 must report Conflict and refuse preview.
    let conflicting_r1 = json!({
        "library.json": pad_stack_manifest(),
        "pad-stacks/c200h120-r1.json": c200h120_doc_rev(1, 1_000_000),
        "footprints/header-1x02-r2.json": linked_footprint_doc_rev("header-1x02", "Header 1x02 r2", 2, 2_540_000, 1_000_000, 1)
    });
    session.execute(REMOVE, &json!({"source": "update-r2"})).unwrap();
    session.execute(LOAD, &json!({"source": "update-r2", "documents": conflicting_r1})).unwrap();
    assert!(session.execute(PREVIEW_FOOTPRINT_REVISION, &target).unwrap_err().to_string().contains("Conflict"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), before_history);

    // Valid c200h120 r2 + header-1x02 r2 previews and applies cleanly, pins r2, prunes r1, saves, and undoes.
    let valid_r2 = json!({
        "library.json": pad_stack_manifest(),
        "pad-stacks/c200h120-r2.json": c200h120_doc_rev(2, 1_100_000),
        "footprints/header-1x02-r2.json": linked_footprint_doc_rev("header-1x02", "Header 1x02 r2", 2, 2_540_000, 1_100_000, 2)
    });
    session.execute(REMOVE, &json!({"source": "update-r2"})).unwrap();
    session.execute(LOAD, &json!({"source": "update-r2", "documents": valid_r2})).unwrap();
    let before_docs = encode_documents(before.clone()).unwrap();
    let preview = session.execute(PREVIEW_FOOTPRINT_REVISION, &target).unwrap();
    session
        .execute(
            crate::APPLY_FOOTPRINT_REVISION,
            &json!({
                "board": board,
                "part_instance": component,
                "expected_revision": preview["revision"],
                "acceptance": preview["acceptance"],
                "mapping": {"1": "1", "2": "2"}
            }),
        )
        .unwrap();
    let adopted = session.snapshot().unwrap();
    assert!(!adopted.pad_stacks.contains_key(&ps_r1), "retired c200h120 r1 must be pruned");
    assert!(adopted.pad_stacks.contains_key(&ps_r2), "new c200h120 r2 must be pinned");
    let adopted_docs = encode_documents(adopted).unwrap();
    let saved_ps: Vec<_> = adopted_docs.keys().filter(|p| p.starts_with("library/pad-stacks/")).collect();
    assert_eq!(saved_ps, vec!["library/pad-stacks/padstack-demo/c200h120.r2.json"]);
    decode_documents(&adopted_docs).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_docs);

    // Part B: native part revision updating its selected package from c200h120 r1 to c200h120 r2.
    let manifest = pad_stack_manifest();
    let symbol_prep =
        crate::authoring::publishing::prepare(Arc::new(DraftItem::new(crate::authoring::Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let symbol = symbol_prep.item().symbol().unwrap();
    let make_part = |rev: u32, fp_rev: u32| {
        PartDefinition::read(
            &json!({
                "format": "pcbcraft-part/1",
                "library": "padstack-demo",
                "id": "demo-res",
                "revision": rev,
                "name": "Demo Resistor",
                "license": "MIT OR Apache-2.0",
                "source": {"kind": "original", "reference": "Pad stack demo", "locator": "demo-res"},
                "symbol": {"library": "padstack-demo", "id": symbol.id, "revision": 1},
                "packages": {
                    "default": {
                        "name": "Header 1x02",
                        "footprint": {"library": "padstack-demo", "id": "header-1x02", "revision": fp_rev},
                        "mapping": {"1": ["1"], "2": ["2"]}
                    }
                }
            })
            .to_string(),
        )
        .unwrap()
        .encode()
        .unwrap()
    };
    let mut part_docs = symbol_prep.documents().clone();
    part_docs.insert("library.json".into(), manifest.clone());
    part_docs.insert("pad-stacks/c200h120-r1.json".into(), c200h120_doc_rev(1, 1_200_000));
    part_docs.insert("footprints/header-1x02-r1.json".into(), linked_footprint_doc_rev("header-1x02", "Header 1x02", 1, 2_540_000, 1_200_000, 1));
    part_docs.insert("parts/demo-res-r1.json".into(), make_part(1, 1));

    let mut part_session = Session::default();
    let rev = part_session.apply("project.new", &json!({"name": "PartRevUpdate", "create_board": true})).unwrap();
    part_session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();
    part_session.execute(LOAD, &json!({"source": "part-v1", "documents": part_docs})).unwrap();
    let part_ref = Reference { library: "padstack-demo".into(), id: "demo-res".into(), revision: 1 };
    let digest = part_digest(part_session.libraries().resolve_part(&part_ref).unwrap());
    let rev = part_session
        .apply(
            crate::part_instances::PLACE_PART,
            &json!({
                "library": "padstack-demo",
                "definition": "demo-res",
                "definition_revision": 1,
                "definition_digest": digest,
                "package": "default",
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": part_session.revision()
            }),
        )
        .unwrap();
    let part_component = part_session.project().unwrap().components().next().unwrap().id();
    let part_board = part_session.project().unwrap().board_target().unwrap().board;
    part_session
        .apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": part_component, "x_nm": 0, "y_nm": 0, "expected_revision": rev}))
        .unwrap();
    let part_target = json!({"board": part_board, "part_instance": part_component});
    let part_before = part_session.snapshot().unwrap();
    let part_before_docs = encode_documents(part_before.clone()).unwrap();
    let part_before_history = (part_session.revision(), part_session.undo.len(), part_session.redo.len());

    // Native part r2 referencing missing c200h120 r2 must refuse preview cleanly.
    let part_v2_missing = json!({
        "library.json": manifest,
        "footprints/header-1x02-r2.json": linked_footprint_doc_rev("header-1x02", "Header 1x02 r2", 2, 2_540_000, 1_100_000, 2),
        "parts/demo-res-r2.json": make_part(2, 2)
    });
    part_session.execute(LOAD, &json!({"source": "part-v2", "documents": part_v2_missing})).unwrap();
    assert!(part_session.execute(PREVIEW_FOOTPRINT_REVISION, &part_target).unwrap_err().to_string().contains("Unresolved"));
    assert!(Arc::ptr_eq(&part_before, &part_session.snapshot().unwrap()));
    assert_eq!((part_session.revision(), part_session.undo.len(), part_session.redo.len()), part_before_history);

    // Native part r2 referencing a conflicting c200h120 r1 must report Conflict at preview.
    let part_v2_conflict = json!({
        "library.json": pad_stack_manifest(),
        "pad-stacks/c200h120-r1.json": c200h120_doc_rev(1, 1_000_000),
        "footprints/header-1x02-r2.json": linked_footprint_doc_rev("header-1x02", "Header 1x02 r2", 2, 2_540_000, 1_000_000, 1),
        "parts/demo-res-r2.json": make_part(2, 2)
    });
    part_session.execute(REMOVE, &json!({"source": "part-v2"})).unwrap();
    part_session.execute(LOAD, &json!({"source": "part-v2", "documents": part_v2_conflict})).unwrap();
    assert!(part_session.execute(PREVIEW_FOOTPRINT_REVISION, &part_target).unwrap_err().to_string().contains("Conflict"));
    assert!(Arc::ptr_eq(&part_before, &part_session.snapshot().unwrap()));
    assert_eq!((part_session.revision(), part_session.undo.len(), part_session.redo.len()), part_before_history);

    // Valid native part r2 with c200h120 r2 previews, applies, pins r2, prunes r1, saves, and undoes.
    let part_v2_valid = json!({
        "library.json": pad_stack_manifest(),
        "pad-stacks/c200h120-r2.json": c200h120_doc_rev(2, 1_100_000),
        "footprints/header-1x02-r2.json": linked_footprint_doc_rev("header-1x02", "Header 1x02 r2", 2, 2_540_000, 1_100_000, 2),
        "parts/demo-res-r2.json": make_part(2, 2)
    });
    part_session.execute(REMOVE, &json!({"source": "part-v2"})).unwrap();
    part_session.execute(LOAD, &json!({"source": "part-v2", "documents": part_v2_valid})).unwrap();
    let part_preview = part_session.execute(PREVIEW_FOOTPRINT_REVISION, &part_target).unwrap();
    part_session
        .execute(
            crate::APPLY_FOOTPRINT_REVISION,
            &json!({
                "board": part_board,
                "part_instance": part_component,
                "expected_revision": part_preview["revision"],
                "acceptance": part_preview["acceptance"],
                "mapping": {"1": "1", "2": "2"}
            }),
        )
        .unwrap();
    let part_adopted = part_session.snapshot().unwrap();
    assert!(!part_adopted.pad_stacks.contains_key(&ps_r1));
    assert!(part_adopted.pad_stacks.contains_key(&ps_r2));
    let part_adopted_docs = encode_documents(part_adopted).unwrap();
    let saved_part_ps: Vec<_> = part_adopted_docs.keys().filter(|p| p.starts_with("library/pad-stacks/")).collect();
    assert_eq!(saved_part_ps, vec!["library/pad-stacks/padstack-demo/c200h120.r2.json"]);
    decode_documents(&part_adopted_docs).unwrap();
    part_session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(part_session.snapshot().unwrap()).unwrap(), part_before_docs);
}

#[test]
fn prepare_publication_validates_pad_stack_template_links() {
    let fp = read_saved(linked_footprint_doc("header-1x02", "Header 1x02", 2_540_000, 1_200_000).as_bytes()).unwrap();
    let draft = DraftItem::edit_footprint(&fp).unwrap();
    let mut session = Session::default();

    // Missing template in both destination and catalog must fail.
    let err = session
        .execute(
            PREPARE_PUBLICATION,
            &json!({
                "item": draft,
                "documents": {"library.json": pad_stack_manifest()},
                "base_revision": 1
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("Unavailable PadStack"), "unexpected error: {err}");

    // Mismatched drill (1.00 mm template vs 1.20 mm draft pad) in destination must fail.
    let err = session
        .execute(
            PREPARE_PUBLICATION,
            &json!({
                "item": draft,
                "documents": {
                    "library.json": pad_stack_manifest(),
                    "pad-stacks/c200h120-r1.json": c200h120_doc_rev(1, 1_000_000)
                },
                "base_revision": 1
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("does not match referenced pad-stack template"), "unexpected error: {err}");

    // Matching template in destination succeeds for both normal publish and copy.
    let prepared = session
        .execute(
            PREPARE_PUBLICATION,
            &json!({
                "item": draft,
                "documents": {
                    "library.json": pad_stack_manifest(),
                    "pad-stacks/c200h120-r1.json": c200h120_doc_rev(1, 1_200_000)
                },
                "base_revision": 1
            }),
        )
        .unwrap();
    let docs = prepared["documents"].as_object().unwrap();
    assert_eq!(docs.len(), 1);
    assert!(docs.values().next().unwrap().as_str().unwrap().contains(PAD_STACK_TEMPLATE_FORMAT));

    let copied = session
        .execute(
            PREPARE_PUBLICATION,
            &json!({
                "item": draft,
                "documents": {
                    "library.json": pad_stack_manifest(),
                    "pad-stacks/c200h120-r1.json": c200h120_doc_rev(1, 1_200_000)
                },
                "copy": true
            }),
        )
        .unwrap();
    assert_eq!(copied["copy"], json!(true));

    // Destination template conflicting with a different loaded catalog template at the same address must fail.
    session
        .execute(
            LOAD,
            &json!({
                "source": "catalog-conflict",
                "documents": {
                    "library.json": pad_stack_manifest(),
                    "pad-stacks/c200h120-r1.json": c200h120_doc_rev(1, 1_000_000)
                }
            }),
        )
        .unwrap();
    let err = session
        .execute(
            PREPARE_PUBLICATION,
            &json!({
                "item": draft,
                "documents": {
                    "library.json": pad_stack_manifest(),
                    "pad-stacks/c200h120-r1.json": c200h120_doc_rev(1, 1_200_000)
                },
                "base_revision": 1
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("Conflicting PadStack"), "unexpected error: {err}");

    // Matching template resolved from the loaded session catalog (absent from destination) succeeds.
    session.execute(REMOVE, &json!({"source": "catalog-conflict"})).unwrap();
    session
        .execute(
            LOAD,
            &json!({
                "source": "catalog-conflict",
                "documents": {
                    "library.json": pad_stack_manifest(),
                    "pad-stacks/c200h120-r1.json": c200h120_doc_rev(1, 1_200_000)
                }
            }),
        )
        .unwrap();
    let other_manifest = json!({
        "format": "pcbcraft-library/1",
        "id": "other-lib",
        "name": "Other Lib",
        "license": "MIT OR Apache-2.0"
    })
    .to_string();
    let cross_lib = session
        .execute(
            PREPARE_PUBLICATION,
            &json!({
                "item": draft,
                "documents": {"library.json": other_manifest},
                "copy": true
            }),
        )
        .unwrap();
    assert_eq!(cross_lib["address"]["library"], "other-lib");
}

#[test]
fn deleting_component_prunes_orphaned_pad_stack_templates_and_clipboard_prunes_capture() {
    let mut session = new_project_with_two_resistors();
    session.execute(LOAD, &json!({"source": "padstack-demo", "documents": demo_library_documents()})).unwrap();
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|s| (s.id(), format!("component-{}", s.component))).collect();
    assert_eq!(symbols.len(), 2);
    let rev = session.revision();
    session
        .apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({
                "component": symbols[0].1,
                "library": "padstack-demo",
                "definition": "header-1x02",
                "definition_revision": 1,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": rev
            }),
        )
        .unwrap();
    let ps_key = ("padstack-demo".to_owned(), "c200h120".to_owned(), 1u32);
    assert!(session.project().unwrap().pad_stacks.contains_key(&ps_key));

    // Clipboard capture of only the second (unassigned) component must NOT carry the first component's template.
    let copy_only_second = crate::selection::Selection { symbols: BTreeSet::from([symbols[1].0.clone()]), ..Default::default() };
    let fragment = crate::clipboard::Fragment::capture(session.project().unwrap(), &copy_only_second).unwrap();
    assert!(fragment.project.pad_stacks.is_empty(), "captured fragment must prune unreferenced pad_stacks");

    // Deleting the sole component referencing c200h120 r1 (1.20 mm drill) must prune project.pad_stacks in memory.
    let rev = session.revision();
    session
        .apply(
            crate::DELETE_ITEMS,
            &json!({
                "items": {"symbols": [symbols[0].0], "wires": []},
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert!(session.project().unwrap().pad_stacks.is_empty(), "project.pad_stacks must be pruned after deleting sole referencing component");

    // Replacing the library with a different 1.00 mm c200h120 r1 and assigning it to the remaining component
    // must succeed immediately without saving and reopening.
    let replacement_docs = json!({
        "library.json": pad_stack_manifest(),
        "pad-stacks/c200h120-r1.json": c200h120_doc_rev(1, 1_000_000),
        "footprints/header-1x02-r1.json": linked_footprint_doc_rev("header-1x02", "Header 1x02 1.0mm", 1, 2_540_000, 1_000_000, 1)
    });
    session.execute(REMOVE, &json!({"source": "padstack-demo"})).unwrap();
    session.execute(LOAD, &json!({"source": "padstack-demo", "documents": replacement_docs})).unwrap();
    let rev = session.revision();
    session
        .apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({
                "component": symbols[1].1,
                "library": "padstack-demo",
                "definition": "header-1x02",
                "definition_revision": 1,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert_eq!(session.project().unwrap().pad_stacks[&ps_key].drill_nm, Some(1_000_000));
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    decode_documents(&docs).unwrap();
}

#[test]
fn assign_footprint_validates_catalog_pad_stacks_when_already_pinned_and_keeps_offline_reuse() {
    let mut session = new_project_with_two_resistors();
    let components: Vec<_> = session.snapshot().unwrap().components().map(|c| format!("component-{}", c.ordinal)).collect();
    assert_eq!(components.len(), 2);
    let ps_key = ("padstack-demo".to_owned(), "c200h120".to_owned(), 1u32);

    // Pin header-1x02 r1 and c200h120 r1 (MIT OR Apache-2.0, 1.20 mm drill) onto component 1.
    let source_a = json!({
        "library.json": pad_stack_manifest(),
        "pad-stacks/c200h120-r1.json": c200h120_doc(),
        "footprints/header-1x02-r1.json": linked_footprint_doc("header-1x02", "Header 1x02", 2_540_000, 1_200_000)
    });
    session.execute(LOAD, &json!({"source": "source-a", "documents": source_a})).unwrap();
    let rev = session.revision();
    session
        .apply(
            crate::board::assignment::ASSIGN_FOOTPRINT,
            &json!({
                "component": components[0],
                "library": "padstack-demo",
                "definition": "header-1x02",
                "definition_revision": 1,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert_eq!(session.project().unwrap().pad_stacks[&ps_key].license, "MIT OR Apache-2.0");

    let before = session.snapshot().unwrap();
    let before_history = (session.revision(), session.undo.len(), session.redo.len());

    // Build a valid c200h120 r1 with identical 1.20 mm geometry but modified name/license metadata.
    let mut tampered: Value = serde_json::from_str(&c200h120_doc()).unwrap();
    tampered["name"] = json!("Tampered 2.00 mm pad, 1.20 mm drill");
    tampered["license"] = json!("GPL-3.0-only");
    let tampered_doc = tampered.to_string();
    assert!(PadStackTemplate::read(&tampered_doc).is_ok());

    let assign_terminal = |s: &mut Session| {
        s.apply(
            crate::board::assignment::ASSIGN_FOOTPRINT,
            &json!({
                "component": components[1],
                "library": "padstack-demo",
                "definition": "terminal-1x02",
                "definition_revision": 1,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": s.revision()
            }),
        )
    };

    // Case 1: Two loaded sources quarrel over c200h120 r1; assigning unpinned catalog footprint
    // terminal-1x02 r1 to component 2 must refuse the quarantined catalog template.
    let source_b = json!({
        "library.json": pad_stack_manifest(),
        "pad-stacks/c200h120-r1.json": tampered_doc,
        "footprints/terminal-1x02-r1.json": linked_footprint_doc("terminal-1x02", "Terminal 1x02", 5_000_000, 1_200_000)
    });
    session.execute(LOAD, &json!({"source": "source-b", "documents": source_b})).unwrap();
    let err = assign_terminal(&mut session).unwrap_err();
    assert!(err.to_string().contains("Conflicting PadStack"), "unexpected error: {err}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), before_history);

    // Case 2: Removing source-a leaves only source-b (no catalog quarantine, matching 1.20 mm
    // geometry, different name/license); assigning unpinned terminal-1x02 r1 must reject the
    // same-address canonical content conflict against the project's pinned c200h120 r1.
    session.execute(REMOVE, &json!({"source": "source-a"})).unwrap();
    let err = assign_terminal(&mut session).unwrap_err();
    assert!(err.to_string().contains("conflicts with the project's pinned content"), "unexpected error: {err}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), before_history);

    // Case 3: A catalog source containing only terminal-1x02 r1 (missing c200h120 r1 in catalog)
    // must be refused even though component 1 already pinned c200h120 r1.
    let dangling_source_b = json!({
        "library.json": pad_stack_manifest(),
        "footprints/terminal-1x02-r1.json": linked_footprint_doc("terminal-1x02", "Terminal 1x02", 5_000_000, 1_200_000)
    });
    session.execute(LOAD, &json!({"source": "source-b", "documents": dangling_source_b})).unwrap();
    let err = assign_terminal(&mut session).unwrap_err();
    assert!(err.to_string().contains("Unavailable PadStack"), "unexpected error: {err}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), before_history);

    // Case 4: Removing all catalog sources still permits offline reuse of the already-pinned
    // header-1x02 r1 footprint on component 2 without re-reading external libraries.
    session.execute(REMOVE, &json!({"source": "source-b"})).unwrap();
    let rev = session.revision();
    session
        .apply(
            crate::board::assignment::ASSIGN_FOOTPRINT,
            &json!({
                "component": components[1],
                "library": "padstack-demo",
                "definition": "header-1x02",
                "definition_revision": 1,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert_eq!(session.project().unwrap().pad_stacks[&ps_key].license, "MIT OR Apache-2.0");
    let offline_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    decode_documents(&offline_docs).unwrap();

    // Undo offline reuse and verify assigning unpinned terminal-1x02 r1 succeeds once the
    // catalog provides an identical c200h120 r1 matching the pinned content.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().pad_stacks[&ps_key].license, "MIT OR Apache-2.0");
    session.execute(LOAD, &json!({"source": "source-a", "documents": demo_library_documents()})).unwrap();
    assign_terminal(&mut session).unwrap();
    let final_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    decode_documents(&final_docs).unwrap();
}

#[test]
fn malformed_pad_stack_rejection_diagnostic_surfaces_on_resolve() {
    let mut bad_template: Value = serde_json::from_str(&c200h120_doc()).unwrap();
    bad_template["drill_nm"] = json!(2_500_000);
    let mut foreign_template: Value = serde_json::from_str(&c200h120_doc()).unwrap();
    foreign_template["library"] = json!("other-lib");
    foreign_template["id"] = json!("foreign-pad");
    foreign_template["drill_nm"] = json!(2_500_000);

    let documents = Documents::from([
        ("library.json".into(), pad_stack_manifest()),
        ("pad-stacks/c200h120-r1.json".into(), bad_template.to_string()),
        ("pad-stacks/foreign-r1.json".into(), foreign_template.to_string()),
        ("footprints/header-1x02-r1.json".into(), linked_footprint_doc("header-1x02", "Header 1x02", 2_540_000, 1_200_000)),
    ]);
    let source = NativeSource::load(&documents).unwrap();
    let bad_key = Key { library: "padstack-demo".into(), kind: Kind::PadStack, id: "c200h120".into(), revision: 1 };
    let rejection = source.rejection(&bad_key).expect("rejected pad-stack file diagnostic must be indexed");
    assert!(rejection.starts_with("pad-stacks/c200h120-r1.json:"), "{rejection}");
    let foreign_key = Key { library: "padstack-demo".into(), kind: Kind::PadStack, id: "foreign-pad".into(), revision: 1 };
    assert!(source.rejection(&foreign_key).is_none());

    let mut session = Session::default();
    session.execute(LOAD, &json!({"source": "padstack-demo", "documents": documents})).unwrap();

    let err =
        session.execute(RESOLVE_PAD_STACK, &json!({"library": "padstack-demo", "definition": "c200h120", "definition_revision": 1})).unwrap_err();
    let message = err.to_string();
    assert!(message.contains("Unavailable PadStack padstack-demo/c200h120 r1: pad-stacks/c200h120-r1.json:"), "{message}");

    let footprint = session.libraries().footprint("padstack-demo", "header-1x02", 1).unwrap();
    let err = session.libraries().resolve_footprint_pad_stacks(&footprint).unwrap_err();
    assert!(err.contains("Unavailable PadStack padstack-demo/c200h120 r1: pad-stacks/c200h120-r1.json:"), "{err}");
}

#[test]
fn template_footprint_supports_assembly_label_round_trip_authoring_and_publish() {
    use crate::board::{
        definition::{AssemblyLabel, CURRENT_FORMAT, write_saved},
        reference::Size,
    };
    use crate::schematic::Point;

    assert_eq!(PAD_STACK_TEMPLATE_FORMAT, "pcbcraft-footprint/22");
    let label = AssemblyLabel {
        position: Some(Point { x_nm: 300_000, y_nm: -200_000 }),
        rotation: Some(90),
        size: Some(Size { height_nm: 800_000, stroke_width_nm: 120_000 }),
    };

    // 1. Native codec round-trip with both pad_stack_template and custom assembly_label.
    let base = read_saved(linked_footprint_doc("header-1x02", "Header 1x02", 2_540_000, 1_200_000).as_bytes()).unwrap();
    let mut labelled = (*base).clone();
    labelled.assembly_label = Some(label);
    labelled.validate().unwrap();
    let bytes = write_saved(&labelled).unwrap();
    let reopened = read_saved(&bytes).unwrap();
    assert_eq!(*reopened, labelled);
    assert_eq!(write_saved(&reopened).unwrap(), bytes);
    let raw: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(raw["format"], json!(PAD_STACK_TEMPLATE_FORMAT));
    assert_eq!(raw["assembly_label"]["rotation"], json!(90));

    // Legacy opposite_copper is rejected on format 22 even on a non-template pad (matching format 21).
    let mut with_legacy_opposite = raw.clone();
    with_legacy_opposite["pads"][1].as_object_mut().unwrap().remove("pad_stack_template");
    with_legacy_opposite["pads"][1]["opposite_copper"] = json!({
        "width_nm": 2_200_000,
        "height_nm": 2_200_000,
        "rotation": 0,
        "shape": "circle"
    });
    assert_eq!(read_saved(with_legacy_opposite.to_string().as_bytes()).unwrap_err(), "footprint format does not match its authored pad stack");

    // Format 21 rejects pad_stack_template, format 22 requires at least one template pad, and format 19 is unsupported.
    let mut as_v21 = raw.clone();
    as_v21["format"] = json!(CURRENT_FORMAT);
    assert_eq!(read_saved(as_v21.to_string().as_bytes()).unwrap_err(), "footprint format does not match its pad-stack template references");
    let mut no_template = raw.clone();
    for pad in no_template["pads"].as_array_mut().unwrap() {
        pad.as_object_mut().unwrap().remove("pad_stack_template");
    }
    assert_eq!(read_saved(no_template.to_string().as_bytes()).unwrap_err(), "footprint format does not match its pad-stack template references");
    let mut retired_v19 = raw;
    retired_v19["format"] = json!("pcbcraft-footprint/19");
    assert_eq!(read_saved(retired_v19.to_string().as_bytes()).unwrap_err(), "unsupported footprint format pcbcraft-footprint/19");

    // 2. Authoring Session Action::Metadata sets assembly_label on a template-linked footprint and publishes cleanly.
    let draft = DraftItem::edit_footprint(&base).unwrap();
    let mut editor = AuthoringSession::new(draft, false).unwrap();
    let rev = editor
        .execute(
            editor.revision(),
            Action::Metadata {
                name: base.name.clone(),
                license: base.license.clone(),
                source: base.source.reference.clone(),
                reference_prefix: String::new(),
                default_value: String::new(),
                symbol_settings: None,
                footprint_reference: None,
                assembly_label: Some(Box::new(Some(label))),
            },
        )
        .unwrap();
    let edited_fp = editor.snapshot().footprint().unwrap();
    assert_eq!(edited_fp.format, PAD_STACK_TEMPLATE_FORMAT);
    assert_eq!(edited_fp.assembly_label, Some(label));
    let exported = editor.snapshot().export_native().unwrap();
    assert_eq!(exported["format"], json!(PAD_STACK_TEMPLATE_FORMAT));
    assert_eq!(exported["assembly_label"]["rotation"], json!(90));

    let mut session = Session::default();
    let prepared = session
        .execute(
            PREPARE_PUBLICATION,
            &json!({
                "item": editor.snapshot(),
                "documents": {
                    "library.json": pad_stack_manifest(),
                    "pad-stacks/c200h120-r1.json": c200h120_doc_rev(1, 1_200_000)
                },
                "base_revision": 1
            }),
        )
        .unwrap();
    let published_text = prepared["documents"].as_object().unwrap().values().next().unwrap().as_str().unwrap();
    let published = read_saved(published_text.as_bytes()).unwrap();
    assert_eq!(published.format, PAD_STACK_TEMPLATE_FORMAT);
    assert_eq!(published.assembly_label, Some(label));
    assert_eq!(published.pad_stack_template_refs().len(), 1);

    // Unlinking all template pads while keeping custom assembly_label returns to format 21.
    let linked_ids: Vec<u64> = editor
        .snapshot()
        .objects
        .iter()
        .filter_map(|(&id, p)| matches!(p, Primitive::Pad { pad } if pad.pad_stack_template.is_some()).then_some(id))
        .collect();
    editor.execute(rev, Action::UnlinkPadStackTemplate { objects: linked_ids }).unwrap();
    let unlinked = editor.snapshot().footprint().unwrap();
    assert_eq!(unlinked.format, CURRENT_FORMAT);
    assert_eq!(unlinked.assembly_label, Some(label));

    // Resetting assembly_label on a template-linked footprint keeps format 22 and omits assembly_label.
    let draft2 = DraftItem::edit_footprint(&published).unwrap();
    let mut editor2 = AuthoringSession::new(draft2, false).unwrap();
    editor2
        .execute(
            editor2.revision(),
            Action::Metadata {
                name: published.name.clone(),
                license: published.license.clone(),
                source: published.source.reference.clone(),
                reference_prefix: String::new(),
                default_value: String::new(),
                symbol_settings: None,
                footprint_reference: None,
                assembly_label: Some(Box::new(None)),
            },
        )
        .unwrap();
    let reset = editor2.snapshot().footprint().unwrap();
    assert_eq!(reset.format, PAD_STACK_TEMPLATE_FORMAT);
    assert_eq!(reset.assembly_label, None);
}
