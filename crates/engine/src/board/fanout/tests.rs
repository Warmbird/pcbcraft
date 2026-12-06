use super::*;
use crate::{
    ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_UNIT, SET_FOOTPRINT_TRANSFORM, SET_RULES,
    board::{
        drc::{Kind, tests::outline},
        track::{
            SET_COPPER_LOCKED,
            tests::{copper_layers, view},
        },
        update::INITIALIZE_BASELINE,
    },
    library::sources,
    part_instances::PLACE_PART,
    persistence::encode_documents,
};
use serde_json::json;

const PITCH: i64 = 650_000;
const ROW: i64 = 3_000_000;
const WIDTH: i64 = 220_000;
const DIAMETER: i64 = 420_000;
const DRILL: i64 = 200_000;

/// A synthetic 32-pad QFN: eight 0.65 mm pitch lands on each side, no interior lands.
/// Its dimensions are test inputs, not fabrication recommendations.
fn documents(uneven: bool) -> sources::Documents {
    let names: Vec<_> = (1..=32).map(|n| n.to_string()).collect();
    let pads: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let along = (2 * (i % 8) as i64 - 7) * PITCH / 2;
            let (x_nm, y_nm, width_nm, height_nm) = match i / 8 {
                0 => (along, -ROW, 250_000, 600_000),
                1 => (ROW, along, 600_000, 250_000),
                2 => (along, ROW, 250_000, 600_000),
                _ => (-ROW, along, 600_000, 250_000),
            };
            let y_nm = match (uneven, i) {
                (true, 0) => y_nm + 3,
                (true, 1) => 0,
                (true, 8) => -ROW,
                _ => y_nm,
            };
            json!({"number":name,"center":{"x_nm":x_nm,"y_nm":y_nm},"width_nm":width_nm,"height_nm":height_nm,
            "rotation":0,"shape":"rectangle","copper":"component_side"})
        })
        .collect();
    let units: Vec<_> = names
        .chunks(8)
        .enumerate()
        .map(|(i, row)| {
            let pins: Vec<_> = row.iter().enumerate().map(|(j, name)| json!({"terminal":name,"at_nm":[0,(j as i64 - 4)*1_270_000]})).collect();
            json!({"id":format!("u{}",i+1),"drawing":[{"type":"rect","min_nm":[-1_270_000,-6_350_000],"max_nm":[1_270_000,5_080_000]}],"pins":pins})
        })
        .collect();
    let terminals: Vec<_> = names.iter().map(|name| json!({"id":name,"electrical_type":"passive"})).collect();
    let mapping: serde_json::Map<_, _> = names.iter().map(|name| (name.clone(), json!([name]))).collect();
    let source = json!({"kind":"original","reference":"Synthetic peripheral fan-out test","locator":"Original QFN test geometry"});
    let footprint = json!({"format":"pcbcraft-footprint/1","library":"fanout-test","id":"qfn32","revision":1,"name":"QFN-32 fixture",
        "license":"MIT OR Apache-2.0","source":source,"pads":pads,"graphics":[]});
    let symbol = json!({"format":"pcbcraft-symbol/4","id":"qfn32","revision":1,"name":"QFN-32 fixture","reference_prefix":"U",
        "default_value":"QFN","terminals":terminals,"units":units});
    let part = json!({"format":"pcbcraft-part/1","library":"fanout-test","id":"qfn32","revision":1,"name":"QFN-32 fixture",
        "license":"MIT OR Apache-2.0","source":source,"symbol":{"library":"fanout-test","id":"qfn32","revision":1},
        "packages":{"qfn":{"name":"QFN","footprint":{"library":"fanout-test","id":"qfn32","revision":1},"mapping":mapping}}});
    [
        ("library.json", json!({"format":"pcbcraft-library/1","id":"fanout-test","name":"Peripheral test","license":"MIT OR Apache-2.0"})),
        ("symbols/qfn32.json", symbol),
        ("footprints/qfn32.json", footprint),
        ("parts/qfn32.json", part),
    ]
    .into_iter()
    .map(|(path, record)| (path.to_owned(), record.to_string()))
    .collect()
}

/// Apply a shared fixture command at the current revision.
fn apply(s: &mut Session, id: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(id, &params).unwrap();
}

/// Place two packages and connect corresponding pins by 32 separate straight schematic wires.
/// `used` controls how many terminals acquire intended nets; all 32 still have physical lands.
fn fixture(used: usize, layers: u64) -> (Session, String) {
    fixture_with(used, layers, false)
}

