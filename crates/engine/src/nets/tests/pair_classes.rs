use super::*;
use crate::net_classes::{
    self, PairDimensions, REMOVE_PAIR_CLASS, RESOLVE_PAIR_CLASS, SET_PAIR_CLASS,
    pair_classes::{PairResolutionContext, resolve_dimensions},
};

/// Layer-specific pair-class overrides beat the class default on that copper layer, round-trip
/// losslessly, and reject differently-cased duplicate copper-layer UUID keys without mutating state.
#[test]
fn pair_layer_override_wins() {
    let (mut s, pair) = fixture(true);
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    let layers: Vec<_> = s.project().unwrap().board_setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
    let class = Uuid::from_u128(1);
    apply(
        &mut s,
        SET_PAIR_CLASS,
        json!({"class":class,"name":"Lane","priority":1,"pairs":[pair],"gap_nm":250000,
        "layers":{(layers[2].to_string()):{"gap_nm":300000}}}),
    );
    for (layer, value, source) in [(layers[0], 250000, "class/default"), (layers[2], 300000, "class/layer")] {
        let result = resolve(&mut s, pair, json!({"layer":layer}));
        assert_eq!(result["gap_nm"]["value_nm"], value);
        assert_eq!(result["gap_nm"]["source"], source);
        assert_eq!(result["gap_nm"]["conflict"], false);
    }
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
    let rev = s.revision();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let layer = Uuid::from_u128(0xabc);
    let mut duplicate_map = serde_json::Map::new();
    duplicate_map.insert(layer.to_string().to_lowercase(), json!({"gap_nm": 150000}));
    duplicate_map.insert(layer.to_string().to_uppercase(), json!({"gap_nm": 180000}));
    let duplicate_layers = json!({
        "class": Uuid::from_u128(2),
        "name": "Duplicate layers",
        "priority": 0,
        "pairs": [pair],
        "expected_revision": rev,
        "layers": Value::Object(duplicate_map)
    });
    let err = s.apply(SET_PAIR_CLASS, &duplicate_layers).unwrap_err();
    assert!(err.to_string().contains("distinct non-nil copper layer IDs"), "{err}");
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Decode raw member names without letting a JSON value map normalize duplicate stored rows.
#[test]
fn stored_pair_class_layers_refuse_ambiguous_rows() {
    let (mut session, pair) = fixture(true);
    let layer = Uuid::from_u128(0xabc);
    apply(&mut session, SET_PAIR_CLASS, json!({"class":Uuid::from_u128(1),"name":"Lane","priority":0,"pairs":[pair]}));
    let mut docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    entry["net_classes"]["pair_classes"][0]["layers"] = json!("ROWS");
    let template = entry.to_string();
    let rows = |count: u128| (1..=count).map(|i| format!(r#""{}":{{}}"#, Uuid::from_u128(i))).collect::<Vec<_>>().join(",");
    let encode = |members: &str| template.replace(r#""ROWS""#, &format!("{{{members}}}")).into_bytes();
    docs.insert(ENTRY_POINT.into(), encode(&rows(64)));
    assert_eq!(decode_documents(&docs).unwrap().net_classes().pair_classes[0].layers.len(), 64);
    for bad in [
        String::new(),
        format!(r#""{layer}":{{}},"{layer}":{{"width_nm":1}}"#),
        format!(r#""{layer}":{{}},"{}":{{}}"#, layer.to_string().to_uppercase()),
        format!(r#""{}":{{}}"#, layer.simple()),
        format!(r#""{}":{{}}"#, Uuid::nil()),
        format!(r#""{layer}":{{"gap_nm":null}}"#),
        format!(r#""{layer}":{{"gap_nm":1.0}}"#),
        rows(65),
    ] {
        docs.insert(ENTRY_POINT.into(), encode(&bad));
        assert!(decode_documents(&docs).is_err(), "accepted {bad}");
    }
    let class = entry["net_classes"]["pair_classes"][0].as_object_mut().unwrap();
    class.remove("layers");
    class.insert("gap_nm".into(), Value::Null);
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    assert!(decode_documents(&docs).is_err());
}

/// Native `/86` pair-class definitions and layer dimension rows must be keyed JSON objects,
/// never positional arrays, while preserving original-stream duplicate detection, keyed sparse
/// rows, and deterministic save/reopen round trips.
#[test]
fn stored_pair_classes_require_keyed_objects_and_preserve_stream_checks() {
    let (mut session, pair) = fixture(true);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let layers: Vec<_> = session.project().unwrap().board_setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
    let (l0, l1) = (layers[0], layers[1]);
    let class = Uuid::from_u128(1);
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({
            "class": class,
            "name": "Lane",
            "priority": 2,
            "gap_nm": 220_000,
            "layers": {
                (l0.to_string()): {"gap_nm": 180_000},
                (l1.to_string()): {
                    "gap_nm": 250_000,
                    "width_nm": 180_000,
                    "neck_gap_nm": 200_000,
                    "neck_width_nm": 150_000,
                    "neck_max_length_nm": 500_000
                }
            },
            "pairs": [pair]
        }),
    );

    // Valid controls: keyed sparse row, keyed full row, empty keyed row, and exact round trip.
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    assert_eq!(entry["format"], "pcbcraft-project/86");
    assert_eq!(entry["net_classes"]["format"], "pcbcraft-net-classes/5");
    let decoded = decode_documents(&docs).unwrap();
    let stored = &decoded.net_classes().pair_classes[0];
    assert_eq!(stored.layers[&l0], PairDimensions { gap_nm: Some(180_000), ..Default::default() });
    assert_eq!(
        stored.layers[&l1],
        PairDimensions {
            gap_nm: Some(250_000),
            width_nm: Some(180_000),
            neck_gap_nm: Some(200_000),
            neck_width_nm: Some(150_000),
            neck_max_length_nm: Some(500_000),
        }
    );
    assert_eq!(encode_documents(decoded).unwrap(), docs);

    let mut sparse_docs = docs.clone();
    let mut sparse_entry = entry.clone();
    sparse_entry["net_classes"]["pair_classes"][0]["layers"][l0.to_string()] = json!({});
    sparse_docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&sparse_entry).unwrap());
    assert_eq!(decode_documents(&sparse_docs).unwrap().net_classes().pair_classes[0].layers[&l0], PairDimensions::default());

    // Negative controls: positional layer dimensions and ambiguous or unknown fields must fail.
    let mut row_template_entry = entry.clone();
    row_template_entry["net_classes"]["pair_classes"][0]["layers"][l1.to_string()] = json!("ROW_TOKEN");
    let row_template = row_template_entry.to_string();
    for bad_row in
        ["[250000,180000,200000,150000,500000]", "[180000]", "[]", r#"{"gap_nm":180000,"gap_nm":250000}"#, r#"{"gap_nm":180000,"extra":1}"#]
    {
        let mut bad_docs = docs.clone();
        bad_docs.insert(ENTRY_POINT.into(), row_template.replace(r#""ROW_TOKEN""#, bad_row).into_bytes());
        assert!(decode_documents(&bad_docs).is_err(), "accepted layer row {bad_row}");
    }
    assert!(serde_json::from_str::<PairDimensions>("[250000,180000,200000,150000,500000]").is_err());

    let mut class_template_entry = entry.clone();
    class_template_entry["net_classes"]["pair_classes"] = json!(["CLASS_TOKEN"]);
    let class_template = class_template_entry.to_string();
    let duplicate_class_gap =
        format!(r#"{{"id":"{class}","revision":1,"name":"Lane","priority":2,"gap_nm":220000,"gap_nm":250000,"pairs":["{pair}"]}}"#);
    let duplicate_class_pairs =
        format!(r#"{{"id":"{class}","revision":1,"name":"Lane","priority":2,"gap_nm":220000,"pairs":["{pair}"],"pairs":[]}}"#);
    let duplicate_class_layers = format!(
        r#"{{"id":"{class}","revision":1,"name":"Lane","priority":2,"layers":{{"{l0}":{{"gap_nm":180000}},"{l0}":{{"gap_nm":250000}}}},"pairs":["{pair}"]}}"#
    );
    let unknown_class_field = format!(r#"{{"id":"{class}","revision":1,"name":"Lane","priority":2,"extra":1,"pairs":["{pair}"]}}"#);
    for bad_class in [duplicate_class_gap, duplicate_class_pairs, duplicate_class_layers, unknown_class_field] {
        let mut bad_docs = docs.clone();
        bad_docs.insert(ENTRY_POINT.into(), class_template.replace(r#""CLASS_TOKEN""#, &bad_class).into_bytes());
        assert!(decode_documents(&bad_docs).is_err(), "accepted class record {bad_class}");
    }
}

#[test]
fn stored_pair_class_rejects_equivalent_positional_record() {
    let (mut session, pair) = fixture(true);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    apply(&mut session, net_classes::CREATE, json!({"name":"Signals","rules":{"clearance_nm":120000}}));
    let net_class = session.project().unwrap().net_classes().definitions[0].id;
    let layers: Vec<_> = session.project().unwrap().board_setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
    assert_eq!(layers.len(), 2);
    for layer in layers {
        apply(
            &mut session,
            SET_PAIR_CLASS,
            json!({
                "class": Uuid::from_u128(1), "name": "Lane", "priority": 2, "net_class": net_class,
                "gap_nm": 250_000, "width_nm": 180_000, "neck_gap_nm": 150_000,
                "neck_width_nm": 120_000, "neck_max_length_nm": 500_000,
                "layers": {(layer.to_string()): {"gap_nm": 220_000}},
                "max_uncoupled_nm": 800_000, "max_skew_nm": 100_000, "pairs": [pair]
            }),
        );
        let mut docs = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/86");
        let keyed = &mut entry["net_classes"]["pair_classes"][0];
        let direct: net_classes::PairClass = serde_json::from_value(keyed.clone()).unwrap();
        let reopened = decode_documents(&docs).unwrap();
        assert_eq!(direct, reopened.net_classes().pair_classes[0]);
        assert_eq!(encode_documents(reopened).unwrap(), docs);

        // The old derived sequence visitor read all fields in declaration order, including
        // present optionals and a nonempty layer map. Only the outer record shape changes.
        let fields = [
            "id",
            "revision",
            "name",
            "priority",
            "net_class",
            "gap_nm",
            "width_nm",
            "neck_gap_nm",
            "neck_width_nm",
            "neck_max_length_nm",
            "layers",
            "max_uncoupled_nm",
            "max_skew_nm",
            "pairs",
        ];
        assert_eq!(keyed.as_object().unwrap().len(), fields.len());
        let positional = fields.map(|field| keyed[field].clone());
        assert!(positional.iter().all(|value| !value.is_null()));
        *keyed = Value::Array(positional.into());
        assert!(serde_json::from_value::<net_classes::PairClass>(keyed.clone()).is_err());
        docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        assert!(decode_documents(&docs).is_err());
    }
}

/// A catalog-only change preserves a proven multi-sheet project's electrical inputs and never
/// enters full change preparation (the path that invalidates caches and reconciles both graphs).
#[test]
fn pair_class_edit_preserves_multisheet_connectivity() {
    let (mut session, pair) = fixture(true);
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Other"}));
    let sheet = session.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut session, crate::net_labels::ADD, json!({"sheet":sheet.id(),"name":"CLK","style":"global","x_nm":0,"y_nm":0}));
    let class = Uuid::from_u128(1);
    let draft = |name| json!({"class":class,"name":name,"priority":0,"pairs":[pair]});
    apply(&mut session, SET_PAIR_CLASS, draft("First"));
    let before = session.snapshot().unwrap();
    assert!(before.layout.is_some() && before.has_sheet_occurrences() && before.requires_project_graph());
    encode_documents(before.clone()).unwrap();
    before.net_registry.require_records_proof(&before).unwrap();
    crate::pin_functions::FULL_PREPARATIONS.set(0);
    for (command, mut params) in [(SET_PAIR_CLASS, draft("Second")), (REMOVE_PAIR_CLASS, json!({"class":class}))] {
        params["expected_revision"] = json!(session.revision());
        params["dry_run"] = json!(true);
        session.execute(command, &params).unwrap();
        params["dry_run"] = json!(false);
        session.apply(command, &params).unwrap();
        let after = session.snapshot().unwrap();
        assert!(Arc::ptr_eq(&before.sheets, &after.sheets));
        assert!(Arc::ptr_eq(&before.named_graph, &after.named_graph));
        after.net_registry.require_records_proof(&after).unwrap();
    }
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), 0);
}

/// Command dimensions follow JSON Schema's mathematical integers, while missing or technical
/// layer targets cannot acquire a rule. Both failures preserve the exact captured history.
#[test]
fn pair_layer_authoring_matches_query_integer_and_target_semantics() {
    use crate::CommandError;
    let (mut session, pair) = fixture(true);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    let setup = session.project().unwrap().board_setup().unwrap();
    let copper = setup.copper_stack().next().unwrap().layer;
    let technical = setup.layers().iter().find(|l| l.purpose != crate::board::setup::LayerPurpose::Copper).unwrap().id;
    let class = Uuid::from_u128(1);
    let draft = |layer: Uuid, gap: Value, rev: u64| json!({"class":class,"name":"Signal","priority":0,"pairs":[pair],"expected_revision":rev,"layers":{(layer.to_string()):{"gap_nm":gap}}});
    let mut valid = draft(copper, json!(250001.0), session.revision());
    valid["priority"] = json!(3.0);
    valid["width_nm"] = json!(180000.0);
    valid["dry_run"] = json!(true);
    let preview = session.execute(SET_PAIR_CLASS, &valid).unwrap();
    assert_eq!(preview["pair_class_change"]["after"]["layers"][copper.to_string()]["gap_nm"].as_i64(), Some(250001));
    valid["dry_run"] = json!(false);
    session.apply(SET_PAIR_CLASS, &valid).unwrap();
    let rules = resolve(&mut session, pair, json!({"layer":copper,"from_endpoint_nm":0.0}));
    assert_eq!(rules["gap_nm"]["value_nm"], 250001);
    assert_eq!(rules["width_nm"]["value_nm"], 180000);
    assert_eq!(rules["classes"][0]["priority"], 3);
    assert_eq!(resolve(&mut session, pair, json!({"pair_override":{"gap_nm":250002.0}}))["gap_nm"]["value_nm"], 250002);
    let rev = session.revision();
    let source = session.snapshot().unwrap();
    let history = [session.undo.len(), session.redo.len()];
    for (layer, gap) in [(copper, json!(1.25)), (copper, Value::Null), (technical, json!(1)), (Uuid::from_u128(123), json!(1))] {
        let mut args = draft(layer, gap.clone(), rev);
        assert!(matches!(session.apply(SET_PAIR_CLASS, &args), Err(CommandError::InvalidParams(_))));
        args["dry_run"] = json!(true);
        assert!(matches!(session.execute(SET_PAIR_CLASS, &args), Err(CommandError::InvalidParams(_))));
        assert!(matches!(
            session.execute(RESOLVE_PAIR_CLASS, &json!({"pair":pair,"expected_revision":rev,"layer":layer,"pair_override":{"gap_nm":gap}})),
            Err(CommandError::InvalidParams(_))
        ));
    }
    assert!(Arc::ptr_eq(&source, &session.snapshot().unwrap()));
    assert_eq!(rev, session.revision());
    assert_eq!(history, [session.undo.len(), session.redo.len()]);

    // Retain historical IDs on read; renaming the class must not rewrite or rebind its row.
    let mut docs = encode_documents(source).unwrap();
    let gone = Uuid::from_u128(123);
    let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    entry["net_classes"]["pair_classes"][0]["layers"] = json!({(gone.to_string()):{"gap_nm":1}});
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    session.open_snapshot(decode_documents(&docs).unwrap());
    let mut rename = draft(gone, json!(1), session.revision());
    rename["name"] = json!("Retained");
    session.apply(SET_PAIR_CLASS, &rename).unwrap();
    let retained = session.snapshot().unwrap();
    assert_eq!(retained.net_classes.pair_classes[0].layers[&gone].gap_nm, Some(1));
    assert!(session.apply(SET_PAIR_CLASS, &draft(gone, json!(2), session.revision())).is_err());
    assert!(Arc::ptr_eq(&retained, &session.snapshot().unwrap()));
}

/// The browser drives this same job with step(8). Cancel halfway through first adoption;
/// resubmission must match ordinary storage migration, including hierarchy and allocation metadata.
#[test]
fn legacy_pair_class_adoption_yields_before_document_sizing() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut old = session.project().unwrap().clone();
    old.layout = None;
    old.circuit_use = None;
    old.numeric_id_high_water = None;
    for i in 1..64 {
        let child = old.new_sheet_record(Uuid::from_u128(i), format!("Child {i}")).unwrap();
        Arc::make_mut(&mut old.sheets).push(child);
    }
    let root = &mut Arc::make_mut(&mut old.sheets)[0];
    root.occurrence_id = None;
    Arc::make_mut(&mut root.subsheets).push(crate::hierarchy::SheetSymbol {
        id: 123,
        child: Uuid::from_u128(63),
        at: crate::Point { x_nm: 0, y_nm: 0 },
        size: None,
    });
    let expected = old.with_board_folders(".").unwrap().with_sheet_occurrences().unwrap();
    let mut session = Session::default();
    session.open_snapshot(Arc::new(old));
    let rev = session.revision();
    let source = session.snapshot().unwrap();
    let history = [session.undo.len(), session.redo.len()];
    let args = json!({"class":Uuid::from_u128(200),"name":"First","priority":0,"pairs":[],"expected_revision":rev});
    crate::pin_functions::FULL_PREPARATIONS.set(0);
    let mut job = session.prepare_pair_class_edit(SET_PAIR_CLASS, &args).unwrap();
    for _ in 0..10 {
        assert!(!job.step(8));
        assert!(job.document_work_done().is_none(), "the first browser batch drained legacy adoption");
    }
    drop(job);
    assert_eq!(session.revision(), rev);
    assert!(Arc::ptr_eq(&source, &session.snapshot().unwrap()));
    assert_eq!(history, [session.undo.len(), session.redo.len()]);
    session.apply(SET_PAIR_CLASS, &args).unwrap();
    let adopted = session.snapshot().unwrap();
    assert_eq!(adopted.sheet_instances(), expected.sheet_instances());
    assert_eq!(adopted.numeric_id_high_water, expected.numeric_id_high_water);
    assert_eq!(adopted.board_folder(), expected.board_folder());
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), 0);
    let docs = encode_documents(adopted).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
}

/// Legacy first-use pair-class adoption must include schematic graphics, buses, bus entries, and
/// stale assembly-variant component IDs in `numeric_id_high_water`, matching `Project::highest_id`
/// so the saved document passes `validate_watermark` on reopen.
#[test]
fn legacy_pair_class_adoption_preserves_graphic_bus_and_variant_watermarks() {
    const GRID: i64 = crate::schematic::GRID_NM;
    type WatermarkCase = (&'static str, fn(&mut Session));
    let cases: [WatermarkCase; 4] = [
        ("sheet_graphic", |s| {
            apply(s, crate::sheet_graphics::ADD, json!({"shape":{"kind":"line","points":[{"x_nm":0,"y_nm":0},{"x_nm":10 * GRID,"y_nm":0}]}}));
        }),
        ("bus", |s| {
            apply(s, crate::buses::DRAW, json!({"points":[{"x_nm":0,"y_nm":0},{"x_nm":10 * GRID,"y_nm":0}]}));
        }),
        ("bus_entry", |s| {
            apply(s, crate::buses::PLACE_ENTRY, json!({"x_nm":10 * GRID,"y_nm":0,"direction":"down_right"}));
        }),
        ("assembly_variant", |s| {
            apply(s, crate::PLACE_RESISTOR, json!({"x_nm":24 * GRID,"y_nm":0}));
            let removed = s.project().unwrap().symbols().last().unwrap();
            let sym_id = removed.id();
            let comp = format!("component-{}", removed.component);
            let variant = Uuid::from_u128(0x789);
            apply(s, crate::CREATE_VARIANT, json!({"variant":variant,"name":"Lite"}));
            apply(s, crate::SET_VARIANT_POPULATION, json!({"variant":variant,"population":{comp:false}}));
            apply(s, crate::DELETE_SYMBOL, json!({"symbol":sym_id}));
        }),
    ];

    for (label, add_highest) in cases {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
        let baseline = s.project().unwrap().highest_id();
        add_highest(&mut s);

        let mut old = s.project().unwrap().clone();
        old.layout = None;
        old.circuit_use = None;
        old.numeric_id_high_water = None;
        for sheet in Arc::make_mut(&mut old.sheets) {
            sheet.occurrence_id = None;
        }
        let expected = old.with_board_folders(".").unwrap().with_sheet_occurrences().unwrap();
        assert!(expected.numeric_id_high_water.unwrap() > baseline, "{label} must hold the highest numeric ID");

        let mut legacy = Session::default();
        legacy.open_snapshot(Arc::new(old));
        let args = json!({"class":Uuid::from_u128(0x210),"name":"Legacy","priority":0,"pairs":[],"expected_revision":legacy.revision()});
        legacy.apply(SET_PAIR_CLASS, &args).unwrap();
        let adopted = legacy.snapshot().unwrap();
        assert_eq!(adopted.numeric_id_high_water, expected.numeric_id_high_water, "{label} watermark mismatch");
        assert_eq!(adopted.numeric_id_high_water, Some(adopted.highest_id()), "{label} below highest_id");
        let docs = encode_documents(adopted).unwrap();
        let reopened = decode_documents(&docs).unwrap_or_else(|err| panic!("{label} reopen failed: {err}"));
        assert_eq!(encode_documents(reopened).unwrap(), docs, "{label} round trip differed");
    }
}

/// Routine pair-class edits on an already-adopted 64-sheet project (with or without a net
/// registry) meter hierarchy validation in bounded slices without invoking synchronous
/// `install_sheet_instances`, cancel cleanly without mutating history, and persist equivalently.
#[test]
fn adopted_pair_class_second_edit_meters_hierarchy_without_reinstalling() {
    let class = Uuid::from_u128(200);

    // Case 1: 64-sheet project adopted from legacy (no net registry, phase 0 encoder path).
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut old = session.project().unwrap().clone();
    old.layout = None;
    old.circuit_use = None;
    old.numeric_id_high_water = None;
    for i in 1..64 {
        let child = old.new_sheet_record(Uuid::from_u128(i), format!("Child {i}")).unwrap();
        Arc::make_mut(&mut old.sheets).push(child);
    }
    let root = &mut Arc::make_mut(&mut old.sheets)[0];
    root.occurrence_id = None;
    Arc::make_mut(&mut root.subsheets).push(crate::hierarchy::SheetSymbol {
        id: 123,
        child: Uuid::from_u128(63),
        at: crate::Point { x_nm: 0, y_nm: 0 },
        size: None,
    });
    let mut session = Session::default();
    session.open_snapshot(Arc::new(old));
    let first = json!({"class":class,"name":"First","priority":0,"pairs":[],"expected_revision":session.revision()});
    session.apply(SET_PAIR_CLASS, &first).unwrap();

    let adopted = session.snapshot().unwrap();
    assert!(adopted.has_sheet_occurrences());
    assert!(adopted.net_registry.records.is_empty());
    let rev = session.revision();
    let history = [session.undo.len(), session.redo.len()];
    let rename = json!({"class":class,"name":"Second","priority":0,"pairs":[],"expected_revision":rev});

    crate::pin_functions::FULL_PREPARATIONS.set(0);
    crate::instances::SHEET_INSTANCE_INSTALLS.set(0);
    let mut job = session.prepare_pair_class_edit(SET_PAIR_CLASS, &rename).unwrap();
    assert!(!job.step(8));
    assert_eq!(job.occurrence_work_done(), 0);
    assert!(job.document_work_done().is_none());
    let mut prev_occ = 0;
    for _ in 0..10 {
        assert!(!job.step(8));
        assert!(job.document_work_done().is_none(), "64-sheet adopted check drained in too few slices");
        let work = job.occurrence_work_done();
        assert!(work > prev_occ && work - prev_occ <= 8, "occurrence step exceeded budget: {prev_occ} -> {work}");
        prev_occ = work;
    }
    // Cancel mid-flight: revision, snapshot, and Undo/Redo history stay untouched.
    drop(job);
    assert_eq!(session.revision(), rev);
    assert!(Arc::ptr_eq(&adopted, &session.snapshot().unwrap()));
    assert_eq!(history, [session.undo.len(), session.redo.len()]);
    assert_eq!(crate::instances::SHEET_INSTANCE_INSTALLS.get(), 0);

    // Resubmit and drive to completion with the browser batch size of 8.
    let mut job = session.prepare_pair_class_edit(SET_PAIR_CLASS, &rename).unwrap();
    let mut occ_prev = 0;
    let mut doc_prev = 0;
    let mut slices = 0;
    while !job.step(8) {
        slices += 1;
        let occ = job.occurrence_work_done();
        assert!(occ - occ_prev <= 8, "occurrence budget exceeded: {occ_prev} -> {occ}");
        occ_prev = occ;
        if let Some(doc) = job.document_work_done() {
            assert!(doc - doc_prev <= 8, "document budget exceeded: {doc_prev} -> {doc}");
            doc_prev = doc;
        }
        assert!(slices < 5000, "second adopted pair-class edit did not converge");
    }
    assert!(job.occurrence_work_done() >= 128, "expected metered work across 64 sheets: {}", job.occurrence_work_done());
    assert!(doc_prev > 0, "expected native document sizing work");
    let prepared = job.take_result().unwrap().unwrap();
    assert!(prepared.is_effectful());
    session.complete_pair_class_edit(prepared, false).unwrap();
    let renamed = session.snapshot().unwrap();
    assert_eq!(crate::instances::SHEET_INSTANCE_INSTALLS.get(), 0);
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), 0);
    assert_eq!(renamed.net_classes().pair_classes[0].name, "Second");
    assert!(Arc::ptr_eq(&adopted.sheets, &renamed.sheets));
    assert_eq!(renamed.sheet_instances(), adopted.sheet_instances());
    let docs = encode_documents(renamed.clone()).unwrap();
    let decoded = decode_documents(&docs).unwrap();
    assert_eq!(encode_documents(decoded.clone()).unwrap(), docs);
    assert_eq!(decoded.net_classes().pair_classes[0].name, "Second");

    // Case 2: 64-sheet adopted project WITH a net registry and pair (phase 36 -> 39 path).
    let (mut reg_session, pair) = fixture(true);
    for i in 1..64 {
        apply(&mut reg_session, crate::sheets::CREATE_SHEET, json!({"name":format!("Extra {i}")}));
    }
    apply(&mut reg_session, SET_PAIR_CLASS, json!({"class":class,"name":"RegFirst","priority":0,"pairs":[pair]}));
    let reg_before = reg_session.snapshot().unwrap();
    assert!(reg_before.has_sheet_occurrences() && !reg_before.net_registry.records.is_empty());
    let reg_rev = reg_session.revision();
    let reg_rename = json!({"class":class,"name":"RegSecond","priority":0,"pairs":[pair],"expected_revision":reg_rev});
    crate::pin_functions::FULL_PREPARATIONS.set(0);
    crate::instances::SHEET_INSTANCE_INSTALLS.set(0);
    let mut reg_job = reg_session.prepare_pair_class_edit(SET_PAIR_CLASS, &reg_rename).unwrap();
    let mut reg_occ = 0;
    while !reg_job.step(8) {
        let work = reg_job.occurrence_work_done();
        assert!(work - reg_occ <= 8, "registry occurrence budget exceeded: {reg_occ} -> {work}");
        reg_occ = work;
    }
    assert!(reg_job.occurrence_work_done() >= 128);
    let reg_prepared = reg_job.take_result().unwrap().unwrap();
    reg_session.complete_pair_class_edit(reg_prepared, false).unwrap();
    let reg_after = reg_session.snapshot().unwrap();
    assert_eq!(crate::instances::SHEET_INSTANCE_INSTALLS.get(), 0);
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), 0);
    assert!(Arc::ptr_eq(&reg_before.sheets, &reg_after.sheets));
    assert_eq!(reg_after.net_classes().pair_classes[0].name, "RegSecond");
    let reg_docs = encode_documents(reg_after).unwrap();
    assert_eq!(encode_documents(decode_documents(&reg_docs).unwrap()).unwrap(), reg_docs);
}

/// Neck gap and width apply up to the inclusive endpoint distance limit and fall back outside it.
#[test]
fn pair_neck_gap_resolved() {
    let (mut s, pair) = fixture(false);
    apply(
        &mut s,
        SET_PAIR_CLASS,
        json!({"class":Uuid::from_u128(1),"name":"Lane","priority":0,"pairs":[pair],
        "gap_nm":150000,"neck_gap_nm":100000,"width_nm":180000,"neck_width_nm":120000,"neck_max_length_nm":300000}),
    );
    let inside = resolve(&mut s, pair, json!({"from_endpoint_nm":300000}));
    assert_eq!(inside["effective_gap_nm"]["value_nm"], 100000);
    assert_eq!(inside["effective_width_nm"]["value_nm"], 120000);
    let outside = resolve(&mut s, pair, json!({"from_endpoint_nm":300001}));
    assert_eq!(outside["effective_gap_nm"]["value_nm"], 150000);
    assert_eq!(outside["effective_width_nm"]["value_nm"], 180000);
}

/// Neck gap or width exceeding the ordinary dimension is refused without advancing revision,
/// while neck dimensions equal to the ordinary values are accepted.
#[test]
fn pair_neck_gap_above_gap_refused() {
    let (mut s, pair) = fixture(false);
    let rev = s.revision();
    for (neck_gap, neck_width) in [(150001, 180000), (150000, 180001)] {
        let params = json!({"class":Uuid::from_u128(1),"name":"Lane","priority":0,"pairs":[pair],"gap_nm":150000,
            "width_nm":180000,"neck_gap_nm":neck_gap,"neck_width_nm":neck_width,"expected_revision":rev});
        assert!(s.apply(SET_PAIR_CLASS, &params).unwrap_err().to_string().contains("cannot exceed"));
        assert_eq!(s.revision(), rev);
    }
    apply(
        &mut s,
        SET_PAIR_CLASS,
        json!({"class":Uuid::from_u128(1),"name":"Lane","priority":0,"pairs":[pair],
        "gap_nm":150000,"width_nm":180000,"neck_gap_nm":150000,"neck_width_nm":180000}),
    );
}

/// Region overrides take precedence over class defaults while preserving lower-precedence opinions.
#[test]
fn pair_region_beats_class() {
    let (mut s, pair) = fixture(false);
    apply(&mut s, SET_PAIR_CLASS, json!({"class":Uuid::from_u128(1),"name":"Lane","priority":0,"pairs":[pair],"gap_nm":150000}));
    let catalog = s.project().unwrap().net_classes();
    let ctx = PairResolutionContext { region: Some(PairDimensions { gap_nm: Some(120000), ..Default::default() }), ..Default::default() };
    let inside = resolve_dimensions(&[&catalog.pair_classes[0]], catalog, &ctx);
    assert_eq!(inside["gap_nm"]["value_nm"], 120000);
    assert_eq!(inside["gap_nm"]["source"], "region");
    assert_eq!(inside["gap_nm"]["opinions"][1]["value_nm"], 150000);
    assert_eq!(resolve(&mut s, pair, json!({}))["gap_nm"]["source"], "class/default");
}

/// Equal-priority disagreement picks the stricter dimension and reports conflict, while higher
/// priority wins without conflict for both layer-aware dimensions and class-level skew limits.
#[test]
fn pair_equal_priority_conflict_stricter() {
    let (mut s, pair) = fixture(false);
    let first = Uuid::from_u128(1);
    let second = Uuid::from_u128(2);
    apply(&mut s, SET_PAIR_CLASS, json!({"class":first,"name":"First","priority":1,"pairs":[pair],"gap_nm":150000}));
    apply(&mut s, SET_PAIR_CLASS, json!({"class":second,"name":"Second","priority":1,"pairs":[pair],"gap_nm":180000}));
    let result = resolve(&mut s, pair, json!({}));
    assert_eq!(result["gap_nm"]["value_nm"], 180000);
    assert_eq!(result["gap_nm"]["conflict"], true);
    assert_eq!(result["gap_nm"]["opinions"].as_array().unwrap().len(), 2);
    apply(&mut s, SET_PAIR_CLASS, json!({"class":first,"name":"First","priority":2,"pairs":[pair],"gap_nm":150000,"max_skew_nm":500}));
    apply(&mut s, SET_PAIR_CLASS, json!({"class":second,"name":"Second","priority":1,"pairs":[pair],"gap_nm":180000,"max_skew_nm":300}));
    let result = resolve(&mut s, pair, json!({}));
    assert_eq!(result["gap_nm"]["value_nm"], 150000);
    assert_eq!(result["gap_nm"]["conflict"], false);
    assert_eq!(result["max_skew_nm"]["value_nm"], 500);
    assert_eq!(result["max_skew_nm"]["winner"], json!(first));
    assert_eq!(result["max_skew_nm"]["conflict"], false);
}

/// Comparing an earlier `result_revision` against the current project marks cached resolutions
/// stale after a pair-class rule edit and returns the updated value.
#[test]
fn pair_result_stale_after_rule_edit() {
    let (mut s, pair) = fixture(false);
    let class = Uuid::from_u128(1);
    apply(&mut s, SET_PAIR_CLASS, json!({"class":class,"name":"Lane","priority":0,"pairs":[pair],"gap_nm":150000}));
    let before = resolve(&mut s, pair, json!({}));
    let result_revision = &before["rule_revision"];
    assert_eq!(resolve(&mut s, pair, json!({"result_revision":result_revision}))["stale"], false);
    apply(&mut s, SET_PAIR_CLASS, json!({"class":class,"name":"Lane","priority":0,"pairs":[pair],"gap_nm":180000}));
    let after = resolve(&mut s, pair, json!({"result_revision":result_revision}));
    assert_eq!(after["stale"], true);
    assert_eq!(after["gap_nm"]["value_nm"], 180000);
}

/// Query the engine without mutation; the expected project revision stays separate from any cached result revision.
fn resolve(s: &mut Session, pair: Uuid, mut params: Value) -> Value {
    params["pair"] = json!(pair);
    params["expected_revision"] = json!(s.revision());
    s.execute(RESOLVE_PAIR_CLASS, &params).unwrap()["pair_class_resolution"].clone()
}

/// Author both polarities by commands, on the same schematic/board instance home as the pair.
fn fixture(board: bool) -> (Session, Uuid) {
    let (mut session, pins) = circuit(4, board);
    connect(&mut session, &pins[0], &pins[1]);
    connect(&mut session, &pins[2], &pins[3]);
    let positive = promote(&mut session, &pins[0]);
    let negative = promote(&mut session, &pins[2]);
    let pair = new_pair_id().unwrap();
    apply(&mut session, CREATE_PAIR, json!({"pair":pair,"name":"Signal","positive":positive,"negative":negative}));
    (session, pair)
}

/// Conflicting gaps at equal priority keep provenance and select the stricter value. Deletion
/// and Undo preserve the relationship; native round trips preserve both instance homes.
#[test]
fn pair_classes_resolve_conflicting_gaps_without_replacing_pairs() {
    for board in [false, true] {
        let (mut session, pair) = fixture(board);
        apply(&mut session, net_classes::CREATE, json!({"name":"Signals","rules":{"clearance_nm":120000}}));
        let net_class = session.project().unwrap().net_classes().definitions[0].id;
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let base = encode_documents(session.snapshot().unwrap()).unwrap();
        let before = session.project().unwrap().differential_pairs()[0].clone();
        let params = json!({"class":a,"name":"Wide","priority":1,"net_class":net_class,"gap_nm":250000,"max_skew_nm":400,"pairs":[pair]});
        apply(&mut session, SET_PAIR_CLASS, params.clone());
        apply(&mut session, SET_PAIR_CLASS, json!({"class":b,"name":"Tight","priority":1,"gap_nm":180000,"max_skew_nm":300,"pairs":[pair]}));
        let report = session.execute(RESOLVE_PAIR_CLASS, &json!({"pair":pair,"expected_revision":session.revision()})).unwrap();
        let report = &report["pair_class_resolution"];
        assert_eq!(report["gap_nm"]["winner"], json!(a));
        assert_eq!(report["gap_nm"]["value_nm"], 250000);
        assert_eq!(report["gap_nm"]["conflict"], true);
        assert_eq!(report["max_skew_nm"]["winner"], json!(b));
        assert_eq!(report["classes"][0]["net_class"], json!(net_class));
        assert_eq!(report["gap_nm"]["opinions"][1]["class"], json!(b));

        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/86");
        assert_eq!(entry["net_classes"]["format"], "pcbcraft-net-classes/5");
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
        let mut malformed = saved.clone();
        let mut bad = entry.clone();
        bad["net_classes"]["pair_classes"][0]["pairs"][0] = json!(Uuid::from_u128(100));
        malformed.insert(ENTRY_POINT.into(), serde_json::to_vec(&bad).unwrap());
        assert!(decode_documents(&malformed).unwrap_err().contains("unknown differential pair"));
        bad = entry;
        bad["format"] = json!("pcbcraft-project/68");
        malformed.insert(ENTRY_POINT.into(), serde_json::to_vec(&bad).unwrap());
        assert!(decode_documents(&malformed).unwrap_err().contains("pcbcraft-project/86 and a nonempty pair-class catalog require each other."));

        let revision = session.revision();
        let mut preview = params;
        preview["expected_revision"] = json!(revision);
        preview["dry_run"] = json!(true);
        assert_eq!(session.execute(SET_PAIR_CLASS, &preview).unwrap()["pair_class_change"]["changed"], false);
        assert_eq!(session.revision(), revision);
        let refused = session.apply(net_classes::REMOVE, &json!({"class":net_class,"expected_revision":revision})).unwrap_err();
        assert!(refused.to_string().contains("pair-class references"));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
        apply(&mut session, REMOVE_PAIR_CLASS, json!({"class":a}));
        assert_eq!(session.project().unwrap().differential_pairs()[0], before);
        apply(&mut session, "edit.undo", json!({}));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
        apply(&mut session, REMOVE_PAIR_CLASS, json!({"class":a}));
        apply(&mut session, REMOVE_PAIR_CLASS, json!({"class":b}));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), base);
    }
}

/// A pair class beside an active designator lock selects project/86 in both instance homes.
/// Reopening keeps both records, retired draft headers are refused, and clearing the lock keeps /86.
#[test]
fn pair_classes_and_designator_locks_round_trip_together() {
    for board in [false, true] {
        let (mut session, pair) = fixture(board);
        let symbol = session.project().unwrap().symbols()[0].id();
        apply(&mut session, SET_PAIR_CLASS, json!({"class":Uuid::from_u128(1),"name":"Wide","priority":1,"pairs":[pair]}));
        let fields = json!({"symbol":symbol,"reference":"R9","value":"R"});
        let mut locked_fields = fields.clone();
        locked_fields["designator_locked"] = json!(true);
        apply(&mut session, crate::SET_SYMBOL_FIELDS, locked_fields);
        let both = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&both[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/86");
        assert_eq!(entry["net_classes"]["pair_classes"][0]["pairs"][0], json!(pair));
        let reopened = decode_documents(&both).unwrap();
        assert_eq!(reopened.net_classes.pair_classes.len(), 1);
        assert!(reopened.components.values().any(|part| part.designator_locked));
        assert_eq!(encode_documents(reopened.clone()).unwrap(), both);
        for format in ["pcbcraft-project/50", "pcbcraft-project/58", "pcbcraft-project/68"] {
            let mut bad = entry.clone();
            bad["format"] = json!(format);
            let mut malformed = both.clone();
            malformed.insert(ENTRY_POINT.into(), serde_json::to_vec(&bad).unwrap());
            let error = decode_documents(&malformed).unwrap_err();
            if format == "pcbcraft-project/68" {
                assert!(error.contains("pcbcraft-project/86 and a nonempty pair-class catalog require each other."), "{error}");
            }
        }
        session.open_snapshot(reopened);
        let mut unlocked_fields = fields;
        unlocked_fields["designator_locked"] = json!(false);
        apply(&mut session, crate::SET_SYMBOL_FIELDS, unlocked_fields);
        let classes_only = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&classes_only[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/86");
        assert!(entry["components"].as_array().unwrap().iter().all(|part| part.get("designator_locked").is_none()));
        assert_eq!(encode_documents(decode_documents(&classes_only).unwrap()).unwrap(), classes_only);
        assert_eq!(entry["net_classes"]["pair_classes"][0]["pairs"][0], json!(pair));
    }
}

/// Pair classes and assembly variants share project/86: variants stay optional there, the
/// last pair class falls back to project/69 while a variant remains, and the last variant
/// keeps project/86 while a pair class remains. An empty variant registry is refused.
#[test]
fn pair_classes_and_assembly_variants_select_one_entry_format() {
    for board in [false, true] {
        let (mut session, pair) = fixture(board);
        let class = Uuid::from_u128(1);
        let variant = Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0001);
        let format_of = |documents: &crate::persistence::Documents| -> Value {
            serde_json::from_slice::<Value>(&documents[ENTRY_POINT]).unwrap()["format"].clone()
        };
        apply(&mut session, SET_PAIR_CLASS, json!({"class":class,"name":"Wide","priority":1,"pairs":[pair]}));
        apply(&mut session, crate::CREATE_VARIANT, json!({"variant":variant,"name":"Lite"}));
        let both = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&both[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/86");
        assert_eq!(entry["assembly_variants"], json!([variant]));
        assert!(both.contains_key(&format!("variants/{variant}.json")));
        let reopened = decode_documents(&both).unwrap();
        assert_eq!(reopened.net_classes.pair_classes.len(), 1);
        assert_eq!(reopened.assembly_variants().len(), 1);
        assert_eq!(encode_documents(reopened).unwrap(), both);

        let mut empty = entry.clone();
        empty["assembly_variants"] = json!([]);
        let mut malformed = both.clone();
        malformed.insert(ENTRY_POINT.into(), serde_json::to_vec(&empty).unwrap());
        assert!(decode_documents(&malformed).unwrap_err().contains("assembly_variants"));

        apply(&mut session, REMOVE_PAIR_CLASS, json!({"class":class}));
        let variants_only = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(format_of(&variants_only), "pcbcraft-project/69");
        assert_eq!(encode_documents(decode_documents(&variants_only).unwrap()).unwrap(), variants_only);

        apply(&mut session, "edit.undo", json!({}));
        apply(&mut session, crate::DELETE_VARIANT, json!({"variant":variant}));
        let classes_only = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(format_of(&classes_only), "pcbcraft-project/86");
        assert!(serde_json::from_slice::<Value>(&classes_only[ENTRY_POINT]).unwrap().get("assembly_variants").is_none());
        assert!(!classes_only.keys().any(|path| path.starts_with("variants/")));
        assert_eq!(encode_documents(decode_documents(&classes_only).unwrap()).unwrap(), classes_only);
    }
}

/// Pair classes, class thermal settings and saved Simulation setups combine in project/86:
/// `simulation_setup: true` and `simulation.json` require each other, removing the last pair
/// class falls back to project/75 while class thermal settings remain (or project/74 for a setup
/// alone), and removing the setup clears `simulation_setup` while keeping project/86.
#[test]
fn pair_classes_and_simulation_setups_round_trip_together() {
    let (mut session, pair) = fixture(false);
    let class = Uuid::from_u128(1);
    let sheet = session.project().unwrap().sheet_target().id();
    let entry_of = |documents: &crate::persistence::Documents| -> Value { serde_json::from_slice::<Value>(&documents[ENTRY_POINT]).unwrap() };
    apply(&mut session, SET_PAIR_CLASS, json!({"class":class,"name":"Wide","priority":1,"pairs":[pair]}));
    apply(&mut session, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet,"configuration":{"playback_speed":2.0}}));
    let both = encode_documents(session.snapshot().unwrap()).unwrap();
    let both_entry = entry_of(&both);
    assert_eq!(both_entry["format"], "pcbcraft-project/86");
    assert_eq!(both_entry["simulation_setup"], json!(true));
    assert!(crate::persistence::project_owns_simulation_setup(&both[ENTRY_POINT]));
    assert!(both.contains_key(crate::persistence::SIMULATION_SETUP_PATH));
    let reopened = decode_documents(&both).unwrap();
    assert_eq!(reopened.net_classes.pair_classes.len(), 1);
    assert_eq!(reopened.simulation_setups.len(), 1);
    assert_eq!(encode_documents(reopened).unwrap(), both);

    let mut missing_setup = both.clone();
    missing_setup.remove(crate::persistence::SIMULATION_SETUP_PATH);
    assert!(decode_documents(&missing_setup).unwrap_err().contains("require each other"));

    for (flag, expected) in [(json!(false), "simulation_setup is true or omitted"), (json!(null), "null")] {
        let mut bad_flag = both.clone();
        let mut entry = both_entry.clone();
        entry["simulation_setup"] = flag;
        bad_flag.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        assert!(decode_documents(&bad_flag).unwrap_err().contains(expected));
    }

    // Class thermal settings also combine cleanly under project/86 + net-classes/5,
    // and removing the last pair class falls back to project/75 + net-classes/2.
    apply(&mut session, net_classes::CREATE, json!({"name":"Power","rules":{},"thermal":{"connection":"solid"}}));
    let with_thermal = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(entry_of(&with_thermal)["format"], "pcbcraft-project/86");
    assert_eq!(entry_of(&with_thermal)["net_classes"]["format"], "pcbcraft-net-classes/5");
    assert_eq!(entry_of(&with_thermal)["simulation_setup"], json!(true));
    let reopened = decode_documents(&with_thermal).unwrap();
    assert!(reopened.net_classes.has_thermal() && !reopened.net_classes.pair_classes.is_empty() && !reopened.simulation_setups.is_empty());
    assert_eq!(encode_documents(reopened).unwrap(), with_thermal);

    apply(&mut session, REMOVE_PAIR_CLASS, json!({"class":class}));
    let thermal_and_setup = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(entry_of(&thermal_and_setup)["format"], "pcbcraft-project/75");
    assert_eq!(entry_of(&thermal_and_setup)["net_classes"]["format"], "pcbcraft-net-classes/2");
    assert_eq!(entry_of(&thermal_and_setup)["simulation_setup"], json!(true));
    assert_eq!(encode_documents(decode_documents(&thermal_and_setup).unwrap()).unwrap(), thermal_and_setup);

    apply(&mut session, "edit.undo", json!({}));
    apply(&mut session, "edit.undo", json!({}));
    apply(&mut session, REMOVE_PAIR_CLASS, json!({"class":class}));
    let setup_only = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(entry_of(&setup_only)["format"], "pcbcraft-project/74");
    assert!(entry_of(&setup_only).get("simulation_setup").is_none());
    assert_eq!(encode_documents(decode_documents(&setup_only).unwrap()).unwrap(), setup_only);

    apply(&mut session, "edit.undo", json!({}));
    apply(&mut session, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet,"configuration":{}}));
    let classes_only = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(entry_of(&classes_only)["format"], "pcbcraft-project/86");
    assert!(entry_of(&classes_only).get("simulation_setup").is_none());
    assert!(!crate::persistence::project_owns_simulation_setup(&classes_only[ENTRY_POINT]));
    assert!(!classes_only.contains_key(crate::persistence::SIMULATION_SETUP_PATH));
    assert_eq!(encode_documents(decode_documents(&classes_only).unwrap()).unwrap(), classes_only);
}

#[test]
fn pair_classes_preserve_decoupling_and_restore_its_envelope() {
    let (mut session, pair) = fixture(false);
    let class = Uuid::from_u128(1);
    apply(&mut session, crate::decoupling::EDIT, json!({"default_max_distance_nm":3_000_000}));
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let header = |docs: &crate::persistence::Documents| serde_json::from_slice::<Value>(&docs[ENTRY_POINT]).unwrap();
    assert_eq!(header(&before)["format"], "pcbcraft-project/80");
    apply(&mut session, SET_PAIR_CLASS, json!({"class":class,"name":"Wide","priority":1,"pairs":[pair]}));
    let both = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(header(&both)["format"], "pcbcraft-project/86");
    assert_eq!(header(&both)["decoupling"]["max_distance_nm"], 3_000_000);
    assert_eq!(encode_documents(decode_documents(&both).unwrap()).unwrap(), both);
    apply(&mut session, REMOVE_PAIR_CLASS, json!({"class":class}));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Pair classes and review comments combine in project/86: `comments: true` declares ownership
/// of `comments/`, survives deleting the last comment, falls back to project/79 (implicit
/// ownership) when the last pair class is removed, and refuses `comments: false`, `comments` in
/// project/79 or stray comment documents without `comments: true`.
#[test]
fn pair_classes_and_review_comments_round_trip_together() {
    let (mut session, pair) = fixture(false);
    let class = Uuid::from_u128(1);
    let entry_of = |documents: &crate::persistence::Documents| -> Value { serde_json::from_slice::<Value>(&documents[ENTRY_POINT]).unwrap() };
    apply(&mut session, SET_PAIR_CLASS, json!({"class":class,"name":"Wide","priority":1,"pairs":[pair]}));
    let classes_only = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(entry_of(&classes_only)["format"], "pcbcraft-project/86");
    assert!(entry_of(&classes_only).get("comments").is_none());
    assert!(!crate::persistence::project_owns_comments(&classes_only[ENTRY_POINT]));

    let comment = session
        .execute(
            crate::review_comments::ADD,
            &json!({"at":{"x_nm":0,"y_nm":0},"text":"Check gap","author":"Ada","expected_revision":session.revision()}),
        )
        .unwrap()["comment"]
        .as_str()
        .unwrap()
        .to_owned();
    let both = encode_documents(session.snapshot().unwrap()).unwrap();
    let both_entry = entry_of(&both);
    assert_eq!(both_entry["format"], "pcbcraft-project/86");
    assert_eq!(both_entry["comments"], json!(true));
    assert!(crate::persistence::project_owns_comments(&both[ENTRY_POINT]));
    let comment_file = format!("comments/{comment}.json");
    assert!(both.contains_key(&comment_file));
    let reopened = decode_documents(&both).unwrap();
    assert_eq!(reopened.net_classes.pair_classes.len(), 1);
    assert_eq!(reopened.review_comments().len(), 1);
    assert_eq!(encode_documents(reopened).unwrap(), both);

    let mut unowned_comment = classes_only.clone();
    unowned_comment.insert(comment_file.clone(), both[&comment_file].clone());
    assert!(decode_documents(&unowned_comment).unwrap_err().contains(&comment_file));

    for (flag, expected) in [(json!(false), "comments is true or omitted"), (json!(null), "null")] {
        let mut bad_flag = both.clone();
        let mut entry = both_entry.clone();
        entry["comments"] = flag;
        bad_flag.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        assert!(decode_documents(&bad_flag).unwrap_err().contains(expected));
    }

    apply(&mut session, crate::review_comments::DELETE, json!({"comment":comment}));
    let emptied = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(entry_of(&emptied)["format"], "pcbcraft-project/86");
    assert_eq!(entry_of(&emptied)["comments"], json!(true));
    assert!(crate::persistence::project_owns_comments(&emptied[ENTRY_POINT]));
    assert!(!emptied.contains_key(&comment_file));
    assert_eq!(encode_documents(decode_documents(&emptied).unwrap()).unwrap(), emptied);

    apply(&mut session, REMOVE_PAIR_CLASS, json!({"class":class}));
    let comments_only = encode_documents(session.snapshot().unwrap()).unwrap();
    let comments_entry = entry_of(&comments_only);
    assert_eq!(comments_entry["format"], "pcbcraft-project/79");
    assert!(comments_entry.get("comments").is_none());
    assert!(crate::persistence::project_owns_comments(&comments_only[ENTRY_POINT]));
    assert_eq!(encode_documents(decode_documents(&comments_only).unwrap()).unwrap(), comments_only);

    let mut forbidden_flag = comments_only.clone();
    let mut bad_entry = comments_entry;
    bad_entry["comments"] = json!(true);
    forbidden_flag.insert(ENTRY_POINT.into(), serde_json::to_vec(&bad_entry).unwrap());
    assert!(decode_documents(&forbidden_flag).unwrap_err().contains("comments not allowed"));
}

/// Actual schematic copy serializes and reopens without project-owned pairs/classes, whether
/// or not an ordinary net-class catalog remains in the fragment.
#[test]
fn schematic_copy_omits_pair_classes_and_keeps_ordinary_net_classes() {
    for ordinary_class in [false, true] {
        let (mut session, pair) = fixture(false);
        if ordinary_class {
            apply(&mut session, net_classes::CREATE, json!({"name":"Signals","rules":{}}));
        }
        let reference = session.project().unwrap().net_classes().definitions.first().map(|class| class.id);
        let mut params = json!({"class":Uuid::from_u128(1),"name":"Pair rules","priority":0,"pairs":[pair]});
        if let Some(id) = reference {
            params["net_class"] = json!(id);
        }
        apply(&mut session, SET_PAIR_CLASS, params);
        let project = session.snapshot().unwrap();
        let before = encode_documents(project.clone()).unwrap();
        let revision = session.revision();
        let copied = session
            .execute(
                crate::clipboard::COPY,
                &json!({
                    "items":Selection::one_symbol(project.symbols()[0].id()),"expected_revision":revision
                }),
            )
            .unwrap();
        let text = copied["clipboard"].as_str().unwrap();
        assert_eq!(crate::clipboard::Fragment::from_text(text).unwrap().counts(), (1, 0, 0));
        let envelope: Value = serde_json::from_str(text).unwrap();
        let entry: Value = serde_json::from_str(envelope["documents"][ENTRY_POINT].as_str().unwrap()).unwrap();
        let catalog = &entry["net_classes"];
        assert!(catalog.get("pair_classes").is_none());
        if let Some(id) = reference {
            assert_eq!(catalog["format"], net_classes::FORMAT);
            assert_eq!(catalog["definitions"][0]["id"], json!(id));
        } else {
            assert!(entry.get("net_classes").is_none());
        }
        assert_eq!(session.revision(), revision);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Removal previews report all and only the containing classes, without changing bytes.
/// Apply retains the classes and nets; Undo restores the exact pre-removal project.
#[test]
fn pair_removal_prunes_memberships_without_removing_class() {
    for bound in [false, true] {
        let (mut session, pair) = fixture(true);
        let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
        // Insert in noncanonical order to check preview stability and exclusion of unrelated classes.
        for (class, name, member) in [(c, "Fast", bound), (b, "Unrelated", false), (a, "Slow", bound)] {
            let pairs: Vec<_> = member.then_some(pair).into_iter().collect();
            apply(&mut session, SET_PAIR_CLASS, json!({"class":class,"name":name,"priority":0,"pairs":pairs}));
        }
        let snapshot = session.snapshot().unwrap();
        let before = encode_documents(snapshot.clone()).unwrap();
        let revision = session.revision();
        let params = json!({"pair":pair,"expected_revision":revision});
        let mut dry_run = params.clone();
        dry_run["dry_run"] = json!(true);
        let result = session.execute(REMOVE_PAIR, &dry_run).unwrap();
        let change = &result["pair_change"];
        assert_eq!(result["revision"], revision);
        assert_eq!(change["changed"], true);
        assert_eq!(change["before"]["id"], json!(pair));
        assert_eq!(change["after"], Value::Null);
        let affected = if bound { vec![a, c] } else { vec![] };
        assert_eq!(change["affected_pair_classes"], json!(affected));
        assert_eq!(session.revision(), revision);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

        session.apply(REMOVE_PAIR, &params).unwrap();
        assert_eq!(session.revision(), revision + 1);
        let removed = session.snapshot().unwrap();
        // Ordinary Save can revalidate records; check the published candidate before Save.
        removed.net_registry.require_records_proof(&removed).unwrap();
        let after = encode_documents(removed).unwrap();
        let reopened = decode_documents(&after).unwrap();
        assert!(reopened.differential_pairs().is_empty());
        assert_eq!(reopened.net_registry.records, snapshot.net_registry.records);
        let actual = &reopened.net_classes().pair_classes;
        let mut expected = snapshot.net_classes().pair_classes.clone();
        for class in &mut expected {
            if affected.contains(&class.id) {
                class.pairs.clear();
                class.revision += 1;
            }
        }
        assert_eq!(actual, &expected);
        assert_eq!(encode_documents(reopened).unwrap(), after);
        apply(&mut session, "edit.undo", json!({}));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Resolving pair classes is a query: a read-only session returns the same resolution as an
/// editing session through execute and apply, while pair-class edits stay out of scope and the
/// snapshot keeps its bytes.
#[test]
fn read_only_session_resolves_pair_classes_without_editing() {
    let (mut session, pair) = fixture(true);
    let class = Uuid::from_u128(1);
    apply(&mut session, SET_PAIR_CLASS, json!({"class":class,"name":"Wide","priority":1,"gap_nm":250000,"pairs":[pair]}));
    let expected = session.execute(RESOLVE_PAIR_CLASS, &json!({"pair":pair,"expected_revision":session.revision()})).unwrap();
    let snapshot = session.snapshot().unwrap();
    let saved = encode_documents(snapshot.clone()).unwrap();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(snapshot);
    let revision = reader.revision();
    let params = json!({"pair":pair,"expected_revision":revision});
    let actual = reader.execute(RESOLVE_PAIR_CLASS, &params).unwrap();
    let mut expected_resolution = expected["pair_class_resolution"].clone();
    assert_eq!(expected_resolution["rule_revision"], session.revision());
    expected_resolution["rule_revision"] = json!(revision);
    assert_eq!(actual["pair_class_resolution"], expected_resolution);
    assert_eq!(actual["pair_class_resolution"]["gap_nm"]["value_nm"], 250000);
    assert_eq!(reader.apply(RESOLVE_PAIR_CLASS, &params).unwrap(), revision);
    let refused_set =
        reader.apply(SET_PAIR_CLASS, &json!({"class":class,"name":"Blocked","priority":1,"pairs":[pair],"expected_revision":revision})).unwrap_err();
    assert_eq!(refused_set.code(), crate::error_codes::ErrorCode::OutOfScope);
    let refused = reader.apply(REMOVE_PAIR_CLASS, &json!({"class":class,"expected_revision":revision})).unwrap_err();
    assert_eq!(refused.code(), crate::error_codes::ErrorCode::OutOfScope);
    assert_eq!(reader.revision(), revision);
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), saved);
}

/// Pair-class preview and apply both enforce the 16 MiB native project-document byte limit
/// through the shared incremental `PairClassEditJob`, leaving snapshot, revision, Undo/Redo
/// stacks, and encoded bytes untouched on refusal.
#[test]
fn pair_class_preview_and_apply_refuse_native_project_overflow() {
    use crate::{CommandError, persistence::MAX_DOCUMENT_BYTES, schematic::fields::Field};

    let (mut session, pins) = circuit(36, false);
    connect(&mut session, &pins[0], &pins[1]);
    connect(&mut session, &pins[2], &pins[3]);
    let p = promote(&mut session, &pins[0]);
    let n = promote(&mut session, &pins[2]);
    let pair = new_pair_id().unwrap();
    apply(&mut session, CREATE_PAIR, json!({"pair":pair,"name":"Signal","positive":p,"negative":n}));
    let class = Uuid::from_u128(1);
    let edit = |name: &str| json!({"class":class,"name":name,"priority":1,"pairs":[pair]});
    apply(&mut session, SET_PAIR_CLASS, edit("A"));

    let mut project = session.project().unwrap().clone();
    for component in Arc::make_mut(&mut project.components).values_mut() {
        component.metadata.fields =
            (1..=64).map(|i| (Uuid::from_u128(i).to_string(), Field { name: format!("Test field {i}"), value: String::new() })).collect();
    }
    let base = encode_documents(Arc::new(project.clone())).unwrap();
    let mut padding = MAX_DOCUMENT_BYTES - base[ENTRY_POINT].len() - 32;
    for component in Arc::make_mut(&mut project.components).values_mut() {
        for field in component.metadata.fields.values_mut() {
            let chunk = padding.min(2048 * 4);
            field.value = "😀".repeat(chunk / 4);
            field.value.push_str(["", "x", "λ", "界"][chunk % 4]);
            padding -= chunk;
        }
        component.metadata.validate().unwrap();
    }
    assert_eq!(padding, 0);
    let docs = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(MAX_DOCUMENT_BYTES - docs[ENTRY_POINT].len(), 32);
    session.open_snapshot(decode_documents(&docs).unwrap());

    apply(&mut session, SET_PAIR_CLASS, edit("AB"));
    apply(&mut session, SET_PAIR_CLASS, edit("ABC"));
    apply(&mut session, "edit.undo", json!({}));
    let snapshot = session.snapshot().unwrap();
    let saved = encode_documents(snapshot.clone()).unwrap();
    let revision = session.revision();
    let [undo, redo] = [session.undo.len(), session.redo.len()];
    assert!(undo > 0 && redo > 0);

    let mut small = edit("ABCD");
    small["expected_revision"] = json!(revision);
    small["dry_run"] = json!(true);
    assert_eq!(session.execute(SET_PAIR_CLASS, &small).unwrap()["pair_class_change"]["changed"], true);

    let mut large = edit(&"😀".repeat(200));
    large["expected_revision"] = json!(revision);
    let error = session.apply(SET_PAIR_CLASS, &large).unwrap_err();
    assert!(matches!(&error, CommandError::CapExceeded(message) if message.contains("size limit")), "{error:?}");
    large["dry_run"] = json!(true);
    assert_eq!(session.execute(SET_PAIR_CLASS, &large).unwrap_err(), error);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
    assert_eq!([session.undo.len(), session.redo.len()], [undo, redo]);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);

    // An incremental job prepared at this revision steps across bounded batches and is refused
    // as stale once redo advances the session.
    let mut prepared_params = edit("ABD");
    prepared_params["expected_revision"] = json!(revision);
    let mut job = session.prepare_pair_class_edit(SET_PAIR_CLASS, &prepared_params).unwrap();
    assert!(job.document_work_done().is_none());
    assert!(!job.step(1));
    for _ in 0..8 {
        if job.document_work_done().is_some() {
            break;
        }
        assert!(!job.step(1));
    }
    assert!(job.occurrence_work_done() > 0);
    assert!(job.document_work_done().is_some());
    while !job.step(64) {}
    let prepared = job.take_result().unwrap().unwrap();
    assert!(prepared.is_effectful());

    apply(&mut session, "edit.redo", json!({}));
    assert_eq!(session.project().unwrap().net_classes().pair_classes[0].name, "ABC");
    assert!(matches!(session.complete_pair_class_edit(prepared, false), Err(CommandError::StaleRevision { .. })));
    assert!(encode_documents(session.snapshot().unwrap()).is_ok());
}

/// Published pair-class schemas and runtime validation agree on name trimming/length/controls,
/// non-nil hyphenated UUIDs, and lowercase-canonical unique keys in `pairs` and `layers`.
#[test]
fn pair_class_command_schemas_match_runtime_validation() {
    let described: Vec<Value> = crate::catalog().iter().map(crate::Command::to_json).collect();
    let schema_of = |id: &str| described.iter().find(|entry| entry["id"] == id).unwrap()["params"]["properties"].clone();
    let set_props = schema_of(SET_PAIR_CLASS);
    let remove_props = schema_of(REMOVE_PAIR_CLASS);
    let resolve_props = schema_of(RESOLVE_PAIR_CLASS);

    let nil = Uuid::nil().to_string();
    for field in [&set_props["class"], &set_props["net_class"], &remove_props["class"], &resolve_props["pair"], &resolve_props["layer"]] {
        assert_eq!(field["minLength"], 36);
        assert_eq!(field["maxLength"], 36);
        assert_eq!(field["not"]["const"], nil);
        assert_eq!(field["pattern"], "^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$");
    }
    assert_eq!(set_props["name"]["minLength"], 1);
    assert_eq!(set_props["name"]["maxLength"], 200);
    assert!(set_props["name"]["not"]["pattern"].is_string());
    for canonical in [&set_props["pairs"]["items"], &set_props["layers"]["propertyNames"]] {
        assert_eq!(canonical["minLength"], 36);
        assert_eq!(canonical["maxLength"], 36);
        assert_eq!(canonical["not"]["const"], nil);
        assert_eq!(canonical["pattern"], "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$");
    }

    let (mut session, pair) = fixture(false);
    let rev = session.revision();
    let snapshot = session.snapshot().unwrap();
    let class = Uuid::from_u128(1);
    let layer = Uuid::from_u128(0xabc);
    for row in [&set_props["layers"]["additionalProperties"], &resolve_props["pair_override"]] {
        assert_eq!(row["properties"]["gap_nm"]["type"], "integer");
    }
    let history = [session.undo.len(), session.redo.len()];
    let invalid_set_cases = vec![
        json!({"class":class,"name":"Lane","priority":0,"pairs":[pair],"layers":{(layer.to_string()):{"gap_nm":null}}}),
        json!({"class":class,"name":"","priority":0,"pairs":[pair]}),
        json!({"class":class,"name":" Leading","priority":0,"pairs":[pair]}),
        json!({"class":class,"name":"Trailing ","priority":0,"pairs":[pair]}),
        json!({"class":class,"name":"Tab\tName","priority":0,"pairs":[pair]}),
        json!({"class":class,"name":"x".repeat(201),"priority":0,"pairs":[pair]}),
        json!({"class":Uuid::nil(),"name":"Lane","priority":0,"pairs":[pair]}),
        json!({"class":class.simple().to_string(),"name":"Lane","priority":0,"pairs":[pair]}),
        json!({"class":class,"name":"Lane","priority":0,"net_class":Uuid::nil(),"pairs":[pair]}),
        json!({"class":class,"name":"Lane","priority":0,"pairs":[Uuid::nil()]}),
        json!({"class":class,"name":"Lane","priority":0,"pairs":[pair.simple().to_string()]}),
        json!({"class":class,"name":"Lane","priority":0,"pairs":[pair.to_string().to_uppercase()]}),
        json!({"class":class,"name":"Lane","priority":0,"pairs":[pair.to_string(), pair.to_string().to_uppercase()]}),
        json!({"class":class,"name":"Lane","priority":0,"pairs":[pair],"layers":{(Uuid::nil().to_string()):{"gap_nm":150000}}}),
        json!({"class":class,"name":"Lane","priority":0,"pairs":[pair],"layers":{(layer.simple().to_string()):{"gap_nm":150000}}}),
        json!({"class":class,"name":"Lane","priority":0,"pairs":[pair],"layers":{(layer.to_string().to_uppercase()):{"gap_nm":150000}}}),
    ];
    for mut params in invalid_set_cases {
        params["expected_revision"] = json!(rev);
        let apply_err = session.apply(SET_PAIR_CLASS, &params).unwrap_err();
        assert!(matches!(apply_err, crate::CommandError::InvalidParams(_)), "apply {params}: {apply_err:?}");
        params["dry_run"] = json!(true);
        let preview_err = session.execute(SET_PAIR_CLASS, &params).unwrap_err();
        assert!(matches!(preview_err, crate::CommandError::InvalidParams(_)), "preview {params}: {preview_err:?}");
    }
    for mut params in [json!({"class":Uuid::nil()}), json!({"class":class.simple().to_string()})] {
        params["expected_revision"] = json!(rev);
        let apply_err = session.apply(REMOVE_PAIR_CLASS, &params).unwrap_err();
        assert!(matches!(apply_err, crate::CommandError::InvalidParams(_)), "apply remove {params}: {apply_err:?}");
        params["dry_run"] = json!(true);
        let preview_err = session.execute(REMOVE_PAIR_CLASS, &params).unwrap_err();
        assert!(matches!(preview_err, crate::CommandError::InvalidParams(_)), "preview remove {params}: {preview_err:?}");
    }
    for mut params in [
        json!({"pair":pair,"pair_override":{"gap_nm":null}}),
        json!({"pair":Uuid::nil()}),
        json!({"pair":pair.simple().to_string()}),
        json!({"pair":pair,"layer":Uuid::nil()}),
        json!({"pair":pair,"layer":layer.simple().to_string()}),
    ] {
        params["expected_revision"] = json!(rev);
        let err = session.execute(RESOLVE_PAIR_CLASS, &params).unwrap_err();
        assert!(matches!(err, crate::CommandError::InvalidParams(_)), "resolve {params}: {err:?}");
    }
    assert_eq!(session.revision(), rev);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
    assert_eq!([session.undo.len(), session.redo.len()], history);
}

/// Published pair-class schemas and runtime command admission agree on the unsigned 64-bit
/// revision ceiling (`u64::MAX`), reject `2^64`, and enforce the integer-token convention on
/// `expected_revision` (set/remove/resolve) and `result_revision` (resolve) without mutating state.
#[test]
fn pair_class_revision_bounds_match_schema_and_admission() {
    use crate::CommandError;

    let described: Vec<Value> = crate::catalog().iter().map(crate::Command::to_json).collect();
    let published: Value = serde_json::from_str(include_str!("../../../../../docs/schemas/command-contracts.json")).unwrap();
    for (command, field) in [
        (SET_PAIR_CLASS, "expected_revision"),
        (REMOVE_PAIR_CLASS, "expected_revision"),
        (RESOLVE_PAIR_CLASS, "expected_revision"),
        (RESOLVE_PAIR_CLASS, "result_revision"),
    ] {
        let live = &described.iter().find(|entry| entry["id"] == command).unwrap()["params"]["properties"][field];
        let snap = &published["commands"][command]["params"]["properties"][field];
        for schema in [live, snap] {
            assert_eq!(schema["type"], "integer", "{command}.{field}");
            assert_eq!(schema["minimum"], json!(0), "{command}.{field}");
            assert_eq!(schema["maximum"], json!(u64::MAX), "{command}.{field}");
        }
    }

    let (mut session, pair) = fixture(false);
    let class = Uuid::from_u128(1);
    apply(&mut session, SET_PAIR_CLASS, json!({"class":class,"name":"Lane","priority":0,"pairs":[pair]}));
    let rev = session.revision();
    let snapshot = session.snapshot().unwrap();
    let history = [session.undo.len(), session.redo.len()];

    // Boundary u64::MAX passes schema/admission: expected_revision triggers StaleRevision, and
    // result_revision succeeds with stale: true.
    let max_u64 = serde_json::from_str::<Value>("18446744073709551615").unwrap();
    let stale_set = json!({"class":class,"name":"Next","priority":0,"pairs":[pair],"expected_revision":max_u64});
    let stale_set_dry = json!({"class":class,"name":"Next","priority":0,"pairs":[pair],"expected_revision":max_u64,"dry_run":true});
    let stale_remove = json!({"class":class,"expected_revision":max_u64});
    let stale_remove_dry = json!({"class":class,"expected_revision":max_u64,"dry_run":true});
    let stale_resolve = json!({"pair":pair,"expected_revision":max_u64});
    assert_eq!(session.apply(SET_PAIR_CLASS, &stale_set).unwrap_err(), CommandError::StaleRevision { current: rev });
    assert_eq!(session.execute(SET_PAIR_CLASS, &stale_set_dry).unwrap_err(), CommandError::StaleRevision { current: rev });
    assert_eq!(session.apply(REMOVE_PAIR_CLASS, &stale_remove).unwrap_err(), CommandError::StaleRevision { current: rev });
    assert_eq!(session.execute(REMOVE_PAIR_CLASS, &stale_remove_dry).unwrap_err(), CommandError::StaleRevision { current: rev });
    assert_eq!(session.execute(RESOLVE_PAIR_CLASS, &stale_resolve).unwrap_err(), CommandError::StaleRevision { current: rev });
    let resolved = session.execute(RESOLVE_PAIR_CLASS, &json!({"pair":pair,"expected_revision":rev,"result_revision":max_u64})).unwrap();
    assert_eq!(resolved["pair_class_resolution"]["stale"], true);

    // 2^64, fractional/exponent tokens, negative, null, and strings are refused as InvalidParams
    // across apply, preview (dry_run), and resolve (both expected_revision and result_revision).
    for raw in ["18446744073709551616", "1.0", "1e0", "1.5", "-1", "null", "\"1\"", "true"] {
        let bad: Value = serde_json::from_str(raw).unwrap();
        let set_args = json!({"class":class,"name":"Next","priority":0,"pairs":[pair],"expected_revision":bad});
        let set_dry = json!({"class":class,"name":"Next","priority":0,"pairs":[pair],"expected_revision":bad,"dry_run":true});
        let rem_args = json!({"class":class,"expected_revision":bad});
        let rem_dry = json!({"class":class,"expected_revision":bad,"dry_run":true});
        let res_exp = json!({"pair":pair,"expected_revision":bad});
        let res_prior = json!({"pair":pair,"expected_revision":rev,"result_revision":bad});
        assert!(matches!(session.apply(SET_PAIR_CLASS, &set_args), Err(CommandError::InvalidParams(_))), "set {raw}");
        assert!(matches!(session.execute(SET_PAIR_CLASS, &set_dry), Err(CommandError::InvalidParams(_))), "set dry {raw}");
        assert!(matches!(session.apply(REMOVE_PAIR_CLASS, &rem_args), Err(CommandError::InvalidParams(_))), "remove {raw}");
        assert!(matches!(session.execute(REMOVE_PAIR_CLASS, &rem_dry), Err(CommandError::InvalidParams(_))), "remove dry {raw}");
        assert!(matches!(session.execute(RESOLVE_PAIR_CLASS, &res_exp), Err(CommandError::InvalidParams(_))), "resolve exp {raw}");
        assert!(matches!(session.execute(RESOLVE_PAIR_CLASS, &res_prior), Err(CommandError::InvalidParams(_))), "resolve prior {raw}");
    }
    assert_eq!(session.revision(), rev);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
    assert_eq!([session.undo.len(), session.redo.len()], history);
}

/// Removing an ordinary net class with explicit `rebind` rewrites referencing pair classes
/// atomically, updates resolved fallback dimensions, round-trips native docs, and restores
/// the original reference and bytes on Undo.
#[test]
fn net_class_remove_rebind_updates_pair_class_reference_and_undoes() {
    let (mut session, pair) = fixture(true);
    apply(&mut session, net_classes::CREATE, json!({"name":"OldClass","rules":{"preferred_track_width_nm":160_000}}));
    apply(&mut session, net_classes::CREATE, json!({"name":"NewClass","rules":{"preferred_track_width_nm":220_000}}));
    let defs = &session.project().unwrap().net_classes().definitions;
    let old_class = defs.iter().find(|class| class.name == "OldClass").unwrap().id;
    let new_class = defs.iter().find(|class| class.name == "NewClass").unwrap().id;
    let pair_class = Uuid::from_u128(1);
    apply(&mut session, SET_PAIR_CLASS, json!({"class":pair_class,"name":"USB","priority":1,"net_class":old_class,"pairs":[pair]}));

    let before_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let before_res = resolve(&mut session, pair, json!({}));
    assert_eq!(before_res["classes"][0]["net_class"], json!(old_class));
    assert_eq!(before_res["width_nm"]["value_nm"], 160_000);
    assert_eq!(before_res["width_nm"]["source"], "net_class");
    assert_eq!(before_res["width_nm"]["winner"], json!(old_class));

    let preview = json!({"class":old_class,"dry_run":true,"expected_revision":session.revision()});
    let references = session.execute(net_classes::REMOVE, &preview).unwrap();
    assert_eq!(references["references"], json!([{"kind":"pair_class","class":pair_class}]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_docs);
    apply(&mut session, net_classes::REMOVE, json!({"class":old_class,"rebind":new_class}));
    assert_eq!(session.project().unwrap().net_classes().pair_classes[0].net_class, Some(new_class));
    let after_res = resolve(&mut session, pair, json!({}));
    assert_eq!(after_res["classes"][0]["net_class"], json!(new_class));
    assert_eq!(after_res["width_nm"]["value_nm"], 220_000);
    assert_eq!(after_res["width_nm"]["source"], "net_class");
    assert_eq!(after_res["width_nm"]["winner"], json!(new_class));

    let rebound_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&rebound_docs).unwrap()).unwrap(), rebound_docs);

    apply(&mut session, "edit.undo", json!({}));
    assert_eq!(session.project().unwrap().net_classes().pair_classes[0].net_class, Some(old_class));
    assert_eq!(session.project().unwrap().net_classes().pair_classes[0].revision, 1);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_docs);
    let undone_res = resolve(&mut session, pair, json!({}));
    assert_eq!(undone_res["width_nm"]["value_nm"], 160_000);
    assert_eq!(undone_res["width_nm"]["winner"], json!(old_class));
    assert_eq!(undone_res["width_nm"]["rule"], json!(old_class));
    assert_eq!(undone_res["width_nm"]["revision"], 1);
}

/// Board minimum clearance and track width act as hard floors for gap, width, neck gap and
/// neck width: a class or override below the floor cannot weaken it and surfaces a conflict.
#[test]
fn pair_board_minimum_floor_prevents_silent_weakening() {
    let (mut session, pair) = fixture(true);
    let class = Uuid::from_u128(1);
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({
            "class": class,
            "name": "Narrow",
            "priority": 5,
            "pairs": [pair],
            "gap_nm": 120_000,
            "width_nm": 100_000,
            "neck_gap_nm": 100_000,
            "neck_width_nm": 90_000,
            "neck_max_length_nm": 300_000
        }),
    );
    let inside = resolve(&mut session, pair, json!({"from_endpoint_nm": 100_000}));
    for field in ["gap_nm", "neck_gap_nm", "effective_gap_nm"] {
        assert_eq!(inside[field]["value_nm"], crate::board::drc::DEFAULT_CLEARANCE_NM, "{field}");
        assert_eq!(inside[field]["source"], "board_minimum", "{field}");
        assert_eq!(inside[field]["conflict"], true, "{field}");
    }
    assert!(inside["gap_nm"]["opinions"].as_array().unwrap().iter().any(|o| o["source"] == "class/default" && o["value_nm"] == 120_000));
    assert!(inside["gap_nm"]["opinions"].as_array().unwrap().iter().any(|o| o["source"] == "board_minimum" && o["value_nm"] == 200_000));
    for field in ["width_nm", "neck_width_nm", "effective_width_nm"] {
        assert_eq!(inside[field]["value_nm"], crate::board::drc::DEFAULT_MIN_TRACK_WIDTH_NM, "{field}");
        assert_eq!(inside[field]["source"], "board_minimum", "{field}");
        assert_eq!(inside[field]["conflict"], true, "{field}");
    }
    assert!(inside["width_nm"]["opinions"].as_array().unwrap().iter().any(|o| o["source"] == "class/default" && o["value_nm"] == 100_000));
    assert!(inside["width_nm"]["opinions"].as_array().unwrap().iter().any(|o| o["source"] == "board_minimum" && o["value_nm"] == 150_000));

    let override_res = resolve(&mut session, pair, json!({"pair_override": {"gap_nm": 80_000}}));
    assert_eq!(override_res["gap_nm"]["value_nm"], crate::board::drc::DEFAULT_CLEARANCE_NM);
    assert_eq!(override_res["gap_nm"]["source"], "board_minimum");
    assert_eq!(override_res["gap_nm"]["conflict"], true);
    assert!(override_res["gap_nm"]["opinions"].as_array().unwrap().iter().any(|o| o["source"] == "pair_override" && o["value_nm"] == 80_000));
}

