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
    let rev = editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad: poly_pad } }).unwrap();
    let published = editor.snapshot().footprint().unwrap();
    assert_eq!(published.format, PAD_STACK_TEMPLATE_FORMAT);
    let saved = crate::board::definition::write_saved(&published).unwrap();
    let reopened = read_saved(&saved).unwrap();
    assert_eq!(reopened.format, PAD_STACK_TEMPLATE_FORMAT);

    // A footprint/10 document carrying a pad_stack_template must be refused.
    let mut wrong_format: Value = serde_json::from_slice(&saved).unwrap();
    wrong_format["format"] = json!("pcbcraft-footprint/10");
    assert!(read_saved(wrong_format.to_string().as_bytes()).is_err());

    // Unlinking all template pads drops the format back to pcbcraft-footprint/10 for the remaining polygon pad.
    let linked_ids: Vec<u64> = editor
        .snapshot()
        .objects
        .iter()
        .filter_map(|(&id, p)| matches!(p, Primitive::Pad { pad } if pad.pad_stack_template.is_some()).then_some(id))
        .collect();
    editor.execute(rev, Action::UnlinkPadStackTemplate { objects: linked_ids }).unwrap();
    let local_poly = editor.snapshot().footprint().unwrap();
    assert_eq!(local_poly.format, "pcbcraft-footprint/10");
}