/// Retain electrically identical terminals for an uneven/inner/ambiguous geometry variant.
fn fixture_with(used: usize, layers: u64, uneven: bool) -> (Session, String) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let loaded = s.execute(sources::LOAD, &json!({"source":"fanout-test","documents":documents(uneven)})).unwrap();
    assert_eq!(loaded.as_array().unwrap().iter().find(|source| source["source"] == "fanout-test").unwrap()["problems"], json!([]));
    let part = s.execute(sources::RESOLVE_PART, &json!({"library":"fanout-test","definition":"qfn32","definition_revision":1})).unwrap();
    let mut symbols: [Vec<String>; 2] = Default::default();
    for (copy, symbols) in symbols.iter_mut().enumerate() {
        let x = copy as i64 * 25_400_000;
        apply(
            &mut s,
            PLACE_PART,
            json!({"library":"fanout-test","definition":"qfn32","definition_revision":1,
            "definition_digest":part["digest"],"x_nm":x,"y_nm":0}),
        );
        let symbol = s.project().unwrap().symbols().last().unwrap();
        let component = symbol.component_id();
        symbols.push(symbol.id());
        for i in 1..4 {
            apply(&mut s, PLACE_UNIT, json!({"component":component,"unit":format!("u{}",i+1),"x_nm":x,"y_nm":i*20_320_000}));
            symbols.push(s.project().unwrap().symbols().last().unwrap().id());
        }
        apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":copy as i64*15_000_000,"y_nm":0}));
    }
    for i in 0..used {
        let pin = (i + 1).to_string();
        apply(&mut s, CONNECT_PINS, json!({"from":{"symbol":symbols[0][i/8],"terminal":pin},"to":{"symbol":symbols[1][i/8],"terminal":pin}}));
    }
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":layers,"resolve_existing_footprints":true}));
    apply(&mut s, INITIALIZE_BASELINE, json!({}));
    let rules = crate::board::rules::Values {
        preferred_track_width_nm: WIDTH,
        preferred_via_diameter_nm: DIAMETER,
        preferred_via_drill_nm: DRILL,
        ..Default::default()
    };
    let board = view(&s).target.board;
    apply(&mut s, SET_RULES, json!({"board":board,"rules":rules}));
    let footprint = view(&s).footprints().find(|footprint| footprint.position.x_nm == 0).unwrap().id;
    (s, footprint)
}

/// Read/write fan-out arguments always address an explicit board and current revision.
fn request(s: &Session, footprint: &str) -> Value {
    json!({"board":view(s).target.board,"footprint":footprint,"expected_revision":s.revision()})
}

/// The real shared command previews all 32 dog-bones, applies once without altering a locked
/// track, and produces pad-to-via connectivity with no new DRC finding.
#[test]
fn qfn32_fans_every_pad_with_rule_dimensions_and_one_undo() {
    let (mut s, footprint) = fixture(32, 2);
    outline(&mut s);
    let front = copper_layers(&s)[0];
    let back = copper_layers(&s)[1];
    apply(&mut s, ADD_TRACKS, json!({"layer":front,"points":[{"x_nm":6_000_000,"y_nm":6_000_000},{"x_nm":8_000_000,"y_nm":6_000_000}]}));
    let id = view(&s).tracks()[0].id;
    let board = view(&s).target.board;
    apply(&mut s, SET_COPPER_LOCKED, json!({"board":board,"tracks":[id],"locked":true}));
    let locked = view(&s).tracks()[0].clone();
    let baseline = view(&s).check_design(view(&s).effective_rules().values);
    assert!(baseline.counts.keys().all(|kind| *kind == Kind::Unconnected), "{baseline:?}");
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let mut args = request(&s, &footprint);
    let preview = s.execute(FANOUT, &args).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview, s.execute(FANOUT, &args).unwrap());
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let pads = preview["fanout"]["pads"].as_object().unwrap();
    assert_eq!(pads.len(), 32);
    for pad in pads.values() {
        assert_eq!(pad["state"], "fanned", "{pad}");
        assert_eq!(pad["detail"]["width_nm"], WIDTH);
        assert_eq!(pad["detail"]["via_diameter_nm"], DIAMETER);
        assert_eq!(pad["detail"]["via_drill_nm"], DRILL);
        let via = &pad["detail"]["via_at"];
        assert!(via["x_nm"].as_i64().unwrap().abs().max(via["y_nm"].as_i64().unwrap().abs()) > ROW + 300_000 + DIAMETER / 2);
    }
    args["dry_run"] = json!(false);
    let applied = s.execute(FANOUT, &args).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["fanout"], preview["fanout"]);
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(view(&s).tracks().len(), 33);
    assert_eq!(view(&s).vias().len(), 32);
    assert_eq!(view(&s).tracks().iter().find(|track| track.id == id), Some(&locked));
    let copper = view(&s).copper().unwrap();
    let query = s.clearance_query_with_rules(view(&s).target, &json!({})).unwrap();
    for (pin, pad) in pads {
        let at: Point = serde_json::from_value(pad["detail"]["via_at"].clone()).unwrap();
        let via = view(&s).vias().iter().find(|via| via.at == at).unwrap();
        assert_eq!(copper.vias[&via.id], copper.pads[&(footprint.clone(), pin.clone())]);
        let via_object = query.objects().iter().find(|object| object.name == via.id.to_string()).unwrap();
        assert!(via_object.layers.contains(&front) && via_object.layers.contains(&back));
    }
    let checked = view(&s).check_design(view(&s).effective_rules().values);
    // Dog-bones reach the opposite side; they do not route the other package, so the airwires remain.
    assert_eq!(checked.violations, baseline.violations);
    assert_eq!(checked.counts, baseline.counts);
    let mut repeat = request(&s, &footprint);
    repeat["dry_run"] = json!(false);
    let repeat = s.execute(FANOUT, &repeat).unwrap();
    assert_eq!(repeat["applied"], false);
    assert_eq!(s.revision(), revision + 1);
    assert!(repeat["fanout"]["pads"].as_object().unwrap().values().all(|pad| *pad == json!({"state":"skipped","detail":"already_routed"})));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A crossed exit is reported, and a pad without an intended net is never edited.