/// A cross-source neck dimension that exceeds the resolved ordinary dimension exposes a
/// conflict with both contributing sources rather than silently falling back.
#[test]
fn pair_cross_source_neck_contradiction_exposes_conflict() {
    let (mut session, pair) = fixture(false);
    let neck_class = Uuid::from_u128(1);
    let ordinary_class = Uuid::from_u128(2);
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({
            "class": neck_class,
            "name": "NeckOnly",
            "priority": 1,
            "pairs": [pair],
            "neck_gap_nm": 200_000,
            "neck_width_nm": 220_000,
            "neck_max_length_nm": 500_000
        }),
    );
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({
            "class": ordinary_class,
            "name": "OrdinaryOnly",
            "priority": 2,
            "pairs": [pair],
            "gap_nm": 100_000,
            "width_nm": 150_000
        }),
    );
    let inside = resolve(&mut session, pair, json!({"from_endpoint_nm": 200_000}));
    assert_eq!(inside["neck_gap_nm"]["conflict"], true);
    assert_eq!(inside["neck_gap_nm"]["opinions"].as_array().unwrap().len(), 2);
    assert_eq!(inside["effective_gap_nm"]["value_nm"], 100_000);
    assert_eq!(inside["effective_gap_nm"]["conflict"], true);
    assert!(inside["effective_gap_nm"]["opinions"].as_array().unwrap().iter().any(|o| o["rule"] == json!(neck_class)));
    assert!(inside["effective_gap_nm"]["opinions"].as_array().unwrap().iter().any(|o| o["rule"] == json!(ordinary_class)));
    assert_eq!(inside["neck_width_nm"]["conflict"], true);
    assert_eq!(inside["effective_width_nm"]["value_nm"], 150_000);
    assert_eq!(inside["effective_width_nm"]["conflict"], true);

    let outside = resolve(&mut session, pair, json!({"from_endpoint_nm": 600_000}));
    assert_eq!(outside["neck_gap_nm"]["conflict"], true);
    assert_eq!(outside["neck_width_nm"]["conflict"], true);
    assert_eq!(outside["effective_gap_nm"]["value_nm"], 100_000);
    assert_eq!(outside["effective_gap_nm"]["conflict"], false);
}

fn resolve_neck_against_widths(widths: &[i64], neck: i64, floor: Option<i64>) -> Value {
    let (mut session, pair) = fixture(false);
    for (index, width) in widths.iter().enumerate() {
        apply(
            &mut session,
            SET_PAIR_CLASS,
            json!({"class":Uuid::from_u128(index as u128 + 1),"name":format!("Width {index}"),"priority":1,"pairs":[pair],"width_nm":width}),
        );
    }
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({"class":Uuid::from_u128(10),"name":"Neck","priority":1,"pairs":[pair],"neck_width_nm":neck,"neck_max_length_nm":500_000}),
    );
    let catalog = session.project().unwrap().net_classes();
    let ctx =
        PairResolutionContext { board_min_width_nm: floor, board_rule: Some(Uuid::from_u128(20)), from_endpoint_nm: Some(0), ..Default::default() };
    resolve_dimensions(&catalog.pair_classes.iter().collect::<Vec<_>>(), catalog, &ctx)
}

#[test]
fn neck_conflict_reports_only_constraining_width_sources() {
    let tied = resolve_neck_against_widths(&[250_000, 150_000, 175_000], 200_000, None);
    let neck = &tied["neck_width_nm"];
    assert_eq!(neck["conflict"], true);
    assert_eq!(neck["opinions"].as_array().unwrap().len(), 3);
    assert_eq!(neck["opinions"][1]["rule"], json!(Uuid::from_u128(2)));
    assert_eq!(neck["opinions"][2]["rule"], json!(Uuid::from_u128(3)));
    assert_eq!(tied["effective_width_nm"]["opinions"][3]["rule"], json!(Uuid::from_u128(10)));

    let clamped = resolve_neck_against_widths(&[100_000], 200_000, Some(150_000));
    let neck = &clamped["neck_width_nm"];
    assert_eq!(neck["conflict"], true);
    assert_eq!(neck["opinions"][1]["source"], "board_minimum");
    assert_eq!(neck["opinions"][1]["rule"], json!(Uuid::from_u128(20)));
    assert_eq!(clamped["effective_width_nm"]["value_nm"], 150_000);
}