#[test]
fn fanout_reports_blocked_and_unused_pads_on_rotated_bottom_part() {
    let (mut s, footprint) = fixture(1, 2);
    outline(&mut s);
    apply(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":0,"y_nm":0,"rotation":90,"side":"back"}));
    let back = copper_layers(&s)[1];
    let mut args = request(&s, &footprint);
    let preview = s.execute(FANOUT, &args).unwrap();
    let candidate = &preview["fanout"]["pads"]["1"]["detail"];
    assert_eq!(candidate["layer"], json!(back));
    let at: Point = serde_json::from_value(candidate["via_at"].clone()).unwrap();
    let from: Point = serde_json::from_value(candidate["from"].clone()).unwrap();
    assert!(at.x_nm.abs() > from.x_nm.abs());
    // Cross all three outgoing stubs at the nearest via center, beyond the pad's copper.
    let x = at.x_nm;
    apply(&mut s, ADD_TRACKS, json!({"layer":back,"points":[{"x_nm":x,"y_nm":at.y_nm-400_000},{"x_nm":x,"y_nm":at.y_nm+400_000}]}));
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let state = (s.revision(), s.undo.len(), s.redo.len());
    args = request(&s, &footprint);
    args["dry_run"] = json!(false);
    let blocked = s.execute(FANOUT, &args).unwrap();
    assert_eq!(blocked["fanout"]["pads"]["1"], json!({"state":"skipped","detail":"copper_clearance"}));
    assert_eq!(blocked["fanout"]["pads"]["2"], json!({"state":"skipped","detail":"no_net"}));
    assert_eq!(blocked["applied"], false);
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), state);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Missing authority, a missing outline and an unsupported stack fail before any board edit.
#[test]
fn fanout_refuses_stale_or_unsupported_boards_without_history_changes() {
    let (mut s, footprint) = fixture(1, 2);
    let before = s.snapshot().unwrap();
    let (revision, undo, redo) = (s.revision(), s.undo.len(), s.redo.len());
    let mut args = request(&s, &footprint);
    args["dry_run"] = json!(false);
    assert!(s.execute(FANOUT, &args).unwrap_err().to_string().contains("closed Board Outline"));
    args["expected_revision"] = json!(revision - 1);
    assert!(matches!(s.execute(FANOUT, &args), Err(CommandError::StaleRevision { current }) if current == revision));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision, undo, redo));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let (mut four, footprint) = fixture(1, 4);
    outline(&mut four);
    let before = four.snapshot().unwrap();
    let state = (four.revision(), four.undo.len(), four.redo.len());
    for dry_run in [true, false] {
        let mut args = request(&four, &footprint);
        args["dry_run"] = json!(dry_run);
        assert!(four.execute(FANOUT, &args).unwrap_err().to_string().contains("exactly two copper layers"));
        assert_eq!((four.revision(), four.undo.len(), four.redo.len()), state);
        assert!(Arc::ptr_eq(&before, &four.snapshot().unwrap()));
    }
}

/// A 3 nm recess stays eligible; an interior land and a two-sided corner do not.
#[test]
fn fanout_accepts_uneven_outer_row_but_not_inner_or_corner_pads() {
    let (mut s, footprint) = fixture_with(9, 2, true);
    outline(&mut s);
    let mut args = request(&s, &footprint);
    let preview = s.execute(FANOUT, &args).unwrap();
    let pads = &preview["fanout"]["pads"];
    assert_eq!(pads["1"]["state"], "fanned", "{pads}");
    for id in ["2", "9"] {
        assert_eq!(pads[id], json!({"state":"skipped","detail":"unsupported_pad"}));
    }
    args["dry_run"] = json!(false);
    assert_eq!(s.execute(FANOUT, &args).unwrap()["fanout"], preview["fanout"]);
}