#[test]
fn preference_ties_respect_board_floor_before_neck_comparison() {
    let mixed = resolve_neck_against_widths(&[100_000, 250_000], 150_000, Some(150_000));
    assert_eq!(mixed["width_nm"]["value_nm"], Value::Null);
    assert_eq!(mixed["width_nm"]["conflict"], true);
    assert_eq!(mixed["neck_width_nm"]["conflict"], false);
    assert_eq!(mixed["effective_width_nm"]["value_nm"], 150_000);

    let below = resolve_neck_against_widths(&[100_000, 120_000], 150_000, Some(150_000));
    let width = &below["width_nm"];
    assert_eq!(width["value_nm"], 150_000);
    assert_eq!(width["source"], "board_minimum");
    assert_eq!(width["rule"], json!(Uuid::from_u128(20)));
    assert_eq!(width["conflict"], true);
    assert_eq!(width["opinions"].as_array().unwrap().len(), 3);
    assert_eq!(below["neck_width_nm"]["conflict"], false);
}

/// Pair width and neck width resolve as routing preferences: equal-priority ties stay
/// unresolved (`value_nm: null`, `conflict: true`) instead of picking the larger value.
#[test]
fn pair_width_resolves_as_preference_without_larger_winning_ties() {
    let (mut session, pair) = fixture(false);
    let narrow = Uuid::from_u128(1);
    let wide = Uuid::from_u128(2);
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({
            "class": narrow,
            "name": "Narrow",
            "priority": 1,
            "pairs": [pair],
            "width_nm": 180_000,
            "neck_width_nm": 120_000,
            "neck_max_length_nm": 300_000
        }),
    );
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({
            "class": wide,
            "name": "Wide",
            "priority": 1,
            "pairs": [pair],
            "width_nm": 260_000,
            "neck_width_nm": 160_000,
            "neck_max_length_nm": 300_000
        }),
    );
    let tied = resolve(&mut session, pair, json!({"from_endpoint_nm": 100_000}));
    assert_eq!(tied["width_nm"]["value_nm"], Value::Null);
    assert_eq!(tied["width_nm"]["winner"], Value::Null);
    assert_eq!(tied["width_nm"]["source"], Value::Null);
    assert_eq!(tied["width_nm"]["conflict"], true);
    assert_eq!(tied["width_nm"]["opinions"].as_array().unwrap().len(), 2);
    assert_eq!(tied["neck_width_nm"]["value_nm"], Value::Null);
    assert_eq!(tied["neck_width_nm"]["conflict"], true);
    assert_eq!(tied["effective_width_nm"]["value_nm"], Value::Null);
    assert_eq!(tied["effective_width_nm"]["conflict"], true);

    apply(&mut session, SET_PAIR_CLASS, json!({"class":narrow,"name":"Narrow","priority":2,"pairs":[pair],"width_nm":180_000}));
    let resolved = resolve(&mut session, pair, json!({}));
    assert_eq!(resolved["width_nm"]["value_nm"], 180_000);
    assert_eq!(resolved["width_nm"]["winner"], json!(narrow));
    assert_eq!(resolved["width_nm"]["revision"], 2);
    assert_eq!(resolved["width_nm"]["conflict"], false);
}

/// Cross-source neck contradictions still apply when `neck_width_nm` is an equal-priority
/// preference tie: if every tied neck candidate exceeds the ordinary width, `effective_width_nm`
/// falls back to the ordinary width with `conflict: true` and all contributing sources; on a
/// mixed tie with at least one legal candidate, `effective_width_nm` stays unresolved while still
/// surfacing the contradicting ordinary bound in `opinions`.
#[test]
fn tied_neck_width_reconciles_cross_source_contradictions() {
    let (mut session, pair) = fixture(false);
    let class_a = Uuid::from_u128(1);
    let class_b = Uuid::from_u128(2);
    let class_c = Uuid::from_u128(3);
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({
            "class": class_a,
            "name": "NeckA",
            "priority": 1,
            "pairs": [pair],
            "width_nm": 300_000,
            "neck_width_nm": 250_000,
            "neck_max_length_nm": 500_000
        }),
    );
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({
            "class": class_b,
            "name": "NeckB",
            "priority": 1,
            "pairs": [pair],
            "width_nm": 350_000,
            "neck_width_nm": 300_000,
            "neck_max_length_nm": 500_000
        }),
    );
    apply(&mut session, SET_PAIR_CLASS, json!({"class":class_c,"name":"OrdinaryC","priority":2,"pairs":[pair],"width_nm":200_000}));

    let all_above = resolve(&mut session, pair, json!({"from_endpoint_nm": 100_000}));
    assert_eq!(all_above["neck_width_nm"]["value_nm"], Value::Null);
    assert_eq!(all_above["neck_width_nm"]["conflict"], true);
    let neck_opinions = all_above["neck_width_nm"]["opinions"].as_array().unwrap();
    assert_eq!(neck_opinions.len(), 3);
    assert!(neck_opinions.iter().any(|o| o["rule"] == json!(class_c) && o["value_nm"] == 200_000));
    assert_eq!(all_above["effective_width_nm"]["value_nm"], 200_000);
    assert_eq!(all_above["effective_width_nm"]["winner"], json!(class_c));
    assert_eq!(all_above["effective_width_nm"]["conflict"], true);
    let eff_opinions = all_above["effective_width_nm"]["opinions"].as_array().unwrap();
    assert!(eff_opinions.iter().any(|o| o["rule"] == json!(class_c) && o["value_nm"] == 200_000));
    assert!(eff_opinions.iter().any(|o| o["rule"] == json!(class_a) && o["value_nm"] == 250_000));
    assert!(eff_opinions.iter().any(|o| o["rule"] == json!(class_b) && o["value_nm"] == 300_000));

    let outside = resolve(&mut session, pair, json!({"from_endpoint_nm": 600_000}));
    assert_eq!(outside["neck_width_nm"]["conflict"], true);
    assert!(outside["neck_width_nm"]["opinions"].as_array().unwrap().iter().any(|o| o["rule"] == json!(class_c) && o["value_nm"] == 200_000));
    assert_eq!(outside["effective_width_nm"]["value_nm"], 200_000);
    assert_eq!(outside["effective_width_nm"]["conflict"], false);

    // Lower class_a's neck width below ordinary 200_000 so one tied candidate is legal while
    // class_b (250_000) still contradicts ordinary 200_000.
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({
            "class": class_a,
            "name": "NeckA",
            "priority": 1,
            "pairs": [pair],
            "width_nm": 300_000,
            "neck_width_nm": 150_000,
            "neck_max_length_nm": 500_000
        }),
    );
    apply(
        &mut session,
        SET_PAIR_CLASS,
        json!({
            "class": class_b,
            "name": "NeckB",
            "priority": 1,
            "pairs": [pair],
            "width_nm": 350_000,
            "neck_width_nm": 250_000,
            "neck_max_length_nm": 500_000
        }),
    );

    let mixed = resolve(&mut session, pair, json!({"from_endpoint_nm": 100_000}));
    assert_eq!(mixed["neck_width_nm"]["value_nm"], Value::Null);
    assert_eq!(mixed["neck_width_nm"]["conflict"], true);
    let mixed_neck = mixed["neck_width_nm"]["opinions"].as_array().unwrap();
    assert_eq!(mixed_neck.len(), 3);
    assert!(mixed_neck.iter().any(|o| o["rule"] == json!(class_a) && o["value_nm"] == 150_000));
    assert!(mixed_neck.iter().any(|o| o["rule"] == json!(class_b) && o["value_nm"] == 250_000));
    assert!(mixed_neck.iter().any(|o| o["rule"] == json!(class_c) && o["value_nm"] == 200_000));
    assert_eq!(mixed["effective_width_nm"]["value_nm"], Value::Null);
    assert_eq!(mixed["effective_width_nm"]["winner"], Value::Null);
    assert_eq!(mixed["effective_width_nm"]["conflict"], true);
    let mixed_eff = mixed["effective_width_nm"]["opinions"].as_array().unwrap();
    assert_eq!(mixed_eff.len(), 3);
    assert!(mixed_eff.iter().any(|o| o["rule"] == json!(class_c) && o["value_nm"] == 200_000));
}