/// Leave exactly one native byte by adding historical labels without adding geometry. Preview
/// and Apply agree on refusal, including the shared canonical writer's byte framing.
#[test]
fn fanout_preview_and_apply_refuse_exact_native_byte_boundary() {
    use crate::persistence::{MAX_DOCUMENT_BYTES, decode_documents};
    let (mut s, footprint) = fixture(32, 2);
    outline(&mut s);
    let mut project = s.project().unwrap().clone();
    let path = project.board_document_path().unwrap();
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap()[&path].len();
    let mut remaining = MAX_DOCUMENT_BYTES - bytes - 1;
    let board = Arc::make_mut(&mut project.board);
    let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
    let suffix = "🟦".repeat(180);
    let mut names = baseline.nets.iter_mut().filter(|net| net.terminals.len() >= 2).map(|net| &mut net.names).collect::<Vec<_>>();
    let count = names.len();
    for i in 0.. {
        let names = &mut names[i % count];
        let name = format!("budget-{i:05}-{suffix}");
        let framing = if names.is_empty() { 2 } else { 3 };
        if name.len() + framing > remaining {
            for j in 0usize.. {
                if remaining == 0 {
                    break;
                }
                let framing = if names.is_empty() { 2 } else { 3 };
                if remaining <= framing {
                    names.last_mut().unwrap().push_str(&"x".repeat(remaining));
                    break;
                }
                let payload = (remaining - framing).min(180);
                let pad = if payload >= 3 { format!("z{j:02}{}", "x".repeat(payload - 3)) } else { format!("z{}", "x".repeat(payload - 1)) };
                remaining -= pad.len() + framing;
                names.push(pad);
            }
            break;
        }
        remaining -= name.len() + framing;
        names.push(name);
    }
    let saved = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(saved[&path].len(), MAX_DOCUMENT_BYTES - 1);
    s.open_snapshot(decode_documents(&saved).unwrap());
    let snapshot = s.snapshot().unwrap();
    let state = (s.revision(), s.undo.len(), s.redo.len());
    let mut args = request(&s, &footprint);
    let preview = s.execute(FANOUT, &args).unwrap_err();
    args["dry_run"] = json!(false);
    assert_eq!(s.execute(FANOUT, &args).unwrap_err(), preview);
    assert!(preview.to_string().contains("board document exceeds the 16 MiB limit"), "{preview}");
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), state);
}

/// Cold worker rehearsal on the maintainer's editor-scale track and via counts, with disjoint
/// background copper. Count and time actual calls to the job scheduler, not fixture construction.
#[test]
fn fanout_large_board_preview_runs_across_bounded_worker_steps() {
    use std::{
        io::Write,
        time::{Duration, Instant},
    };
    let (mut s, footprint) = fixture(32, 2);
    outline(&mut s);
    let layer = copper_layers(&s)[0];
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let site = |i: i64, y: i64| Point { x_nm: 100_000_000 + (i % 256) * 2_000_000, y_nm: y + (i / 256) * 2_000_000 };
    board.tracks = (0..10_000)
        .map(|i| {
            let start = site(i, 100_000_000);
            Track {
                id: Uuid::from_u128((i + 1) as u128),
                locked: false,
                layer,
                width_nm: WIDTH,
                start,
                end: Point { x_nm: start.x_nm + 300_000, ..start },
            }
        })
        .collect();
    board.vias = (0..8192)
        .map(|i| Via {
            id: Uuid::from_u128((i + 10_001) as u128),
            net_assignment: None,
            locked: false,
            at: site(i, 250_000_000),
            diameter_nm: DIAMETER,
            drill_nm: DRILL,
            test_points: Default::default(),
        })
        .collect();
    s.open_snapshot(Arc::new(project));
    let before = s.snapshot().unwrap();
    let state = (s.revision(), s.undo.len(), s.redo.len());
    let args = request(&s, &footprint);
    let start = Instant::now();
    let mut job = s.prepare_copper_edit(FANOUT, &args).unwrap();
    let admission = start.elapsed();
    let mut longest = Duration::ZERO;
    let mut batches = 0;
    loop {
        let batch = Instant::now();
        let done = job.step(256);
        longest = longest.max(batch.elapsed());
        batches += 1;
        assert!(batches <= 32_768, "preview did not finish within the fixture work bound");
        if done {
            break;
        }
    }
    let prepared = job.take_result().unwrap().unwrap();
    assert!(!prepared.is_effectful());
    let (_, report) = s.commit_copper_edit_with_report(prepared).unwrap();
    let report = report.unwrap();
    assert!(report["fanout"]["pads"].as_object().unwrap().values().all(|pad| pad["state"] == "fanned"));
    assert!(batches >= (10_000 + 8192) / 256 + 32, "{batches} did not batch source objects and pad probes");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), state);
    // Use the real stream so the guarded runner retains measurements from passing tests.
    writeln!(std::io::stderr().lock(),
        "fan-out preview: 10000 tracks, 8192 vias, 64 lands, 32 target pads; scheduler budget 256; batches={batches}; admission={admission:?}; max_batch={longest:?}; total={:?}",
        start.elapsed()
    ).unwrap();
}

/// A read-only session may finish the checked preview but cannot queue an Apply or report any edit.
#[test]
fn read_only_fanout_is_preview_only_at_each_engine_entry() {
    let (mut s, footprint) = fixture(1, 2);
    outline(&mut s);
    let snapshot = s.snapshot().unwrap();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(snapshot);
    let before = reader.snapshot().unwrap();
    let state = (reader.revision(), reader.undo.len(), reader.redo.len());
    let mut args = request(&reader, &footprint);
    let preview = reader.execute(FANOUT, &args).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["fanout"]["pads"]["1"]["state"], "fanned");
    for dry_run in [json!(false), json!("true"), Value::Null] {
        args["dry_run"] = dry_run;
        assert!(matches!(reader.execute(FANOUT, &args), Err(CommandError::OutOfScope { .. })));
        assert!(matches!(reader.apply(FANOUT, &args), Err(CommandError::OutOfScope { .. })));
        assert!(matches!(reader.prepare_copper_edit(FANOUT, &args), Err(CommandError::OutOfScope { .. })));
    }
    assert!(Arc::ptr_eq(&before, &reader.snapshot().unwrap()));
    assert_eq!((reader.revision(), reader.undo.len(), reader.redo.len()), state);
}