/// Resolution reports evaluation status (`unverified` / `unsupported`), per-record rule
/// revisions (including referenced net-class revisions), sources on `max_uncoupled_nm` and
/// `max_skew_nm`, and the pair's `NeedsReview` state after a topology change without blanket
/// class inheritance onto newly split branches.
#[test]
fn pair_resolution_reports_status_revisions_and_needs_review_after_topology_change() {
    let (mut session, pins) = circuit(6, false);
    connect(&mut session, &pins[0], &pins[1]);
    connect(&mut session, &pins[2], &pins[3]);
    let positive = promote(&mut session, &pins[0]);
    let negative = promote(&mut session, &pins[2]);
    let pair = new_pair_id().unwrap();
    apply(&mut session, CREATE_PAIR, json!({"pair":pair,"name":"Signal","positive":positive,"negative":negative}));

    apply(&mut session, net_classes::CREATE, json!({"name":"Signals","rules":{"preferred_track_width_nm":170_000}}));
    let net_class = session.project().unwrap().net_classes().definitions[0].id;
    apply(&mut session, net_classes::UPDATE, json!({"class":net_class,"name":"Signals","rules":{"preferred_track_width_nm":190_000}}));
    assert_eq!(session.project().unwrap().net_classes().get(net_class).unwrap().revision, 2);

    let pair_class = Uuid::from_u128(1);
    let base_args = json!({
        "class": pair_class,
        "name": "HighSpeed",
        "priority": 1,
        "net_class": net_class,
        "gap_nm": 220_000,
        "neck_gap_nm": 180_000,
        "neck_max_length_nm": 400_000,
        "max_uncoupled_nm": 500_000,
        "max_skew_nm": 300_000,
        "pairs": [pair]
    });
    apply(&mut session, SET_PAIR_CLASS, base_args.clone());
    assert_eq!(session.project().unwrap().net_classes().pair_classes[0].revision, 1);
    // No-op edit keeps revision 1.
    apply(&mut session, SET_PAIR_CLASS, base_args.clone());
    assert_eq!(session.project().unwrap().net_classes().pair_classes[0].revision, 1);
    // Real edit increments revision to 2.
    let mut edited = base_args;
    edited["gap_nm"] = json!(240_000);
    apply(&mut session, SET_PAIR_CLASS, edited);
    assert_eq!(session.project().unwrap().net_classes().pair_classes[0].revision, 2);

    // Stored revision 0 or missing revision is rejected on load.
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    for mutate in [
        Box::new(|obj: &mut serde_json::Map<String, Value>| {
            obj.insert("revision".into(), json!(0));
        }) as Box<dyn FnOnce(&mut serde_json::Map<String, Value>)>,
        Box::new(|obj: &mut serde_json::Map<String, Value>| {
            obj.remove("revision");
        }),
    ] {
        let mut docs = saved.clone();
        let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
        mutate(entry["net_classes"]["pair_classes"][0].as_object_mut().unwrap());
        docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        assert!(decode_documents(&docs).is_err());
    }

    let report = resolve(&mut session, pair, json!({}));
    assert_eq!(report["pair_state"], json!({"kind": "active"}));
    assert_eq!(report["needs_review"], false);
    assert_eq!(report["verification"], "unverified");
    assert_eq!(report["unsupported_requirements"], json!(["neck_gap_nm", "neck_max_length_nm", "max_uncoupled_nm", "max_skew_nm"]));
    assert_eq!(report["gap_nm"]["rule"], json!(pair_class));
    assert_eq!(report["gap_nm"]["revision"], 2);
    assert_eq!(report["gap_nm"]["verification"], "unverified");
    assert_eq!(report["width_nm"]["source"], "net_class");
    assert_eq!(report["width_nm"]["rule"], json!(net_class));
    assert_eq!(report["width_nm"]["revision"], 2);
    assert_eq!(report["width_nm"]["verification"], "unverified");
    assert_eq!(report["neck_gap_nm"]["verification"], "unsupported");
    assert_eq!(report["max_uncoupled_nm"]["source"], "class/default");
    assert_eq!(report["max_uncoupled_nm"]["rule"], json!(pair_class));
    assert_eq!(report["max_uncoupled_nm"]["revision"], 2);
    assert_eq!(report["max_uncoupled_nm"]["verification"], "unsupported");
    assert_eq!(report["max_uncoupled_nm"]["opinions"][0]["source"], "class/default");
    assert_eq!(report["max_uncoupled_nm"]["opinions"][0]["rule"], json!(pair_class));
    assert_eq!(report["max_uncoupled_nm"]["opinions"][0]["revision"], 2);
    assert_eq!(report["max_skew_nm"]["source"], "class/default");
    assert_eq!(report["max_skew_nm"]["rule"], json!(pair_class));
    assert_eq!(report["max_skew_nm"]["revision"], 2);
    assert_eq!(report["max_skew_nm"]["verification"], "unsupported");

    // Mutate topology of the positive member net (connect a new pin to it): the net ID survives,
    // the pair becomes NeedsReview, membership stays strictly on that pair, and resolve surfaces it.
    connect(&mut session, &pins[0], &pins[4]);
    let after_topology = resolve(&mut session, pair, json!({}));
    assert_eq!(after_topology["needs_review"], true);
    assert_eq!(after_topology["pair_state"]["kind"], "needs_review");
    assert!(after_topology["pair_state"]["reason"].as_str().is_some_and(|r| !r.is_empty()));
    assert_eq!(session.project().unwrap().net_classes().pair_classes[0].pairs, vec![pair]);

    // Explicit review clears NeedsReview in resolve as well.
    apply(&mut session, UPDATE_PAIR, json!({"pair":pair,"name":"Signal","positive":positive,"negative":negative,"reviewed":true}));
    let reviewed = resolve(&mut session, pair, json!({}));
    assert_eq!(reviewed["needs_review"], false);
    assert_eq!(reviewed["pair_state"], json!({"kind": "active"}));
}