/// Build a synthetic peripheral N-pad footprint (4 * per_side + extra pads) and two placed parts.
fn sized_documents(total_pads: usize) -> sources::Documents {
    let per_side = total_pads / 4;
    let pitch = 650_000i64;
    let half_span = (per_side as i64 * pitch) / 2 + 2_000_000;
    let names: Vec<_> = (1..=total_pads).map(|n| n.to_string()).collect();
    let pads: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let side = (i / per_side).min(3);
            let slot = i - side * per_side;
            let along = (2 * slot as i64 - per_side as i64 + 1) * pitch / 2;
            let (x_nm, y_nm, width_nm, height_nm) = match side {
                0 => (along, -half_span, 250_000, 600_000),
                1 => (half_span, along, 600_000, 250_000),
                2 => (along, half_span, 250_000, 600_000),
                _ => (-half_span, along, 600_000, 250_000),
            };
            let (x_nm, y_nm) = if i >= per_side * 4 { (0, 0) } else { (x_nm, y_nm) };
            json!({"number":name,"center":{"x_nm":x_nm,"y_nm":y_nm},"width_nm":width_nm,"height_nm":height_nm,
            "rotation":0,"shape":"rectangle","copper":"component_side"})
        })
        .collect();
    let units: Vec<_> = names
        .chunks(8)
        .enumerate()
        .map(|(i, row)| {
            let pins: Vec<_> = row.iter().enumerate().map(|(j, name)| json!({"terminal":name,"at_nm":[0,(j as i64 - 4)*1_270_000]})).collect();
            json!({"id":format!("u{}",i+1),"drawing":[{"type":"rect","min_nm":[-1_270_000,-6_350_000],"max_nm":[1_270_000,5_080_000]}],"pins":pins})
        })
        .collect();
    let terminals: Vec<_> = names.iter().map(|name| json!({"id":name,"electrical_type":"passive"})).collect();
    let mapping: serde_json::Map<_, _> = names.iter().map(|name| (name.clone(), json!([name]))).collect();
    let source = json!({"kind":"original","reference":"Synthetic peripheral fan-out scale test","locator":"Original sized QFN test geometry"});
    let id = format!("qfn{total_pads}");
    let footprint = json!({"format":"pcbcraft-footprint/1","library":"fanout-sized","id":id,"revision":1,"name":"Sized QFN fixture",
        "license":"MIT OR Apache-2.0","source":source,"pads":pads,"graphics":[]});
    let symbol = json!({"format":"pcbcraft-symbol/4","id":id,"revision":1,"name":"Sized QFN fixture","reference_prefix":"U",
        "default_value":"QFN","terminals":terminals,"units":units});
    let part = json!({"format":"pcbcraft-part/1","library":"fanout-sized","id":id,"revision":1,"name":"Sized QFN fixture",
        "license":"MIT OR Apache-2.0","source":source,"symbol":{"library":"fanout-sized","id":id,"revision":1},
        "packages":{"qfn":{"name":"QFN","footprint":{"library":"fanout-sized","id":id,"revision":1},"mapping":mapping}}});
    [
        (
            "library.json".to_owned(),
            json!({"format":"pcbcraft-library/1","id":"fanout-sized","name":"Peripheral sized test","license":"MIT OR Apache-2.0"}),
        ),
        (format!("symbols/{id}.json"), symbol),
        (format!("footprints/{id}.json"), footprint),
        (format!("parts/{id}.json"), part),
    ]
    .into_iter()
    .map(|(path, record)| (path, record.to_string()))
    .collect()
}

/// Build a sized N-pad peripheral fixture with `used` connected nets.
fn sized_fixture(total_pads: usize, used: usize) -> (Session, String) {
    let id = format!("qfn{total_pads}");
    let unit_count = total_pads.div_ceil(8);
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let loaded = s.execute(sources::LOAD, &json!({"source":"fanout-sized","documents":sized_documents(total_pads)})).unwrap();
    assert_eq!(loaded.as_array().unwrap().iter().find(|source| source["source"] == "fanout-sized").unwrap()["problems"], json!([]));
    let part = s.execute(sources::RESOLVE_PART, &json!({"library":"fanout-sized","definition":id,"definition_revision":1})).unwrap();
    let mut symbols: [Vec<String>; 2] = Default::default();
    for (copy, symbols) in symbols.iter_mut().enumerate() {
        let copy_offset = copy as i64 * 25_400_000;
        apply(
            &mut s,
            PLACE_PART,
            json!({"library":"fanout-sized","definition":id,"definition_revision":1,"definition_digest":part["digest"],"x_nm":copy_offset,"y_nm":0}),
        );
        let symbol = s.project().unwrap().symbols().last().unwrap();
        let component = symbol.component_id();
        symbols.push(symbol.id());
        for i in 1..unit_count {
            let ux = (i % 4) as i64 * 60_960_000 + copy_offset;
            let uy = (i / 4) as i64 * 17_780_000;
            apply(&mut s, PLACE_UNIT, json!({"component":component,"unit":format!("u{}",i+1),"x_nm":ux,"y_nm":uy}));
            symbols.push(s.project().unwrap().symbols().last().unwrap().id());
        }
        apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":copy as i64 * 45_000_000,"y_nm":0}));
    }
    for i in 0..used {
        let pin = (i + 1).to_string();
        apply(&mut s, CONNECT_PINS, json!({"from":{"symbol":symbols[0][i/8],"terminal":pin},"to":{"symbol":symbols[1][i/8],"terminal":pin}}));
    }
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut s, INITIALIZE_BASELINE, json!({}));
    let rules = crate::board::rules::Values {
        preferred_track_width_nm: WIDTH,
        preferred_via_diameter_nm: DIAMETER,
        preferred_via_drill_nm: DRILL,
        ..Default::default()
    };
    let board = view(&s).target.board;
    apply(&mut s, SET_RULES, json!({"board":board,"rules":rules}));
    let footprint = view(&s).footprints().find(|footprint| footprint.position.x_nm == 0).unwrap().id;
    (s, footprint)
}

/// Refusals for copper zones and >128-pad footprints leave state untouched, and a pad too close
/// to the closed board outline explicitly reports `board_edge`.
#[test]
fn fanout_refuses_zones_and_over_cap_footprints_and_reports_board_edge() {
    use crate::{ADD_DRAWING, board::zones::ADD_ZONE};

    // 1. Copper zone refusal (both preview and Apply).
    let (mut s, footprint) = fixture(1, 2);
    outline(&mut s);
    let layer = copper_layers(&s)[0];
    let nets = s.project().unwrap().inspect_net_registry().unwrap();
    let target = json!({"kind":"derived","anchor":nets["nets"][0]["anchor"]});
    let zone_pts = [
        json!({"x_nm":10_000_000,"y_nm":10_000_000}),
        json!({"x_nm":14_000_000,"y_nm":10_000_000}),
        json!({"x_nm":14_000_000,"y_nm":14_000_000}),
        json!({"x_nm":10_000_000,"y_nm":14_000_000}),
    ];
    let board = view(&s).target.board;
    apply(&mut s, ADD_ZONE, json!({"board":board,"layer":layer,"target":target,"points":zone_pts}));
    let before = s.snapshot().unwrap();
    let state = (s.revision(), s.undo.len(), s.redo.len());
    for dry_run in [true, false] {
        let mut args = request(&s, &footprint);
        args["dry_run"] = json!(dry_run);
        assert!(s.execute(FANOUT, &args).unwrap_err().to_string().contains("copper zones"));
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), state);
    }

    // 2. 129-pad footprint exceeds MAX_PADS (128).
    let (mut over, footprint) = sized_fixture(129, 1);
    outline(&mut over);
    let before = over.snapshot().unwrap();
    let state = (over.revision(), over.undo.len(), over.redo.len());
    for dry_run in [true, false] {
        let mut args = request(&over, &footprint);
        args["dry_run"] = json!(dry_run);
        assert!(over.execute(FANOUT, &args).unwrap_err().to_string().contains("1–128 pads"));
        assert!(Arc::ptr_eq(&before, &over.snapshot().unwrap()));
        assert_eq!((over.revision(), over.undo.len(), over.redo.len()), state);
    }

    // 3. Tight board outline forces pad 1 (bottom row, y=-3_000_000) to skip with `board_edge`.
    let (mut tight, footprint) = fixture(1, 2);
    let outline_layer = view(&tight).layers().into_iter().find(|l| l.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let tight_pts = [
        json!({"x_nm":-10_000_000,"y_nm":-3_400_000}),
        json!({"x_nm":25_000_000,"y_nm":-3_400_000}),
        json!({"x_nm":25_000_000,"y_nm":10_000_000}),
        json!({"x_nm":-10_000_000,"y_nm":10_000_000}),
    ];
    apply(&mut tight, ADD_DRAWING, json!({"layer":outline_layer,"points":tight_pts,"closed":true}));
    let before = tight.snapshot().unwrap();
    let state = (tight.revision(), tight.undo.len(), tight.redo.len());
    let mut args = request(&tight, &footprint);
    args["dry_run"] = json!(false);
    let res = tight.execute(FANOUT, &args).unwrap();
    assert_eq!(res["applied"], false);
    assert_eq!(res["fanout"]["pads"]["1"], json!({"state":"skipped","detail":"board_edge"}));
    assert!(Arc::ptr_eq(&before, &tight.snapshot().unwrap()));
    assert_eq!((tight.revision(), tight.undo.len(), tight.redo.len()), state);
}