/// Previewing a differential-pair removal that prunes pair-class membership shrinks non-pair
/// bytes in the candidate. Neither synchronous nor prepared preview completion may cache that
/// pruned candidate's inflated pair-row budget onto the unchanged source snapshot.
#[test]
fn pair_removal_preview_pruning_class_membership_does_not_inflate_folder_budget() {
    use crate::{
        CommandError,
        persistence::{MAX_DOCUMENT_BYTES, MAX_DOCUMENTS_BYTES},
        schematic::{Point, TextAlign, fields::Field},
        sheet_text::{DEFAULT_HEIGHT_NM, MAX_TEXTS, Text},
        sheets::CREATE_SHEET,
    };

    let (mut session, pins) = circuit(36, true);
    connect(&mut session, &pins[0], &pins[1]);
    connect(&mut session, &pins[2], &pins[3]);
    connect(&mut session, &pins[4], &pins[5]);
    connect(&mut session, &pins[6], &pins[7]);
    let p1_pos = promote(&mut session, &pins[0]);
    let p1_neg = promote(&mut session, &pins[2]);
    let p2_pos = promote(&mut session, &pins[4]);
    let p2_neg = promote(&mut session, &pins[6]);
    let first = Uuid::from_u128(0x101);
    let second = Uuid::from_u128(0x102);
    apply(&mut session, CREATE_PAIR, json!({"pair":first,"name":"First","positive":p1_pos,"negative":p1_neg}));
    apply(&mut session, CREATE_PAIR, json!({"pair":second,"name":"Second","positive":p2_pos,"negative":p2_neg}));
    let class = Uuid::from_u128(0x201);
    apply(&mut session, SET_PAIR_CLASS, json!({"class":class,"name":"Lane","priority":1,"pairs":[first]}));
    for number in 2..=18 {
        apply(&mut session, CREATE_SHEET, json!({"name":format!("Sheet {number}")}));
    }
    apply(&mut session, "project.rename", json!({"name":"PairCapA"}));

    let mut project = session.project().unwrap().clone();
    let line = "😀".repeat(127);
    let note_text = vec![line.as_str(); 16].join("\n");
    let mut next_id = project.numeric_id_high_water.unwrap_or(0).max(10_000);
    for sheet in Arc::make_mut(&mut project.sheets).iter_mut().skip(1) {
        let mut texts = Vec::with_capacity(MAX_TEXTS);
        for _ in 0..MAX_TEXTS {
            next_id += 1;
            texts.push(Text {
                id: next_id,
                text: note_text.clone(),
                at: Point { x_nm: 0, y_nm: 0 },
                rotation: 0,
                height_nm: DEFAULT_HEIGHT_NM,
                align: TextAlign::Start,
            });
        }
        sheet.texts = Arc::new(texts);
    }
    project.numeric_id_high_water = Some(next_id);
    for component in Arc::make_mut(&mut project.components).values_mut() {
        component.metadata.fields =
            (1..=64).map(|i| (Uuid::from_u128(i).to_string(), Field { name: format!("Test field {i}"), value: String::new() })).collect();
    }
    let base = encode_documents(Arc::new(project.clone())).unwrap();
    let base_total: usize = base.values().map(Vec::len).sum();
    assert!(base_total + 8 < MAX_DOCUMENTS_BYTES, "base folder too large: {base_total}");
    let mut padding = MAX_DOCUMENTS_BYTES - base_total - 8;
    for component in Arc::make_mut(&mut project.components).values_mut() {
        for field in component.metadata.fields.values_mut() {
            let chunk = padding.min(2048 * 4);
            field.value = "😀".repeat(chunk / 4);
            field.value.push_str(["", "x", "λ", "界"][chunk % 4]);
            padding -= chunk;
        }
        component.metadata.validate().unwrap();
    }
    assert_eq!(padding, 0);
    let docs = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(MAX_DOCUMENTS_BYTES - docs.values().map(Vec::len).sum::<usize>(), 8);
    let reopened = decode_documents(&docs).unwrap();
    let instances_path = reopened.instances_document_path().expect("adopted instances document");
    assert!(reopened.part_group_memberships.is_empty());
    assert!(MAX_DOCUMENT_BYTES - docs[&instances_path].len() > 1024 * 1024);
    assert!(MAX_DOCUMENT_BYTES - docs[ENTRY_POINT].len() > 1024 * 1024);
    assert_eq!(reopened.differential_pairs().len(), 2);
    assert_eq!(reopened.net_classes().pair_classes[0].revision, 1);
    assert_eq!(reopened.net_classes().pair_classes[0].pairs, vec![first]);

    let cold_session = || {
        let mut s = Session::default();
        s.open_snapshot(reopened.clone());
        apply(&mut s, "project.rename", json!({"name":"PairCapB"}));
        apply(&mut s, "project.rename", json!({"name":"PairCapC"}));
        apply(&mut s, "edit.undo", json!({}));
        assert!(!s.undo.is_empty() && !s.redo.is_empty());
        s
    };
    let grow_params = |rev: u64, dry_run: bool| {
        let mut params = json!({
            "pair": second,
            "name": "Second0123456789abcdef",
            "positive": p2_pos,
            "negative": p2_neg,
            "expected_revision": rev,
        });
        if dry_run {
            params["dry_run"] = json!(true);
        }
        params
    };
    let run_prepared_err = |s: &Session, command: &str, params: &Value| -> CommandError {
        let mut job = s.prepare_pair_edit(command, params).unwrap();
        while !job.step(256) {}
        match job.take_result() {
            Err(err) => err,
            Ok(_) => panic!("expected {command} preparation to fail"),
        }
    };

    // Baseline without any prior preview: growing the second pair by 16 ASCII bytes exceeds
    // the remaining 8 bytes of the 48 MiB folder cap in both synchronous and prepared paths.
    let mut control = cold_session();
    let control_rev = control.revision();
    let control_snap = control.snapshot().unwrap();
    let control_saved = encode_documents(control_snap.clone()).unwrap();
    assert_eq!(MAX_DOCUMENTS_BYTES - control_saved.values().map(Vec::len).sum::<usize>(), 8);
    let control_history = [control.undo.len(), control.redo.len()];
    let expected_err = control.apply(UPDATE_PAIR, &grow_params(control_rev, false)).unwrap_err();
    assert!(matches!(&expected_err, CommandError::CapExceeded(msg) if msg.contains("size limit")), "{expected_err:?}");
    assert_eq!(run_prepared_err(&control, UPDATE_PAIR, &grow_params(control_rev, false)), expected_err);
    assert_eq!(control.revision(), control_rev);
    assert!(Arc::ptr_eq(&control.snapshot().unwrap(), &control_snap));
    assert_eq!([control.undo.len(), control.redo.len()], control_history);
    assert_eq!(encode_documents(control.snapshot().unwrap()).unwrap(), control_saved);

    // Cold synchronous removal preview prunes class membership while keeping has_pairs=true.
    // The over-limit rename must still fail identically in synchronous and prepared paths.
    let mut sync_session = cold_session();
    let rev = sync_session.revision();
    let snap = sync_session.snapshot().unwrap();
    let saved = encode_documents(snap.clone()).unwrap();
    let history = [sync_session.undo.len(), sync_session.redo.len()];
    let preview = sync_session.execute(REMOVE_PAIR, &json!({"pair":first,"expected_revision":rev,"dry_run":true})).unwrap();
    assert_eq!(preview["pair_change"]["changed"], true);
    assert_eq!(preview["pair_change"]["affected_pair_classes"], json!([class]));
    assert_eq!(sync_session.apply(UPDATE_PAIR, &grow_params(rev, false)).unwrap_err(), expected_err);
    assert_eq!(sync_session.execute(UPDATE_PAIR, &grow_params(rev, true)).unwrap_err(), expected_err);
    assert_eq!(run_prepared_err(&sync_session, UPDATE_PAIR, &grow_params(rev, false)), expected_err);
    assert_eq!(sync_session.revision(), rev);
    assert!(Arc::ptr_eq(&sync_session.snapshot().unwrap(), &snap));
    assert_eq!([sync_session.undo.len(), sync_session.redo.len()], history);
    assert_eq!(encode_documents(sync_session.snapshot().unwrap()).unwrap(), saved);

    // Cold prepared removal preview (`prepare_pair_edit` + `complete_pair_edit`) must likewise
    // leave the unpruned source uncached so both prepared and synchronous renames refuse it.
    let mut prep_session = cold_session();
    let rev = prep_session.revision();
    let snap = prep_session.snapshot().unwrap();
    let saved = encode_documents(snap.clone()).unwrap();
    let history = [prep_session.undo.len(), prep_session.redo.len()];
    let mut preview_job = prep_session.prepare_pair_edit(REMOVE_PAIR, &json!({"pair":first,"expected_revision":rev,"dry_run":true})).unwrap();
    while !preview_job.step(256) {}
    let prepared_preview = preview_job.take_result().unwrap().unwrap();
    assert!(!prepared_preview.is_effectful());
    let preview = prep_session.complete_pair_edit(prepared_preview, false).unwrap();
    assert_eq!(preview["pair_change"]["changed"], true);
    assert_eq!(preview["pair_change"]["affected_pair_classes"], json!([class]));
    assert_eq!(run_prepared_err(&prep_session, UPDATE_PAIR, &grow_params(rev, false)), expected_err);
    assert_eq!(prep_session.apply(UPDATE_PAIR, &grow_params(rev, false)).unwrap_err(), expected_err);
    assert_eq!(prep_session.revision(), rev);
    assert!(Arc::ptr_eq(&prep_session.snapshot().unwrap(), &snap));
    assert_eq!([prep_session.undo.len(), prep_session.redo.len()], history);
    assert_eq!(encode_documents(prep_session.snapshot().unwrap()).unwrap(), saved);
}