/// 128-pad peripheral footprint inside a 4,096-point Board Outline (16 x 256-vertex polygons):
/// indexed outline checks match exhaustive `allows_copper` and finish in bounded worker steps.
#[test]
fn fanout_128_pad_and_4096_outline_points_uses_indexed_outline_and_bounded_steps() {
    use crate::ADD_DRAWING;
    use std::{
        io::Write,
        time::{Duration, Instant},
    };
    let (mut s, footprint) = sized_fixture(128, 128);
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    // Build one 256-vertex enclosing rectangle plus 15 disjoint 256-vertex cutouts away from the
    // footprint (16 * 256 = 4,096 total outline vertices, the native drawing limit).
    let rect_256 = |x0: i64, y0: i64, x1: i64, y1: i64| -> Vec<Value> {
        let mut pts = Vec::with_capacity(256);
        for i in 0..64 {
            pts.push(json!({"x_nm": x0 + (x1 - x0) * i / 64, "y_nm": y0}));
        }
        for i in 0..64 {
            pts.push(json!({"x_nm": x1, "y_nm": y0 + (y1 - y0) * i / 64}));
        }
        for i in 0..64 {
            pts.push(json!({"x_nm": x1 - (x1 - x0) * i / 64, "y_nm": y1}));
        }
        for i in 0..64 {
            pts.push(json!({"x_nm": x0, "y_nm": y1 - (y1 - y0) * i / 64}));
        }
        pts
    };
    apply(&mut s, ADD_DRAWING, json!({"layer":outline_layer,"points":rect_256(-30_000_000, -30_000_000, 80_000_000, 30_000_000),"closed":true}));
    for k in 0..15i64 {
        let cx = -25_000_000 + k * 6_000_000;
        apply(&mut s, ADD_DRAWING, json!({"layer":outline_layer,"points":rect_256(cx, 22_000_000, cx + 2_000_000, 24_000_000),"closed":true}));
    }
    let outline = view(&s).outline_edges();
    assert_eq!(outline.edges.len(), 4096);
    let tree = outline.edge_tree();

    let args = request(&s, &footprint);
    let start = Instant::now();
    let mut job = s.prepare_copper_edit(FANOUT, &args).unwrap();
    let admission = start.elapsed();
    let mut longest = Duration::ZERO;
    let mut batches = 0;
    loop {
        let batch = Instant::now();
        let done = job.step(256);
        longest = longest.max(batch.elapsed());
        batches += 1;
        assert!(batches <= 32_768);
        if done {
            break;
        }
    }
    let prepared = job.take_result().unwrap().unwrap();
    assert!(!prepared.is_effectful());
    let (_, report) = s.commit_copper_edit_with_report(prepared).unwrap();
    let report = report.unwrap();
    let pads = report["fanout"]["pads"].as_object().unwrap();
    assert_eq!(pads.len(), 128);
    let edge = view(&s).effective_rules().values.edge_clearance_nm;
    for pad in pads.values() {
        assert_eq!(pad["state"], "fanned", "{pad}");
        let from: Point = serde_json::from_value(pad["detail"]["from"].clone()).unwrap();
        let via_at: Point = serde_json::from_value(pad["detail"]["via_at"].clone()).unwrap();
        let track = Contour::segment(from, via_at, WIDTH).unwrap();
        let via = Contour::capsule(via_at, via_at, DIAMETER as f64 / 2.);
        assert_eq!(outline.allows_copper_indexed(&tree, &track, edge), outline.allows_copper(&track, edge));
        assert_eq!(outline.allows_copper_indexed(&tree, &via, edge), outline.allows_copper(&via, edge));
    }
    writeln!(
        std::io::stderr().lock(),
        "fan-out 128-pad/4096-outline preview: 128 target pads, 4096 outline edges; scheduler budget 256; batches={batches}; admission={admission:?}; max_batch={longest:?}; total={:?}",
        start.elapsed()
    )
    .unwrap();
}

/// Footprint rule areas forbidding tracks or vias cause fan-out to stagger to an outer clear row
/// or skip with `rule_area`, leaving zero `Kind::RuleArea` DRC findings.
#[test]
fn fanout_respects_footprint_rule_areas_by_staggering_or_skipping() {
    use crate::{
        ADD_DRAWING,
        board::{
            footprint_rule_area::{Restriction, RuleArea},
            padstack::CopperSelector,
            setup::LayerPurpose,
        },
    };

    let (mut s, footprint) = fixture(4, 2);
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let pts = [
        json!({"x_nm":-10_000_000,"y_nm":-10_000_000}),
        json!({"x_nm":25_000_000,"y_nm":-10_000_000}),
        json!({"x_nm":25_000_000,"y_nm":10_000_000}),
        json!({"x_nm":-10_000_000,"y_nm":10_000_000}),
    ];
    apply(&mut s, ADD_DRAWING, json!({"layer":outline_layer,"points":pts,"closed":true}));

    let initial = s.execute(FANOUT, &request(&s, &footprint)).unwrap();
    let row0 = |pin: &str| -> Point { serde_json::from_value(initial["fanout"]["pads"][pin]["detail"]["via_at"].clone()).unwrap() };
    let (p1, p2, p3, p4) = (row0("1"), row0("2"), row0("3"), row0("4"));
    let spacing = view(&s).effective_rules().values.clearance_nm;
    let step = DIAMETER + spacing + 2;
    let rect = |x0, y0, x1, y1| {
        vec![Point { x_nm: x0, y_nm: y0 }, Point { x_nm: x1, y_nm: y0 }, Point { x_nm: x1, y_nm: y1 }, Point { x_nm: x0, y_nm: y1 }]
    };

    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    for definition in board.definitions.values_mut() {
        Arc::make_mut(definition).rule_areas = vec![
            // Target-owned opposite-layer via keepout over pad 1 row 0 -> staggers pad 1 to row 1.
            RuleArea {
                id: "pad1-row0-vias".into(),
                name: Some("Pad 1 row 0 via keepout".into()),
                boundary: rect(p1.x_nm - 150_000, p1.y_nm - 150_000, p1.x_nm + 150_000, p1.y_nm + 150_000),
                holes: Vec::new(),
                layers: vec![CopperSelector::Opposite],
                disallow: vec![Restriction::Vias],
            },
            // Target-owned mounting-layer track keepout across pad 2 exit -> blocks all 3 rows.
            RuleArea {
                id: "pad2-tracks".into(),
                name: Some("Pad 2 track keepout".into()),
                boundary: rect(p2.x_nm - 150_000, p2.y_nm - 150_000, p2.x_nm + 150_000, p2.y_nm + 150_000),
                holes: Vec::new(),
                layers: vec![CopperSelector::Mounting],
                disallow: vec![Restriction::Tracks],
            },
            // Neighbor-owned via keepout (placed at x=+15mm) covering all 3 rows of pad 3 -> skips pad 3.
            RuleArea {
                id: "pad3-neighbor-vias".into(),
                name: Some("Pad 3 neighbor via keepout".into()),
                boundary: rect(p3.x_nm - 15_000_000 - 150_000, p3.y_nm - 2 * step - 250_000, p3.x_nm - 15_000_000 + 150_000, p3.y_nm + 150_000),
                holes: Vec::new(),
                layers: vec![CopperSelector::Mounting],
                disallow: vec![Restriction::Vias],
            },
            // Opposite-layer tracks-only keepout under pad 4 -> does not block front track or through-via.
            RuleArea {
                id: "pad4-back-tracks".into(),
                name: Some("Pad 4 opposite track keepout".into()),
                boundary: rect(p4.x_nm - 150_000, p4.y_nm - 150_000, p4.x_nm + 150_000, p4.y_nm + 150_000),
                holes: Vec::new(),
                layers: vec![CopperSelector::Opposite],
                disallow: vec![Restriction::Tracks],
            },
        ];
    }
    s.open_snapshot(Arc::new(project));

    let baseline = view(&s).check_design(view(&s).effective_rules().values);
    assert!(!baseline.violations.iter().any(|v| v.kind == Kind::RuleArea), "{baseline:?}");

    let mut args = request(&s, &footprint);
    let preview = s.execute(FANOUT, &args).unwrap();
    let pads = &preview["fanout"]["pads"];
    assert_eq!(pads["1"]["state"], "fanned", "{pads}");
    assert_eq!(serde_json::from_value::<Point>(pads["1"]["detail"]["via_at"].clone()).unwrap(), Point { x_nm: p1.x_nm, y_nm: p1.y_nm - step });
    assert_eq!(pads["2"], json!({"state":"skipped","detail":"rule_area"}));
    assert_eq!(pads["3"], json!({"state":"skipped","detail":"rule_area"}));
    assert_eq!(pads["4"]["state"], "fanned", "{pads}");
    assert_eq!(serde_json::from_value::<Point>(pads["4"]["detail"]["via_at"].clone()).unwrap(), p4);

    args["dry_run"] = json!(false);
    let applied = s.execute(FANOUT, &args).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["fanout"], preview["fanout"]);
    assert_eq!(view(&s).tracks().len(), 2);
    assert_eq!(view(&s).vias().len(), 2);

    let checked = view(&s).check_design(view(&s).effective_rules().values);
    assert!(!checked.violations.iter().any(|v| v.kind == Kind::RuleArea), "{checked:?}");
    assert_eq!(checked.violations, baseline.violations);
    assert_eq!(checked.counts, baseline.counts);
}

/// Invalid or over-limit footprint rule-area geometry fails with `CommandError::Unavailable`
/// without mutating board state in either preview or Apply mode.
#[test]
fn fanout_propagates_over_limit_footprint_rule_area_geometry() {
    use crate::board::{
        footprint_rule_area::{Restriction, RuleArea},
        padstack::CopperSelector,
    };

    let (mut s, footprint) = fixture(1, 2);
    outline(&mut s);
    let ring: Vec<Point> = (0..250)
        .map(|i| {
            let angle = std::f64::consts::TAU * f64::from(i) / 250.0;
            Point { x_nm: (300_000.0 * angle.cos()).round() as i64, y_nm: (300_000.0 * angle.sin()).round() as i64 }
        })
        .collect();
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    for definition in board.definitions.values_mut() {
        Arc::make_mut(definition).rule_areas = (0..17)
            .map(|i| RuleArea {
                id: format!("area-{i}"),
                name: None,
                boundary: ring.clone(),
                holes: Vec::new(),
                layers: vec![CopperSelector::Mounting],
                disallow: vec![Restriction::Tracks],
            })
            .collect();
    }
    s.open_snapshot(Arc::new(project));

    let before = s.snapshot().unwrap();
    let state = (s.revision(), s.undo.len(), s.redo.len());
    for dry_run in [true, false] {
        let mut args = request(&s, &footprint);
        args["dry_run"] = json!(dry_run);
        let err = s.execute(FANOUT, &args).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(ref msg) if msg.contains("keepout geometry limit")), "{err:?}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), state);
    }
}
