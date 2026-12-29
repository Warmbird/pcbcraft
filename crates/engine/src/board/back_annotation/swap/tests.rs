use super::*;
use crate::{
    ASSIGN_FOOTPRINT, CONNECT_PINS, DELETE_ITEMS, INITIALIZE_UPDATE_BASELINE, MOVE_SYMBOL, PLACE_ASSIGNED_FOOTPRINT, PLACE_FOOTPRINT, PLACE_SYMBOL,
    PLACE_UNIT, PREVIEW_UPDATE, SET_SYMBOL_FIELDS, assert_same_content,
    persistence::{decode_documents, encode_documents},
    schematic::{
        GRID_NM, Terminal,
        swap_groups_tests::{package_with_pad_count, place_with_package, quad_symbol},
    },
};

/// The designated input pair is interchangeable on the pinned quad symbol.
fn pin_swap_params(mut params: Value) -> Value {
    params["kind"] = json!("pin");
    params["from"] = json!("2");
    params["to"] = json!("3");
    params
}

/// Check the precise refusal without publishing a candidate or changing the revision.
fn assert_preview_refused(s: &mut Session, mut params: Value, reason: &str) {
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    params["expected_revision"] = json!(revision);
    let error = s.execute(PREVIEW_SWAP, &params).unwrap_err();
    assert!(matches!(&error, CommandError::Unavailable(message) if message == reason), "{error}");
    assert_eq!(s.revision(), revision);
    assert_eq!((s.undo.len(), s.redo.len()), history);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert!(s.swap_plan.is_none());
}

/// Determine whether a fixture wire touches either exchangeable terminal of the first drawing.
fn touches_pin_pair(wire: &crate::schematic::Wire, symbol: u64) -> bool {
    wire.endpoints().iter().any(|end| matches!(end, WireEndpoint::Terminal(pin) if pin.symbol == symbol && matches!(pin.number(), "2" | "3")))
}

/// Strip out explicit exchanged wire ends so the named-contact fixture tests only coincidence.
fn remove_pin_pair_wires(s: &mut Session) {
    let project = s.project().unwrap();
    let symbol = project.symbols()[0].ordinal;
    let ids = project.wires().iter().filter(|wire| touches_pin_pair(wire, symbol)).map(|wire| wire.id()).collect::<Vec<_>>();
    assert_eq!(ids.len(), 2);
    run(s, DELETE_ITEMS, json!({"items":{"symbols":[],"wires":ids}}));
}

/// The same fixture without the added attachment can preview the same pin pair.
fn assert_pin_preview_without_attachment(s: &Session, params: &Value) {
    let mut control = Session::default();
    control.open_snapshot(s.snapshot().unwrap());
    run(&mut control, INITIALIZE_UPDATE_BASELINE, json!({"board":params["board"]}));
    let report = run(&mut control, PREVIEW_SWAP, pin_swap_params(params.clone()));
    assert_eq!(report["back_annotation_preview"]["changes"][0]["kind"], "pin");
}

/// Use shared commands both to author the fixture and submit the proposal.
fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    if crate::command(command).unwrap().params.iter().any(|param| param.name == "expected_revision") {
        params["expected_revision"] = json!(s.revision());
    }
    s.execute(command, &params).unwrap()
}

/// An original quad amplifier U3 with two placed gates and two distinct peer nets per swap kind.
fn fixture(place_second_gate: bool, initialize: bool) -> (Session, Value) {
    fixture_with_mapping(place_second_gate, initialize, false)
}

/// Optionally route the first interchangeable input to two accepted physical pads.
fn fixture_with_mapping(place_second_gate: bool, initialize: bool, multipad: bool) -> (Session, Value) {
    fixture_with_symbol(&quad_symbol(), place_second_gate, initialize, multipad)
}

/// Exercise changes to the pinned symbol through the same native library loader.
fn fixture_with_symbol(symbol: &Value, place_second_gate: bool, initialize: bool, multipad: bool) -> (Session, Value) {
    let package = package_with_pad_count(if multipad { 15 } else { 14 });
    fixture_with_package(symbol, &package, place_second_gate, initialize, multipad)
}

/// Pin the physical definition before assignment so the accepted package includes its copper groups.
fn fixture_with_package(symbol: &Value, package: &Value, place_second_gate: bool, initialize: bool, multipad: bool) -> (Session, Value) {
    let mut s = Session::default();
    run(&mut s, "project.new", json!({"create_board":true}));
    place_with_package(&mut s, symbol, package);
    let first = s.project().unwrap().symbols()[0].id();
    let part = s.project().unwrap().symbols()[0].component_id();
    run(&mut s, SET_SYMBOL_FIELDS, json!({"symbol":first,"reference":"U3"}));
    if place_second_gate {
        run(&mut s, PLACE_UNIT, json!({"component":part,"unit":"b","x_nm":20*GRID_NM,"y_nm":0}));
    }
    let board = s.project().unwrap().board_target().unwrap().board;
    let mut mapping: serde_json::Map<String, Value> = (1..=14).map(|n| (n.to_string(), json!(n.to_string()))).collect();
    if multipad {
        mapping.insert("2".into(), json!(["2", "15"]));
    }
    run(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"board":board,"component":part,"library":"swap-tests","definition":"quad-package","definition_revision":1,"mapping":mapping}),
    );
    run(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"board":board,"component":part,"x_nm":0,"y_nm":0}));
    let footprint = s.project().unwrap().boards().next().unwrap().footprint_ids().next().unwrap();
    for i in 1..=2 {
        run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":i*20*GRID_NM,"y_nm":20*GRID_NM}));
        let peer = s.project().unwrap().symbols().last().unwrap().id();
        let gate = s.project().unwrap().symbols()[if place_second_gate { i as usize - 1 } else { 0 }].id();
        if i == 1 || place_second_gate {
            run(&mut s, CONNECT_PINS, json!({"from":{"symbol":gate,"terminal":if i == 1 { "1" } else { "4" }},"to":{"symbol":peer,"terminal":"1"}}));
        }
        run(&mut s, CONNECT_PINS, json!({"from":{"symbol":first,"terminal":(i+1).to_string()},"to":{"symbol":peer,"terminal":"2"}}));
        run(
            &mut s,
            PLACE_FOOTPRINT,
            json!({"board":board,"symbol":peer,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":i*30_000_000,"y_nm":0}),
        );
    }
    if initialize {
        run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    }
    (s, json!({"board":board,"footprint":footprint,"kind":"gate","from":"a","to":"b"}))
}

/// Add integrated input leads without moving the wire attachment points.
fn input_lead() -> Value {
    json!({"orientation":"right","length_nm":GRID_NM,"style":"line","show_name":true,"show_number":true,
        "name_height_nm":1_000_000,"number_height_nm":1_000_000})
}

/// Matching terminal positions alone do not preserve the placed artwork.
#[test]
fn gate_swap_refuses_changed_body_or_lead_at_identical_offsets() {
    let mut symbol = quad_symbol();
    symbol["units"][1]["drawing"] = json!([{"type":"line","from_nm":[0,0],"to_nm":[0,GRID_NM]}]);
    let (mut s, params) = fixture_with_symbol(&symbol, true, true, false);
    assert_preview_refused(&mut s, params, "gate roles must have matching body drawings");

    let mut symbol = quad_symbol();
    symbol["units"][1]["pins"][1]["appearance"] = input_lead();
    let (mut s, params) = fixture_with_symbol(&symbol, true, true, false);
    assert_preview_refused(&mut s, params, "gate roles must have matching pin leads");
}

/// A declared input pair can become incompatible on just one placed part.
#[test]
fn pin_and_gate_swaps_check_selected_electrical_types() {
    let mut symbol = quad_symbol();
    symbol["terminals"][1]["name"] = json!("INPUT");
    symbol["terminals"][1]["alternates"] = json!([{"name":"TX","electrical_type":"output"},{"name":"RX","electrical_type":"input"}]);
    for unit in [0, 1] {
        symbol["units"][unit]["pins"][1]["appearance"] = input_lead();
    }
    for function in ["TX", "RX"] {
        let (mut s, gate) = fixture_with_symbol(&symbol, true, false, false);
        let part = s.project().unwrap().symbols()[0].component_id();
        run(&mut s, crate::pin_functions::SET, json!({"target":{"part":part,"terminal":"2"},"function":function}));
        run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":gate["board"]}));
        for params in [pin_swap_params(gate.clone()), gate] {
            if function == "TX" {
                assert_preview_refused(&mut s, params, "exchanged terminals must have matching active electrical types");
            } else {
                let report = run(&mut s, PREVIEW_SWAP, params);
                assert!(report["back_annotation_preview"]["plan_token"].is_string());
            }
        }
    }
}

/// Convert an explicit review result to an Apply request without inventing its authority.
fn approval(report: &Value) -> Value {
    json!({"board":report["back_annotation_preview"]["board"],"plan_token":report["back_annotation_preview"]["plan_token"],"expected_revision":report["revision"]})
}

/// Compare browser and native swap outcomes, allowing each path's fresh capture UUID while
/// checking exact content digests, watermarks, layout, occurrences, registries and documents.
fn assert_browser_matches_native(browser: &Arc<Project>, native: &Arc<Project>) {
    assert_eq!(browser.layout, native.layout);
    assert_eq!(browser.circuit_use, native.circuit_use);
    assert_eq!(browser.has_sheet_occurrences(), native.has_sheet_occurrences());
    assert_eq!(browser.numeric_id_high_water, native.numeric_id_high_water);
    assert_eq!(browser.net_registry, native.net_registry);
    assert_eq!(browser.review_comments, native.review_comments);
    assert_eq!(browser.simulation_setups, native.simulation_setups);
    assert_eq!(browser.erc_waivers, native.erc_waivers);
    assert_eq!(browser.decoupling, native.decoupling);
    let browser_baseline = browser.board.baseline.as_deref().unwrap();
    let native_baseline = native.board.baseline.as_deref().unwrap();
    assert!(!browser_baseline.source.capture_id.is_nil());
    assert!(!native_baseline.source.capture_id.is_nil());
    assert_eq!(browser_baseline.source.content_digest, native_baseline.source.content_digest);
    let mut aligned = browser.as_ref().clone();
    Arc::make_mut(&mut aligned.board).baseline = Some(Arc::new(Baseline {
        source: update::SourceCapture { capture_id: native_baseline.source.capture_id, ..browser_baseline.source.clone() },
        ..browser_baseline.clone()
    }));
    assert_eq!(aligned.board.baseline, native.board.baseline);
    assert_eq!(encode_documents(Arc::new(aligned)).unwrap(), encode_documents(native.clone()).unwrap());
}

/// Mirror the browser host: dispatch is followed by cooperative finalization, not publication.
fn finish_browser(mut job: TerminalSwapJob, response: &str) -> PreparedTerminalSwap {
    job.accept_browser_response(response).unwrap();
    assert!(!job.step(0));
    assert!(job.take_result().unwrap().is_none());
    while !job.step(32) {}
    job.take_result().unwrap().unwrap()
}

/// Evaluate the exact committed JSON Schema contract for `plan_token` without extra crates.
fn matches_plan_token_schema(schema: &Value, text: &str) -> bool {
    let lengths: Vec<(usize, usize)> = schema["anyOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["minLength"].as_u64().unwrap() as usize, entry["maxLength"].as_u64().unwrap() as usize))
        .collect();
    if !lengths.iter().any(|&(min, max)| text.chars().count() >= min && text.chars().count() <= max) {
        return false;
    }
    let is_hex = |part: &str, len: usize| part.len() == len && part.bytes().all(|byte| byte.is_ascii_hexdigit());
    let is_hyphenated = |part: &str| {
        let mut sections = part.split('-');
        let ok = sections.next().is_some_and(|s| is_hex(s, 8))
            && sections.next().is_some_and(|s| is_hex(s, 4))
            && sections.next().is_some_and(|s| is_hex(s, 4))
            && sections.next().is_some_and(|s| is_hex(s, 4))
            && sections.next().is_some_and(|s| is_hex(s, 12));
        ok && sections.next().is_none()
    };
    let matches_pattern = is_hex(text, 32)
        || is_hyphenated(text)
        || text.strip_prefix('{').and_then(|rest| rest.strip_suffix('}')).is_some_and(is_hyphenated)
        || (text.len() == 45 && text.get(..9).is_some_and(|prefix| prefix.eq_ignore_ascii_case("urn:uuid:")) && is_hyphenated(&text[9..]));
    let is_nil = text == "00000000000000000000000000000000"
        || text == "00000000-0000-0000-0000-000000000000"
        || text == "{00000000-0000-0000-0000-000000000000}"
        || (text.len() == 45
            && text.get(..9).is_some_and(|prefix| prefix.eq_ignore_ascii_case("urn:uuid:"))
            && &text[9..] == "00000000-0000-0000-0000-000000000000");
    matches_pattern && !is_nil
}

/// Compare the published input vocabulary with real command refusals, and show that both Undo
/// and Redo still contain exactly the same snapshots after the malformed requests.
#[test]
fn terminal_swap_wire_shapes_preserve_exact_undo_history() {
    let (mut s, params) = fixture(true, true);
    let report = run(&mut s, PREVIEW_SWAP, pin_swap_params(params.clone()));
    let apply = approval(&report);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let (undo, redo) = (s.undo.clone(), s.redo.clone());
    let snapshot: Value = serde_json::from_str(include_str!("../../../../../../docs/schemas/command-contracts.json")).unwrap();
    let kind_schema = &snapshot["commands"][PREVIEW_SWAP]["params"]["properties"]["kind"];
    for kind in ["pin", "gate", "package", "", "PIN"] {
        let mut trial = params.clone();
        trial["kind"] = json!(kind);
        trial["expected_revision"] = json!(revision);
        let listed = kind_schema["enum"].as_array().unwrap().contains(&json!(kind));
        assert_eq!(crate::check_params(crate::command(PREVIEW_SWAP).unwrap(), &trial).is_ok(), listed);
        if !listed {
            assert!(matches!(s.execute(PREVIEW_SWAP, &trial), Err(CommandError::InvalidParams(_))));
        }
    }
    let apply_token_schema = &snapshot["commands"][APPLY_SWAP]["params"]["properties"]["plan_token"];
    let cancel_token_schema = &snapshot["commands"][CANCEL_SWAP]["params"]["properties"]["plan_token"];
    assert_eq!(apply_token_schema, cancel_token_schema);
    assert_eq!(apply_token_schema["type"], "string");
    assert_eq!(
        apply_token_schema["anyOf"],
        json!([
            {"minLength": 32, "maxLength": 32},
            {"minLength": 36, "maxLength": 36},
            {"minLength": 38, "maxLength": 38},
            {"minLength": 45, "maxLength": 45}
        ])
    );
    assert_eq!(
        apply_token_schema["pattern"],
        "^([0-9A-Fa-f]{32}|[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}|\\{[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}\\}|[Uu][Rr][Nn]:[Uu][Uu][Ii][Dd]:[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12})$"
    );
    assert_eq!(
        apply_token_schema["not"]["pattern"],
        "^(0{32}|00000000-0000-0000-0000-000000000000|\\{00000000-0000-0000-0000-000000000000\\}|[Uu][Rr][Nn]:[Uu][Uu][Ii][Dd]:00000000-0000-0000-0000-000000000000)$"
    );
    let uuid = Uuid::parse_str(apply["plan_token"].as_str().unwrap()).unwrap();
    let hyphenated = uuid.hyphenated().to_string();
    let simple = uuid.simple().to_string();
    let braced = uuid.braced().to_string();
    let urn_upper = uuid.urn().to_string().to_uppercase();
    let urn_mixed = format!("UrN:UuId:{hyphenated}");
    let trailing_newline = format!("{hyphenated}\n");
    let leading_space = format!(" {hyphenated}");
    let braced_urn = format!("urn:uuid:{braced}");
    let short = simple[..31].to_owned();
    let long = format!("{simple}a");
    let non_hex = format!("g{}", &simple[1..]);
    for token in [
        simple.as_str(),
        hyphenated.as_str(),
        braced.as_str(),
        urn_upper.as_str(),
        urn_mixed.as_str(),
        "",
        "not-a-uuid",
        "00000000000000000000000000000000",
        "00000000-0000-0000-0000-000000000000",
        "{00000000-0000-0000-0000-000000000000}",
        "URN:UUID:00000000-0000-0000-0000-000000000000",
        trailing_newline.as_str(),
        leading_space.as_str(),
        braced_urn.as_str(),
        short.as_str(),
        long.as_str(),
        non_hex.as_str(),
    ] {
        let mut trial = apply.clone();
        trial["plan_token"] = json!(token);
        let schema_ok = matches_plan_token_schema(apply_token_schema, token);
        assert_eq!(crate::check_params(crate::command(APPLY_SWAP).unwrap(), &trial).is_ok(), schema_ok, "apply parity for {token:?}");
        assert_eq!(
            crate::check_params(crate::command(CANCEL_SWAP).unwrap(), &json!({"plan_token": token})).is_ok(),
            schema_ok,
            "cancel parity for {token:?}"
        );
        if !schema_ok {
            assert!(matches!(s.apply(APPLY_SWAP, &trial), Err(CommandError::InvalidParams(_))));
            assert!(matches!(s.execute(CANCEL_SWAP, &json!({"plan_token":token})), Err(CommandError::InvalidParams(_))));
        }
    }
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    for (after, before) in [(&s.undo, &undo), (&s.redo, &redo)] {
        assert_eq!(after.len(), before.len());
        assert!(after.iter().zip(before).all(|(left, right)| left.same_entry(right)));
    }
    let mut apply = apply;
    apply["plan_token"] = json!(urn_upper);
    assert_eq!(s.apply(APPLY_SWAP, &apply).unwrap(), revision + 1);
}

/// Exercise the browser adapter itself, not the synchronous command, at the review's
/// 1,000-placement scale. Late output must not take the newer client's token.
#[test]
fn large_browser_swap_capture_yields_and_matches_native_after_replacement() {
    let (mut s, mut params) = fixture(true, false);
    let original = s.snapshot().unwrap();
    let mut large = original.as_ref().clone();
    let template = original.symbols().last().unwrap();
    let part = &original.components[&template.component];
    let footprint = original.board.footprints().last().unwrap();
    assert_eq!(footprint.library.as_deref(), Some("basic-components"));
    for index in 0..1000u64 {
        let component = 10_000 + index * 3;
        let mut peer = part.clone();
        peer.ordinal = component;
        peer.reference_number = 100 + index as usize;
        peer.reference = format!("R{}", peer.reference_number);
        Arc::make_mut(&mut large.components).insert(component, peer);
        let mut drawing = template.clone();
        drawing.component = component;
        drawing.ordinal = component + 1;
        drawing.position.x_nm = ((index % 40) as i64 - 20) * 10 * GRID_NM;
        drawing.position.y_nm = (50 + (index / 40) as i64 * 8) * GRID_NM;
        Arc::make_mut(&mut large.units).insert((component, drawing.unit.clone()), drawing.ordinal);
        Arc::make_mut(&mut Arc::make_mut(&mut large.sheets)[0].symbols).push(drawing);
        let mut placement = footprint.clone();
        placement.id = component + 2;
        placement.component = component;
        Arc::make_mut(&mut large.board).append(placement).unwrap();
    }
    large.numeric_id_high_water = Some(large.numeric_id_high_water.unwrap_or(0).max(large.highest_id()));
    large.named_graph = Arc::default();
    Arc::make_mut(&mut large.sheets)[0].connectivity = Arc::default();
    // Adopt the exact wire-equivalent representation before comparing the two paths.
    s.open_snapshot(decode_documents(&encode_documents(Arc::new(large)).unwrap()).unwrap());
    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":params["board"]}));
    params["expected_revision"] = json!(s.revision());
    let base = s.snapshot().unwrap();
    let rev = s.revision();
    let mut retired = s.prepare_terminal_swap(&params).unwrap();
    assert!(retired.capture_browser_request(0).unwrap().is_none());
    assert!(retired.capture_browser_request(32).unwrap().is_none());
    let mut successor = s.prepare_terminal_swap(&params).unwrap();
    let capture =
        |job: &mut TerminalSwapJob| (1..1024).find_map(|batches| job.capture_browser_request(32).unwrap().map(|wire| (batches, wire))).unwrap();
    let (batches, request) = capture(&mut successor);
    assert!(batches > 1000 / 32, "large capture must yield repeatedly");
    let foreign = worker::execute(&capture(&mut retired).1).unwrap();
    assert!(successor.accept_browser_response(&foreign).is_err());
    assert!(s.install_terminal_swap_preview(finish_browser(retired, &foreign)).is_err());
    assert!(s.swap_plan.is_none());
    assert!(Arc::ptr_eq(&base, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), rev);
    let response = worker::execute(&request).unwrap();
    assert!(response.len() < 16_384, "browser reply must carry only the swap delta, got {} bytes", response.len());
    let report = s.install_terminal_swap_preview(finish_browser(successor, &response)).unwrap();
    let mut native = Session::default();
    native.open_snapshot(base);
    let expected = run(&mut native, PREVIEW_SWAP, params);
    assert_eq!(report["back_annotation_preview"]["changes"], expected["back_annotation_preview"]["changes"]);
    s.apply(APPLY_SWAP, &approval(&report)).unwrap();
    native.apply(APPLY_SWAP, &approval(&expected)).unwrap();
    assert_browser_matches_native(&s.snapshot().unwrap(), &native.snapshot().unwrap());
}

/// Multi-sheet and unsaved-with-no-connect snapshots must match native after browser swaps
/// without pre-encoding through the persistence codec, and worker decode errors must surface.
#[test]
fn browser_swap_matches_native_on_unsaved_multisheet_with_no_connect_and_reports_worker_errors() {
    use crate::schematic::Point;

    let (mut s, params) = fixture(true, false);
    let root = s.project().unwrap().sheet_target();
    run(&mut s, crate::hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Child","x_nm":-40*GRID_NM,"y_nm":-40*GRID_NM}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    run(&mut s, crate::hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"SIG","direction":"input","x_nm":0,"y_nm":0}));
    let label = s.project().unwrap().for_sheet(child).unwrap().labels[0].id;
    run(&mut s, PLACE_SYMBOL, json!({"sheet":child.id(),"definition":"resistor","x_nm":20*GRID_NM,"y_nm":0}));
    let child_view = s.project().unwrap().for_sheet(child).unwrap();
    let child_symbol = child_view.symbols()[0].id();
    let child_pin = child_view.symbols()[0].terminals()[0];
    let child_label_end = WireEndpoint::Label(label);
    let from = child_view.terminal_position(child_pin).unwrap();
    let to = child_view.endpoint_position(child_label_end).unwrap();
    let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![Point { x_nm: to.x_nm, y_nm: from.y_nm }] } else { vec![] };
    run(
        &mut s,
        crate::DRAW_WIRE,
        json!({"sheet":child.id(),"from":child_pin.inspect(),"to":child_label_end.inspect(),"bends":bends,"auto_heal":false}),
    );
    run(
        &mut s,
        PLACE_FOOTPRINT,
        json!({"sheet":child.id(),"board":params["board"],"symbol":child_symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":90_000_000,"y_nm":0}),
    );
    let root_view = s.project().unwrap().for_sheet(root).unwrap();
    let u3_pin2 = Terminal::from_number(root_view.symbols()[0].ordinal, root_view.symbols()[0].unit_definition(), "2").unwrap();
    let sheet_pin = WireEndpoint::SheetPin(label);
    let from = root_view.terminal_position(u3_pin2).unwrap();
    let to = root_view.endpoint_position(sheet_pin).unwrap();
    let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![Point { x_nm: to.x_nm, y_nm: from.y_nm }] } else { vec![] };
    run(&mut s, crate::DRAW_WIRE, json!({"sheet":root.id(),"from":u3_pin2.inspect(),"to":sheet_pin.inspect(),"bends":bends,"auto_heal":false}));
    let part = s.project().unwrap().symbols()[0].component_id();
    run(&mut s, crate::no_connect::SET, json!({"target":{"part":part,"terminal":"5"},"marked":true}));
    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":params["board"]}));

    // Construct an unsaved in-memory snapshot directly without pre-encoding through the save codec,
    // and populate sheet 2's lazy connectivity cache before the swap.
    let mut unsaved = s.snapshot().unwrap().as_ref().clone();
    unsaved.layout = None;
    unsaved.circuit_use = None;
    unsaved.numeric_id_high_water = None;
    unsaved.net_registry = Arc::default();
    unsaved.net_records_proof = Default::default();
    unsaved.named_graph = Arc::default();
    for sheet in Arc::make_mut(&mut unsaved.sheets) {
        sheet.occurrence_id = None;
        sheet.connectivity = Arc::default();
    }
    let source = update::capture_source(&unsaved).unwrap();
    let choices = update::Baseline::current_choices(&unsaved);
    let baseline = update::Baseline::proposed(&unsaved, &choices, source).unwrap();
    Arc::make_mut(&mut unsaved.board).baseline = Some(Arc::new(baseline));
    unsaved.named_graph = Arc::default();
    for sheet in Arc::make_mut(&mut unsaved.sheets) {
        sheet.connectivity = Arc::default();
    }
    let base = Arc::new(unsaved);
    let _ = base.for_sheet(child).unwrap().connectivity();
    assert!(base.layout.is_none());
    assert!(!base.has_sheet_occurrences());
    assert!(base.numeric_id_high_water.is_none());
    assert!(base.no_connect_count() > 0);
    assert!(base.sheets[1].connectivity.get().is_some());

    let mut browser = Session::default();
    browser.open_snapshot(base.clone());
    let mut native = Session::default();
    native.open_snapshot(base);

    let mut swap_params = pin_swap_params(params);
    swap_params["expected_revision"] = json!(browser.revision());
    let mut job = browser.prepare_terminal_swap(&swap_params).unwrap();
    let request = (1..256).find_map(|_| job.capture_browser_request(32).unwrap()).unwrap();
    let response = worker::execute(&request).unwrap();
    let report = browser.install_terminal_swap_preview(finish_browser(job, &response)).unwrap();
    let expected = run(&mut native, PREVIEW_SWAP, swap_params.clone());
    assert_eq!(report["back_annotation_preview"]["changes"], expected["back_annotation_preview"]["changes"]);

    browser.apply(APPLY_SWAP, &approval(&report)).unwrap();
    native.apply(APPLY_SWAP, &approval(&expected)).unwrap();
    let browser_after = browser.snapshot().unwrap();
    let native_after = native.snapshot().unwrap();
    assert!(native_after.sheets[1].connectivity.get().is_none());
    assert!(browser_after.sheets[1].connectivity.get().is_none());
    assert!(browser_after.layout.is_some());
    assert!(browser_after.has_sheet_occurrences());
    assert!(browser_after.numeric_id_high_water.is_some());
    assert_eq!(browser_after.for_sheet(child).unwrap().connectivity().nets, native_after.for_sheet(child).unwrap().connectivity().nets);
    assert_browser_matches_native(&browser_after, &native_after);

    // Malformed worker requests return an explicit error envelope instead of an empty string.
    let bad_reply = worker::execute("terminal-swap\n{not-json").unwrap();
    assert!(bad_reply.starts_with("terminal-swap-error\n"), "{bad_reply}");
    swap_params["expected_revision"] = json!(browser.revision());
    let mut failing_job = browser.prepare_terminal_swap(&swap_params).unwrap();
    let _ = (1..256).find_map(|_| failing_job.capture_browser_request(32).unwrap()).unwrap();
    let error = failing_job.accept_browser_response(&bad_reply).err().unwrap();
    assert!(!error.contains("EOF while parsing"), "{error}");
}

/// Browser swap worker transport skips embedded 3D STEP models and base64-encodes non-UTF-8
/// packaged project assets so valid projects never fail UTF-8 validation.
#[test]
fn browser_swap_handles_binary_assets_and_skips_step_models() {
    use crate::board::footprint_assets::{Asset, BodyModel, MediaType, Storage};
    use sha2::{Digest, Sha256};

    let (s, params) = fixture(true, true);
    let mut snapshot = s.snapshot().unwrap().as_ref().clone();
    let payloads = Arc::make_mut(&mut snapshot.asset_payloads);
    let binary_asset = b"\x89PNG\r\n\x1a\n\xff\x00\xfe\x80packaged-binary-asset".to_vec();
    let (asset_path, _) = crate::persistence::assets::store(payloads, binary_asset.clone()).unwrap();
    let model_bytes: Arc<[u8]> = Arc::from(include_bytes!("../../../../../geometry/tests/fixtures/step/box.step").as_slice());
    let model_sha = format!("{:x}", Sha256::digest(&model_bytes));
    crate::persistence::assets::insert_model(payloads, &model_sha, model_bytes.clone()).unwrap();
    let model_path = crate::persistence::assets::model_asset_path(&model_sha);
    let key = snapshot.board.footprints()[0].key().unwrap();
    let mut definition = (*snapshot.board.definitions[&key]).clone();
    definition.format = crate::board::definition::CURRENT_FORMAT.into();
    definition.assets.push(Asset {
        id: "body".into(),
        sha256: model_sha,
        path: model_path.clone(),
        media_type: MediaType::Step,
        storage: Storage::Packaged,
    });
    definition.imported_body_models.push(BodyModel {
        asset: Some("body".into()),
        source_path: None,
        offset: None,
        rotation_mdeg: None,
        scale_ppm: None,
        opacity_ppm: None,
        visible: None,
    });
    let definition = Arc::new(definition);
    Arc::make_mut(&mut snapshot.board).definitions.insert(key.clone(), definition.clone());
    if let Some(package) = Arc::make_mut(&mut snapshot.schematic_packages).definitions.get_mut(&key) {
        *package = definition;
    }
    let base = Arc::new(snapshot);
    let previous = base.board.baseline.clone();
    assert_eq!(encode_documents(base.clone()).unwrap()[&model_path], model_bytes.as_ref());

    let mut browser = Session::default();
    browser.open_snapshot(base.clone());
    let mut native = Session::default();
    native.open_snapshot(base);

    let mut swap_params = pin_swap_params(params);
    swap_params["expected_revision"] = json!(browser.revision());
    let mut job = browser.prepare_terminal_swap(&swap_params).unwrap();
    let request = (1..256).find_map(|_| job.capture_browser_request(1).unwrap()).unwrap();
    let wire: Value = serde_json::from_str(request.strip_prefix("terminal-swap\n").unwrap()).unwrap();
    assert!(wire["binary_documents"][&asset_path].is_string());
    // The footprint still names the model; neither document map transports the payload.
    for map in ["documents", "binary_documents"] {
        assert!(wire[map].get(&model_path).is_none());
    }
    let response = worker::execute(&request).unwrap();
    let report = browser.install_terminal_swap_preview(finish_browser(job, &response)).unwrap();
    let expected = run(&mut native, PREVIEW_SWAP, swap_params);
    assert_eq!(report["back_annotation_preview"]["changes"], expected["back_annotation_preview"]["changes"]);

    browser.apply(APPLY_SWAP, &approval(&report)).unwrap();
    native.apply(APPLY_SWAP, &approval(&expected)).unwrap();
    let browser_after = browser.snapshot().unwrap();
    let native_after = native.snapshot().unwrap();
    assert_eq!(browser_after.asset_payload(&asset_path), Some(binary_asset.as_slice()));
    assert_eq!(browser_after.asset_payload(&model_path), Some(model_bytes.as_ref()));
    assert_browser_matches_native(&browser_after, &native_after);
    let saved = encode_documents(browser_after.clone()).unwrap();
    assert_eq!(saved[&model_path], model_bytes.as_ref());
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    // Independent oracle: frame the full native documents, not the borrowed placeholders.
    let mut input = browser_after.as_ref().clone();
    Arc::make_mut(&mut input.board).baseline = previous;
    let mut digest = Sha256::new();
    digest.update(b"pcbcraft-board-source-bundle/1\0");
    for (path, bytes) in encode_documents(Arc::new(input)).unwrap() {
        digest.update((path.len() as u64).to_be_bytes());
        digest.update(path.as_bytes());
        digest.update((bytes.len() as u64).to_be_bytes());
        digest.update(bytes);
    }
    assert_eq!(browser_after.board.baseline.as_ref().unwrap().source.content_digest, format!("{:x}", digest.finalize()));
}

/// Browser preparation must refuse teardrops in O(1) before creating a job or starting capture.
#[test]
fn browser_prepare_refuses_teardrop_boards_immediately() {
    use crate::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP,
        board::{
            setup::LayerPurpose,
            teardrop::{self, Length, Parameters, Record},
        },
        schematic::Point,
    };

    let assert_refused_immediately = |s: &mut Session, mut params: Value, reason: &str| {
        let before = s.snapshot().unwrap();
        let revision = s.revision();
        params["expected_revision"] = json!(revision);
        let error = s.prepare_terminal_swap(&params).err().unwrap();
        assert!(matches!(&error, CommandError::Unavailable(message) if message == reason), "{error}");
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert!(s.swap_request.is_none());
        assert!(s.swap_plan.is_none());
    };

    let (mut s, params) = fixture(true, true);
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"board":params["board"],"copper_layers":2,"resolve_existing_footprints":true}));
    let p = s.project().unwrap();
    let board_view = p.board_view(p.board_target().unwrap()).unwrap();
    let layer = board_view.setup().unwrap().layers().iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let outline = board_view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [
        Point { x_nm: -10_000_000, y_nm: -10_000_000 },
        Point { x_nm: 80_000_000, y_nm: -10_000_000 },
        Point { x_nm: 80_000_000, y_nm: 45_000_000 },
        Point { x_nm: -10_000_000, y_nm: 45_000_000 },
    ];
    run(&mut s, ADD_DRAWING, json!({"board":params["board"],"layer":outline,"points":corners,"closed":true}));
    let at = Point { x_nm: 0, y_nm: 20_000_000 };
    let end = Point { x_nm: 600_000, y_nm: 20_000_000 };
    run(&mut s, ADD_VIA, json!({"board":params["board"],"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000}));
    run(&mut s, ADD_TRACKS, json!({"board":params["board"],"layer":layer,"width_nm":100_000,"points":[at,end]}));
    let p = s.project().unwrap();
    let board_view = p.board_view(p.board_target().unwrap()).unwrap();
    let record = Record {
        id: Uuid::from_u128(0x7ea1),
        via: board_view.vias()[0].id,
        track: board_view.tracks()[0].id,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    run(&mut s, teardrop::EDIT_TEARDROPS, json!({"board":params["board"],"edits":{"add":[record],"remove":[]}}));
    assert_refused_immediately(&mut s, params.clone(), teardrop::UNSUPPORTED);

    let mut teardrop_only = s.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut teardrop_only.board).tracks.clear();
    Arc::make_mut(&mut teardrop_only.board).vias.clear();
    assert_eq!(teardrop_only.board.teardrops.len(), 1);
    s.open_snapshot(Arc::new(teardrop_only));
    assert_refused_immediately(&mut s, params, teardrop::UNSUPPORTED);
}

/// A unique peer terminal proves which electrical group the addressed pad actually belongs to.
fn pad_peer(project: &Project, pad: &str) -> update::TerminalKey {
    let baseline = project.board.baseline.as_deref().unwrap();
    let owner = project.board.footprints()[0].component;
    let package = baseline.components[&owner].package.as_ref().unwrap();
    let terminal = package.mapping.iter().find(|(_, pads)| pads.pads().iter().any(|id| id == pad)).unwrap().0.as_str();
    baseline
        .nets
        .iter()
        .find(|net| net.terminals.iter().any(|item| item.component == owner && item.terminal == terminal))
        .unwrap()
        .terminals
        .iter()
        .find(|item| item.component != owner)
        .unwrap()
        .clone()
}

/// U3 A/B approval swaps the unit labels and physical pad connections, not the geometry or IDs.
/// An already-saved project reopens offline; one Undo restores both sides and the next forward review is empty.
#[test]
fn u3_gate_swap_round_trips_same_board_netlist_and_one_undo() {
    let (s, params) = fixture(true, true);
    let before_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut s = Session::default();
    s.open_snapshot(decode_documents(&before_docs).unwrap());
    let original = s.snapshot().unwrap();
    let forward = run(&mut s, PREVIEW_UPDATE, json!({"board":params["board"]}));
    let report = run(&mut s, PREVIEW_SWAP, params.clone());
    let row = &report["back_annotation_preview"]["changes"][0];
    assert_eq!(row["kind"], "gate");
    assert_eq!(row["reference"], "U3");
    assert_eq!(row["from"], "a");
    assert_eq!(row["to"], "b");
    assert_eq!(row["pads"].as_array().unwrap().len(), 6); // Shared supply stays fixed.
    assert_eq!(row["pads"][0]["pad"], "1");
    assert_eq!(row["pads"][0]["from_terminal"], "4");
    assert!(Arc::ptr_eq(&original, &s.snapshot().unwrap()));
    assert_eq!(s.cached_board_update().unwrap().plan_token.to_string(), forward["board_update_preview"]["plan_token"].as_str().unwrap());
    let rev = s.revision();
    assert_eq!(s.apply(APPLY_SWAP, &approval(&report)).unwrap(), rev + 1);
    let swapped = s.snapshot().unwrap();
    assert!(s.cached_board_update().is_none());
    assert_eq!(swapped.board.footprints(), original.board.footprints());
    for (index, unit) in [(0, "b"), (1, "a")] {
        assert_eq!(swapped.symbols()[index].unit_id(), unit);
        assert_eq!(swapped.symbols()[index].id(), original.symbols()[index].id());
        assert_eq!(swapped.symbols()[index].position, original.symbols()[index].position);
    }
    assert_eq!(pad_peer(&swapped, "1"), pad_peer(&original, "4"));
    assert_eq!(pad_peer(&swapped, "4"), pad_peer(&original, "1"));
    let owner = swapped.board.footprints()[0].component;
    let old_net = original
        .net_registry
        .records
        .iter()
        .find(|record| {
            matches!(record.state, crate::nets::State::Active {}) && record.anchors().any(|anchor| anchor.object == owner && anchor.terminal == "1")
        })
        .unwrap();
    let continued = swapped.net_registry.record(old_net.id).unwrap();
    assert!(matches!(continued.state, crate::nets::State::Active {}));
    assert!(continued.anchors().any(|anchor| anchor.object == owner && anchor.terminal == "4"));
    assert_eq!(continued.class_bindings, old_net.class_bindings);
    run(&mut s, PREVIEW_UPDATE, json!({"board":params["board"]}));
    assert!(s.cached_board_update().unwrap().changes.is_noop());
    let after_docs = encode_documents(swapped.clone()).unwrap();
    let reopened = decode_documents(&after_docs).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), after_docs);
    assert_eq!(reopened.board.baseline, swapped.board.baseline);
    run(&mut s, "edit.undo", json!({}));
    assert_same_content(&original, &s.snapshot().unwrap());
    run(&mut s, "edit.redo", json!({}));
    assert_same_content(&swapped, &s.snapshot().unwrap());
}

/// Deleting either swapped drawing releases its new role, not the role it had before Apply.
#[test]
fn swapped_gate_can_be_deleted_and_replaced_without_reopening() {
    for (deleted, missing, survivor) in [(0, "b", "a"), (1, "a", "b")] {
        let (mut s, params) = fixture(true, true);
        let report = run(&mut s, PREVIEW_SWAP, params);
        s.apply(APPLY_SWAP, &approval(&report)).unwrap();
        let placement = &s.project().unwrap().symbols()[deleted];
        assert_eq!(placement.unit_id(), missing);
        let drawing = placement.id();
        let component = placement.component_id();
        run(&mut s, DELETE_ITEMS, json!({"items":{"symbols":[drawing],"wires":[]}}));
        let before = s.snapshot().unwrap();
        let x_nm = 40 * GRID_NM;
        let duplicate = json!({"component":component,"unit":survivor,"x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()});
        assert!(matches!(s.apply(PLACE_UNIT, &duplicate), Err(CommandError::InvalidParams(message)) if message == "part unit is already placed"));
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        run(&mut s, PLACE_UNIT, json!({"component":component,"unit":missing,"x_nm":x_nm,"y_nm":0}));
        let placements = s.project().unwrap().symbols();
        let mut roles =
            placements.iter().filter(|placement| placement.component_id() == component).map(|placement| placement.unit_id()).collect::<Vec<_>>();
        roles.sort_unstable();
        assert_eq!(roles, ["a", "b"]);
    }
}

/// A pin swap exchanges logical pin roles at fixed drawing slots, preserving every wire path by ID
/// before, after, and across save/reopen without changing the pinned package map or footprint geometry.
#[test]
fn pin_swap_exchanges_pad_peers_without_moving_the_gate() {
    let (mut s, params) = fixture(true, true);
    let params = pin_swap_params(params);
    let before = s.snapshot().unwrap();
    let before_docs = encode_documents(before.clone()).unwrap();
    let wire_paths = |project: &Project| -> BTreeMap<String, Vec<crate::schematic::Point>> {
        project.wires().iter().map(|wire| (wire.id(), project.wire_path(wire))).collect()
    };
    let before_paths = wire_paths(&before);
    let report = run(&mut s, PREVIEW_SWAP, params.clone());
    s.apply(APPLY_SWAP, &approval(&report)).unwrap();
    let after = s.snapshot().unwrap();
    assert_eq!(after.symbols().len(), before.symbols().len());
    for (a, b) in after.symbols().iter().zip(before.symbols()) {
        assert_eq!(
            (a.id(), a.component_id(), a.unit_id(), a.position, a.turns(), a.is_mirrored(), &a.field_layout),
            (b.id(), b.component_id(), b.unit_id(), b.position, b.turns(), b.is_mirrored(), &b.field_layout)
        );
    }
    assert_eq!(after.symbols()[0].pin_slots(), &BTreeMap::from([("2".into(), "3".into()), ("3".into(), "2".into())]));
    assert_eq!(wire_paths(&after), before_paths, "pin swap must preserve every drawn wire path by ID");
    assert_eq!(after.board.footprints(), before.board.footprints());
    assert_eq!(pad_peer(&after, "2"), pad_peer(&before, "3"));
    assert_eq!(pad_peer(&after, "3"), pad_peer(&before, "2"));
    assert_eq!(pad_peer(&after, "1"), pad_peer(&before, "1"));
    run(&mut s, PREVIEW_UPDATE, json!({"board":params["board"]}));
    assert!(s.cached_board_update().unwrap().changes.is_noop());

    // Save/reopen preserves swapped pin slots, exact wire paths, and deterministic bytes.
    let after_docs = encode_documents(after.clone()).unwrap();
    let sheet_path = format!("sheets/{}.json", after.sheet_target().id());
    assert!(String::from_utf8(after_docs[&sheet_path].clone()).unwrap().contains("\"format\": \"pcbcraft-sheet/21\""));
    let reopened = decode_documents(&after_docs).unwrap();
    assert_eq!(wire_paths(&reopened), before_paths, "reopened pin swap must preserve every drawn wire path by ID");
    assert_eq!(pad_peer(&reopened, "2"), pad_peer(&before, "3"));
    assert_eq!(pad_peer(&reopened, "3"), pad_peer(&before, "2"));
    assert_eq!(encode_documents(reopened).unwrap(), after_docs);

    // Swapping back restores identity slots and returns the sheet to its original format.
    let back = run(&mut s, PREVIEW_SWAP, params.clone());
    s.apply(APPLY_SWAP, &approval(&back)).unwrap();
    assert!(s.snapshot().unwrap().symbols()[0].pin_slots().is_empty());
    assert_eq!(wire_paths(s.project().unwrap()), before_paths);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap()[&sheet_path], before_docs[&sheet_path]);
}

/// A Project-only variant cannot strand a placed pin swap outside its declared groups.
#[test]
fn pin_swap_local_symbol_variant_must_keep_active_group() {
    use crate::library::sources::{APPLY_LOCAL_SYMBOL, PREVIEW_LOCAL_SYMBOL};

    let (mut s, params) = fixture(true, true);
    let report = run(&mut s, PREVIEW_SWAP, pin_swap_params(params));
    s.apply(APPLY_SWAP, &approval(&report)).unwrap();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    let placement = &before.symbols()[0];
    let mut draft = crate::authoring::Item::from_symbol(&placement.definition).unwrap();
    draft.name = "Custom quad amplifier".into();
    let compatible = json!({"instances":[placement.component_id()],"item":draft,"expected_revision":revision});
    let mut incompatible = compatible.clone();
    // Retain the gate group and replace only the active pin group with a different legal pair.
    incompatible["item"]["swap_groups"]["pins"] = json!([["5", "6"]]);
    for command in [PREVIEW_LOCAL_SYMBOL, APPLY_LOCAL_SYMBOL] {
        let error = s.execute(command, &incompatible).unwrap_err();
        assert!(matches!(&error, CommandError::InvalidParams(reason) if reason.contains("active pin swaps")), "{error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
        assert_eq!((s.undo.len(), s.redo.len()), history);
    }
    s.execute(PREVIEW_LOCAL_SYMBOL, &compatible).unwrap();
    s.execute(APPLY_LOCAL_SYMBOL, &compatible).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.symbols()[0].definition.name, "Custom quad amplifier");
    assert_eq!(reopened.symbols()[0].pin_slots(), placement.pin_slots());
    assert_eq!(reopened.symbols()[0].pins(), placement.pins());
    assert_eq!(encode_documents(reopened).unwrap(), saved);
}

/// A wired swap and an untouched copy of the same unit need distinct EasyEDA drawings.
#[test]
fn pin_swap_easyeda_keeps_logical_numbers_on_wired_slots() {
    let mut symbol = quad_symbol();
    symbol["units"][0]["pins"][1]["appearance"] = input_lead();
    let (mut s, params) = fixture_with_symbol(&symbol, false, false, false);
    let project = s.project().unwrap();
    let sheet = project.sheet_target().id();
    let first = project.symbols()[0].id();
    let digest = crate::library::sources::symbol_digest(&project.symbols()[0].definition).unwrap();
    let wires = project.wires().iter().map(|wire| wire.id()).collect::<Vec<_>>();
    run(&mut s, DELETE_ITEMS, json!({"items":{"symbols":[],"wires":wires}}));
    run(&mut s, crate::sheets::page::SET_PAGE, json!({"sheet":sheet,"paper":"a4","orientation":"landscape","at":{"x_nm":0,"y_nm":0}}));
    run(&mut s, crate::DRAW_WIRE, json!({"sheet":sheet,"from":{"symbol":first,"terminal":"2"},"to":{"x_nm":-5*GRID_NM,"y_nm":0},"bends":[]}));
    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":params["board"]}));
    let report = run(&mut s, PREVIEW_SWAP, pin_swap_params(params));
    s.apply(APPLY_SWAP, &approval(&report)).unwrap();
    run(
        &mut s,
        PLACE_SYMBOL,
        json!({"library":"swap-tests","definition":"quad-amp","definition_revision":1,"definition_digest":digest,"x_nm":10*GRID_NM,"y_nm":0}),
    );
    let exported = crate::easyeda_export::export_schematic(s.project().unwrap(), "Swapped").unwrap();
    let docs = pcbcraft_easyeda::read_epru(&exported.epru).unwrap().documents;
    let page = docs.iter().find(|doc| doc.doc_type == "SCH_PAGE").unwrap();
    let components = page.rows.iter().filter(|row| row.kind == "COMPONENT" && row.body["partId"] == "Synthetic quad amplifier.1").collect::<Vec<_>>();
    assert_eq!(components.len(), 2);
    let attr = |index: usize, key: &str| {
        &page.rows.iter().find(|row| row.body["parentId"] == components[index].id && row.body["key"] == key).unwrap().body["value"]
    };
    assert_ne!(attr(0, "Symbol"), attr(1, "Symbol"));
    assert_ne!(attr(0, "Device"), attr(1, "Device"));
    for (index, wired_number, other_number) in [(0, "3", "2"), (1, "2", "3")] {
        let drawing = docs.iter().find(|doc| doc.doc_type == "SYMBOL" && attr(index, "Symbol").as_str() == Some(doc.uuid.as_str())).unwrap();
        let pin = |number: &str| {
            let number_row = drawing.rows.iter().find(|r| r.body["key"] == "Pin Number" && r.body["value"] == number).unwrap();
            &drawing.rows.iter().find(|r| r.kind == "PIN" && number_row.body["parentId"] == r.id).unwrap().body
        };
        let lead = pin(wired_number);
        assert_eq!(lead["x"], -5.0);
        assert_eq!(lead["y"], 0.0);
        assert_eq!(lead["length"], 5.0);
        assert_eq!(pin(other_number)["y"], 5.0);
        assert_eq!(pin(other_number)["length"], 0.0);
    }
    let wire = page.rows.iter().find(|row| row.kind == "LINE").unwrap();
    assert_eq!(wire.body["startX"], components[0].body["x"].as_f64().unwrap() - 5.0);
    assert_eq!(wire.body["startY"], components[0].body["y"]);
}

/// Previewing a swap between one marked and one unmarked unwired member reports before/after
/// no-connect intent; cancellation leaves intent unchanged, Apply moves it, and Undo restores it.
#[test]
fn pin_swap_preview_reports_no_connect_changes_and_undo_restores_them() {
    let (mut s, params) = fixture(true, false);
    remove_pin_pair_wires(&mut s);
    let part = s.project().unwrap().symbols()[0].component_id();
    run(&mut s, crate::no_connect::SET, json!({"target":{"part":part,"terminal":"2"},"marked":true}));
    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":params["board"]}));

    let before = s.snapshot().unwrap();
    let swap_params = pin_swap_params(params);
    let report = run(&mut s, PREVIEW_SWAP, swap_params.clone());
    let pads = report["back_annotation_preview"]["changes"][0]["pads"].as_array().unwrap();
    assert_eq!(pads.len(), 2);
    assert_eq!(pads[0]["terminal"], "2");
    assert_eq!(pads[0]["before_no_connect"], true);
    assert_eq!(pads[0]["after_no_connect"], false);
    assert_eq!(pads[1]["terminal"], "3");
    assert_eq!(pads[1]["before_no_connect"], false);
    assert_eq!(pads[1]["after_no_connect"], true);

    // Cancellation leaves authored no-connect intent untouched.
    run(&mut s, CANCEL_SWAP, json!({"plan_token":report["back_annotation_preview"]["plan_token"]}));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert!(s.project().unwrap().components[&s.project().unwrap().symbols()[0].component].no_connects.contains_key("2"));
    assert!(!s.project().unwrap().components[&s.project().unwrap().symbols()[0].component].no_connects.contains_key("3"));

    // Apply moves the marker from terminal 2 to terminal 3 at the same drawing slot; Undo restores it.
    let before_marks: Vec<_> = before.no_connect_appearances().collect();
    assert_eq!(before_marks.len(), 1);
    let report = run(&mut s, PREVIEW_SWAP, swap_params);
    s.apply(APPLY_SWAP, &approval(&report)).unwrap();
    let owner = s.project().unwrap().symbols()[0].component;
    assert!(!s.project().unwrap().components[&owner].no_connects.contains_key("2"));
    assert!(s.project().unwrap().components[&owner].no_connects.contains_key("3"));
    let after_marks: Vec<_> = s.project().unwrap().no_connect_appearances().collect();
    assert_eq!(after_marks.len(), 1);
    assert_eq!(after_marks[0].1, before_marks[0].1, "no-connect marker stays at its fixed drawing slot");

    run(&mut s, "edit.undo", json!({}));
    assert_same_content(&before, &s.snapshot().unwrap());
    assert!(s.project().unwrap().components[&owner].no_connects.contains_key("2"));
    assert!(!s.project().unwrap().components[&owner].no_connects.contains_key("3"));
}

/// Malformed, ungrouped, unplaced, unaccepted and pending requests refuse without altering state.
#[test]
fn swap_refusals_preserve_the_exact_authored_snapshot() {
    for (placed, initialized, field, value, message) in [
        (true, true, "kind", json!("package"), "pin or gate"),
        (true, true, "board", json!(Uuid::nil()), "unknown board"),
        (true, true, "footprint", json!("footprint-99999"), "unknown placed footprint"),
        (true, true, "to", json!("power"), "do not share a gate swap group"),
        (true, true, "to", json!("a"), "two distinct units"),
        (false, true, "to", json!("b"), "place both swap members"),
        (true, false, "to", json!("b"), "initialize the board"),
    ] {
        let (mut s, mut params) = fixture(placed, initialized);
        params[field] = value;
        params["expected_revision"] = json!(s.revision());
        let before = s.snapshot().unwrap();
        let error = s.execute(PREVIEW_SWAP, &params).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert!(s.swap_plan.is_none());
    }
    let (mut s, mut params) = fixture(true, true);
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":40*GRID_NM}));
    params["expected_revision"] = json!(s.revision());
    let before = s.snapshot().unwrap();
    assert!(s.execute(PREVIEW_SWAP, &params).unwrap_err().to_string().contains("pending forward"));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A duplicate displayed designator from an external merge must not reach Apply.
#[test]
fn duplicate_references_block_pin_and_gate_reviews() {
    let (mut s, params) = fixture(true, true);
    let mut project = s.snapshot().unwrap().as_ref().clone();
    let peer = project.symbols().last().unwrap().component;
    Arc::make_mut(&mut project.components).get_mut(&peer).unwrap().reference = "U3".into();
    s.open_snapshot(Arc::new(project));
    for proposal in [params.clone(), pin_swap_params(params)] {
        assert_preview_refused(&mut s, proposal, "resolve duplicate references before proposing a swap");
    }
}

/// A live generated-leg record cannot be carried through a terminal rewrite.
#[test]
fn swap_refuses_to_retarget_a_generated_leg() {
    let (mut s, params) = fixture(true, false);
    remove_pin_pair_wires(&mut s);
    assert_pin_preview_without_attachment(&s, &params);
    let project = s.project().unwrap();
    let gate = &project.symbols()[0];
    let pin = Terminal::from_number(gate.ordinal, gate.unit_definition(), "2").unwrap();
    let at = project.terminal_position(pin).unwrap();
    let definition = s.libraries().latest_symbol("power", "gnd").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    run(
        &mut s,
        PLACE_SYMBOL,
        json!({"library":"power","definition":"gnd","definition_revision":definition.revision(),
            "definition_digest":digest,"x_nm":at.x_nm,"y_nm":at.y_nm}),
    );
    let marker = s.project().unwrap().symbols().last().unwrap().id();
    run(&mut s, MOVE_SYMBOL, json!({"symbol":marker,"x_nm":at.x_nm-8*GRID_NM,"y_nm":at.y_nm}));
    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":params["board"]}));
    let project = s.project().unwrap();
    assert!(
        project
            .generated_legs
            .iter()
            .any(|leg| { project.wires().iter().any(|wire| leg.matches(wire) && wire.endpoints().contains(&WireEndpoint::Terminal(pin))) })
    );
    assert_preview_refused(&mut s, pin_swap_params(params), "remove generated wire attachments before exchanging their terminals");
}

/// A label at a fixed drawing slot stays in place while the swapped logical pin takes its net.
#[test]
fn pin_swap_keeps_coincident_named_label_in_place_and_moves_net() {
    let (mut s, params) = fixture(true, false);
    remove_pin_pair_wires(&mut s);
    assert_pin_preview_without_attachment(&s, &params);
    let project = s.project().unwrap();
    let gate = &project.symbols()[0];
    let pin = Terminal::from_number(gate.ordinal, gate.unit_definition(), "2").unwrap();
    let at = project.terminal_position(pin).unwrap();
    run(&mut s, crate::net_labels::ADD, json!({"name":"FIXED","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":params["board"]}));
    let before = s.snapshot().unwrap();
    let report = run(&mut s, PREVIEW_SWAP, pin_swap_params(params));
    s.apply(APPLY_SWAP, &approval(&report)).unwrap();
    let after = s.snapshot().unwrap();
    assert_eq!(after.net_labels(), before.net_labels());
    let gate = &after.symbols()[0];
    let pin2 = Terminal::from_number(gate.ordinal, gate.unit_definition(), "2").unwrap();
    let pin3 = Terminal::from_number(gate.ordinal, gate.unit_definition(), "3").unwrap();
    let graph = after.electrical_connectivity();
    assert!(graph.net_index_for(pin3).is_some_and(|index| graph.net_names(index).iter().any(|name| name == "FIXED")));
    assert!(graph.net_index_for(pin2).is_none_or(|index| !graph.net_names(index).iter().any(|name| name == "FIXED")));
}

/// A valid, accepted two-pad mapping is not eligible for the single-pad exchange.
#[test]
fn swap_refuses_an_exchanged_terminal_with_two_pads() {
    let (control, control_params) = fixture(true, true);
    assert_pin_preview_without_attachment(&control, &control_params);
    let (mut s, params) = fixture_with_mapping(true, true, true);
    let project = s.project().unwrap();
    let component = project.symbols()[0].component;
    let accepted = project.board.baseline.as_deref().unwrap();
    let package = accepted.components[&component].package.as_ref().unwrap();
    assert_eq!(package.mapping["2"].pads().len(), 2);
    assert_preview_refused(&mut s, pin_swap_params(params), "a swap must exchange distinct terminals with one accepted pad each");
}

/// Unrelated routed copper is left intact; routed copper touching an exchanged pad or a zone on
/// an exchanged net is refused by default and allowed only with `allow_routed: true`.
#[test]
fn swap_respects_unrelated_routing_and_requires_opt_in_for_routed_connections() {
    use crate::{
        ADD_TRACKS, INITIALIZE_BOARD_SETUP,
        board::{
            arc::{self, ArcTrack, Direction},
            setup::{LayerPurpose, Side},
            zones::ADD_ZONE,
        },
        schematic::Point,
    };

    let front_copper = |s: &Session| {
        let layers = s.project().unwrap().board_setup().unwrap().layers();
        layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id
    };

    // 1. Unrelated track does not block preview or apply and is preserved unchanged.
    let (mut s, params) = fixture(true, true);
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"board":params["board"],"copper_layers":2,"resolve_existing_footprints":true}));
    let layer = front_copper(&s);
    run(
        &mut s,
        ADD_TRACKS,
        json!({"board":params["board"],"layer":layer,"points":[{"x_nm":0,"y_nm":20_000_000},{"x_nm":5_000_000,"y_nm":20_000_000}]}),
    );
    let track_before = s.project().unwrap().board.tracks.clone();
    let pin_params = pin_swap_params(params.clone());
    let unrelated = run(&mut s, PREVIEW_SWAP, pin_params.clone());
    assert_eq!(unrelated["back_annotation_preview"]["changes"][0]["touches_routed_copper"], false);
    run(&mut s, APPLY_SWAP, approval(&unrelated));
    assert_eq!(s.project().unwrap().board.tracks, track_before);

    // 2. Track touching an exchanged pad is refused by default and allowed with allow_routed: true.
    let (mut s, params) = fixture(true, true);
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"board":params["board"],"copper_layers":2,"resolve_existing_footprints":true}));
    let layer = front_copper(&s);
    let p = s.project().unwrap();
    let board_view = p.board_view(p.board_target().unwrap()).unwrap();
    let pad2 = board_view.footprints().next().unwrap().pads.iter().find(|pad| pad.number == "2").unwrap().center;
    let stub = Point { x_nm: pad2.x_nm, y_nm: pad2.y_nm + 3_000_000 };
    run(&mut s, ADD_TRACKS, json!({"board":params["board"],"layer":layer,"points":[pad2, stub]}));
    let pin_params = pin_swap_params(params.clone());
    assert_preview_refused(&mut s, pin_params.clone(), "swap touches routed copper; pass allow_routed: true to include routed connections");
    let tracks_before = s.project().unwrap().board.tracks.clone();
    let mut opt_in = pin_params;
    opt_in["allow_routed"] = json!(true);
    let preview = run(&mut s, PREVIEW_SWAP, opt_in);
    assert_eq!(preview["back_annotation_preview"]["changes"][0]["touches_routed_copper"], true);
    run(&mut s, APPLY_SWAP, approval(&preview));
    assert_eq!(s.project().unwrap().board.tracks, tracks_before);

    // 3. Circular arc touching an exchanged pad is refused by default and allowed with allow_routed: true.
    let (mut s, params) = fixture(true, true);
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"board":params["board"],"copper_layers":2,"resolve_existing_footprints":true}));
    let layer = front_copper(&s);
    let p = s.project().unwrap();
    let board_view = p.board_view(p.board_target().unwrap()).unwrap();
    let pad2 = board_view.footprints().next().unwrap().pads.iter().find(|pad| pad.number == "2").unwrap().center;
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c),
        layer,
        width_nm: 250_000,
        center: Point { x_nm: pad2.x_nm, y_nm: pad2.y_nm + 2_000_000 },
        start: pad2,
        end: Point { x_nm: pad2.x_nm + 2_000_000, y_nm: pad2.y_nm + 2_000_000 },
        direction: Direction::Clockwise,
    };
    run(&mut s, arc::SET_ARCS, json!({"board":params["board"],"arcs":[arc]}));
    let mut pin_params = pin_swap_params(params.clone());
    assert_preview_refused(&mut s, pin_params.clone(), "swap touches routed copper; pass allow_routed: true to include routed connections");
    pin_params["allow_routed"] = json!(true);
    let preview = run(&mut s, PREVIEW_SWAP, pin_params);
    assert_eq!(preview["back_annotation_preview"]["changes"][0]["touches_routed_copper"], true);

    // 4. Copper zone on an exchanged net is refused by default and allowed with allow_routed: true.
    let (mut s, params) = fixture(true, true);
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"board":params["board"],"copper_layers":2,"resolve_existing_footprints":true}));
    let layer = front_copper(&s);
    let p = s.project().unwrap();
    let nets = p.inspect_net_registry().unwrap();
    let zone_points = [
        Point { x_nm: 0, y_nm: 20_000_000 },
        Point { x_nm: 10_000_000, y_nm: 20_000_000 },
        Point { x_nm: 10_000_000, y_nm: 30_000_000 },
        Point { x_nm: 0, y_nm: 30_000_000 },
    ];
    run(
        &mut s,
        ADD_ZONE,
        json!({"board":params["board"],"layer":layer,"points":zone_points,"target":{"kind":"derived","anchor":nets["nets"][0]["anchor"]}}),
    );
    let mut gate_params = params;
    assert_preview_refused(&mut s, gate_params.clone(), "swap touches routed copper; pass allow_routed: true to include routed connections");
    gate_params["allow_routed"] = json!(true);
    let preview = run(&mut s, PREVIEW_SWAP, gate_params);
    assert_eq!(preview["back_annotation_preview"]["changes"][0]["touches_routed_copper"], true);
}

/// A same-net neighbour touches A.1. Its far edge can have a trace that never touches A.1 itself.
/// The 450 um contact is already connected before the exchange and must not count as an airwire.
#[test]
fn swap_detects_pad_only_and_indirect_track_contacts() {
    use crate::{
        ADD_TRACKS, INITIALIZE_BOARD_SETUP, SET_FOOTPRINT_TRANSFORM,
        board::{
            placement_report::airwire_length_nm,
            setup::{LayerPurpose, Side},
        },
    };

    let (mut s, params) = fixture(true, true);
    let board = &params["board"];
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":2,"resolve_existing_footprints":true}));
    let fps: Vec<_> = s.project().unwrap().boards().next().unwrap().footprint_ids().collect();
    run(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"board":board,"footprint":fps[1],"x_nm":475_000,"y_nm":-450_000,"rotation":180}));
    let view = s.project().unwrap().boards().next().unwrap();
    let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
    let pos = |i: usize, number: &str| view.footprint(&fps[i]).unwrap().pads.into_iter().find(|p| p.number == number).unwrap().center;
    let length = |a, b, c, d| {
        airwire_length_nm(pos(0, a), pos(1, "1"))
            + airwire_length_nm(pos(0, b), pos(1, "2"))
            + airwire_length_nm(pos(0, c), pos(2, "1"))
            + airwire_length_nm(pos(0, d), pos(2, "2"))
    };
    assert_eq!(airwire_length_nm(pos(0, "1"), pos(1, "1")), 450_000);
    let before = length("1", "2", "4", "3") - 450_000;
    let after = length("4", "5", "1", "6");
    for with_track in [false, true] {
        if with_track {
            run(
                &mut s,
                ADD_TRACKS,
                json!({"board":board,"layer":layer,"width_nm":250_000,
                "points":[{"x_nm":1_000_000,"y_nm":-700_000},{"x_nm":1_000_000,"y_nm":-3_000_000}]}),
            );
        }
        assert_preview_refused(&mut s, params.clone(), "swap touches routed copper; pass allow_routed: true to include routed connections");
        let mut opt_in = params.clone();
        opt_in["allow_routed"] = json!(true);
        let report = run(&mut s, PREVIEW_SWAP, opt_in);
        let change = &report["back_annotation_preview"]["changes"][0];
        assert_eq!(change["touches_routed_copper"], true);
        assert_eq!(change["before_length_nm"], before);
        assert_eq!(change["after_length_nm"], after);
        assert_eq!(change["estimated_length_saved_nm"], before - after);
        run(&mut s, CANCEL_SWAP, json!({"plan_token":report["back_annotation_preview"]["plan_token"]}));
        let unrelated = run(&mut s, PREVIEW_SWAP, pin_swap_params(params.clone()));
        assert_eq!(unrelated["back_annotation_preview"]["changes"][0]["touches_routed_copper"], false);
        run(&mut s, CANCEL_SWAP, json!({"plan_token":unrelated["back_annotation_preview"]["plan_token"]}));
    }
}

/// Two distinct pad numbers count as a contact even when they share one footprint.
#[test]
fn swap_detects_contacts_within_one_package() {
    let mut package = package_with_pad_count(14);
    package["pads"][0]["center"]["x_nm"] = json!(1_550_000);
    let (mut s, gate) = fixture_with_package(&quad_symbol(), &package, true, true, false);
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"board":gate["board"],"copper_layers":2,"resolve_existing_footprints":true}));
    let mut params = pin_swap_params(gate);
    assert_preview_refused(&mut s, params.clone(), "swap touches routed copper; pass allow_routed: true to include routed connections");
    params["allow_routed"] = json!(true);
    let preview = run(&mut s, PREVIEW_SWAP, params);
    assert_eq!(preview["back_annotation_preview"]["changes"][0]["touches_routed_copper"], true);
}

/// A declared tie is not ordinary routing. Check direct overlap, an artwork bridge and a
/// jumper to the tied land, with a control on two unrelated pads of the same package.
#[test]
fn swap_excludes_permanent_net_ties_even_with_routing_enabled() {
    use crate::{
        board::user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        library_graphics::{Fill, Geometry, Graphic},
        schematic::Point,
    };
    for (member, artwork) in [("2", false), ("2", true), ("10", false), ("4", false)] {
        let mut package = package_with_pad_count(14);
        package["format"] = json!(crate::board::definition::USER_ARTWORK_FORMAT);
        package["net_ties"] = json!([{"id":"bridge","pads":["1",member]}]);
        if artwork {
            let bridge = Artwork::Shape {
                layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "bridge".into() } },
                shape: Graphic {
                    geometry: Geometry::Rectangle { min: Point { x_nm: 1_000_000, y_nm: -100_000 }, max: Point { x_nm: 2_000_000, y_nm: 100_000 } },
                    stroke_nm: 0,
                    fill: Fill::Solid,
                },
            };
            package["layer_artwork"] = json!([bridge]);
        } else {
            let pad = package["pads"].as_array_mut().unwrap().iter_mut().find(|p| p["number"] == member).unwrap();
            pad["center"]["x_nm"] = json!(1_450_000);
        }
        if member == "10" {
            package["jumper_groups"] = json!([{"id":"aux","pads":["2","10"]}]);
        }
        let (mut s, gate) = fixture_with_package(&quad_symbol(), &package, true, true, false);
        run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"board":gate["board"],"copper_layers":2,"resolve_existing_footprints":true}));
        let view = s.project().unwrap().boards().next().unwrap();
        view.require_pad_group_drc_support().unwrap();
        let fp = view.footprint(gate["footprint"].as_str().unwrap()).unwrap();
        let net = |number: &str| fp.pads.iter().find(|p| p.number == number).unwrap().net_membership.unwrap();
        assert_ne!(net("1"), net(member));
        if member == "10" {
            assert_eq!(net(member), net("2"));
        }
        let mut pin = pin_swap_params(gate.clone());
        for allow in [false, true] {
            pin["allow_routed"] = json!(allow);
            if member == "4" {
                let report = run(&mut s, PREVIEW_SWAP, pin.clone());
                assert_eq!(report["back_annotation_preview"]["changes"][0]["touches_routed_copper"], false);
                run(&mut s, CANCEL_SWAP, json!({"plan_token":report["back_annotation_preview"]["plan_token"]}));
            } else {
                assert_preview_refused(&mut s, pin.clone(), "swap would redirect a permanent net tie");
            }
            let mut gate = gate.clone();
            gate["allow_routed"] = json!(allow);
            assert_preview_refused(&mut s, gate, "swap would redirect a permanent net tie");
        }
    }
}

/// A completed solid pour really joins the exchanged pad to its peer, but it is not
/// a stable contact for either side of an estimate. Both hosts must ignore it.
#[test]
fn swap_lengths_match_the_browser_with_a_ready_pour_and_after_unfill() {
    use crate::{
        ADD_DRAWING, INITIALIZE_BOARD_SETUP,
        board::{
            fill::{REFILL_ZONES, UNFILL_ZONES},
            setup::{LayerPurpose, Side},
            zones::{ADD_ZONE, Connection, Options},
        },
        schematic::Point,
    };
    let (mut s, params) = fixture(true, true);
    let board = &params["board"];
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":2,"resolve_existing_footprints":true}));
    let view = s.project().unwrap().boards().next().unwrap();
    let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
    let outline = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let ids: Vec<_> = view.footprint_ids().collect();
    let target = view.net_class_target_for_copper(&format!("{}:2", ids[0])).unwrap().unwrap();
    let rect =
        |left: i64, right: i64, half: i64| [[left, -half], [right, -half], [right, half], [left, half]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let boundary = rect(-10_000_000, 80_000_000, 15_000_000);
    run(&mut s, ADD_DRAWING, json!({"board":board,"layer":outline,"points":boundary,"closed":true}));
    let direct = run(&mut s, PREVIEW_SWAP, pin_swap_params(params.clone()));
    let direct_change = &direct["back_annotation_preview"]["changes"][0];
    run(&mut s, CANCEL_SWAP, json!({"plan_token":direct["back_annotation_preview"]["plan_token"]}));
    let points = rect(-5_000_000, 40_000_000, 8_000_000);
    let options = Options { connection: Connection::Solid, ..Options::default() };
    run(&mut s, ADD_ZONE, json!({"board":board,"layer":layer,"target":target,"points":points,"options":options}));
    let mut swap = pin_swap_params(params.clone());
    let mut reports = Vec::new();
    for command in [REFILL_ZONES, UNFILL_ZONES] {
        run(&mut s, command, json!({"board":board}));
        let view = s.project().unwrap().boards().next().unwrap();
        let pads = view.copper_presentation(false).unwrap().copper.pads;
        assert_eq!(pads[&(ids[0].clone(), "2".into())] == pads[&(ids[1].clone(), "2".into())], command == REFILL_ZONES);
        swap["allow_routed"] = json!(false);
        assert_preview_refused(&mut s, swap.clone(), "swap touches routed copper; pass allow_routed: true to include routed connections");
        swap["allow_routed"] = json!(true);
        let native = run(&mut s, PREVIEW_SWAP, swap.clone());
        let expected = &native["back_annotation_preview"]["changes"];
        assert_eq!(expected[0]["touches_routed_copper"], true);
        for field in ["before_length_nm", "after_length_nm", "estimated_length_saved_nm"] {
            assert_eq!(expected[0][field], direct_change[field]);
        }
        swap["expected_revision"] = json!(s.revision());
        let mut job = s.prepare_terminal_swap(&swap).unwrap();
        let request = (1..256).find_map(|_| job.capture_browser_request(32).unwrap()).unwrap();
        let response = worker::execute(&request).unwrap();
        let browser = s.install_terminal_swap_preview(finish_browser(job, &response)).unwrap();
        assert_eq!(&browser["back_annotation_preview"]["changes"], expected);
        reports.push(expected.clone());
        run(&mut s, CANCEL_SWAP, json!({"plan_token":browser["back_annotation_preview"]["plan_token"]}));
    }
    assert_eq!(reports[0], reports[1]);
}

/// Preview reports exact before/after accepted-ratsnest airwire length and estimated length saved.
#[test]
fn swap_preview_reports_estimated_length_saved() {
    use crate::{SET_FOOTPRINT_TRANSFORM, board::placement_report::airwire_length_nm};

    let (mut s, params) = fixture(true, true);
    let fps: Vec<_> = s.project().unwrap().boards().next().unwrap().footprint_ids().collect();
    // Place the two peer resistors on opposite sides along X so swapping pins 2 (x=2mm) and
    // 3 (x=3mm) uncrosses their airwires and saves 2 mm of total length.
    run(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"board":params["board"],"footprint":fps[1],"x_nm":20_000_000,"y_nm":0,"rotation":0}));
    run(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"board":params["board"],"footprint":fps[2],"x_nm":-20_000_000,"y_nm":0,"rotation":0}));

    let pin_params = pin_swap_params(params);
    let preview = run(&mut s, PREVIEW_SWAP, pin_params);
    let change = &preview["back_annotation_preview"]["changes"][0];
    let before_nm = change["before_length_nm"].as_i64().unwrap();
    let after_nm = change["after_length_nm"].as_i64().unwrap();
    let saved_nm = change["estimated_length_saved_nm"].as_i64().unwrap();
    assert_eq!(saved_nm, before_nm - after_nm);
    assert!(saved_nm > 0, "uncrossing swap should save airwire length (saved={saved_nm})");

    let p = s.project().unwrap();
    let view = p.board_view(p.board_target().unwrap()).unwrap();
    let pad_pos = |fp: &str, pad: &str| view.footprints().find(|f| f.id == fp).unwrap().pads.iter().find(|p| p.number == pad).unwrap().center;
    let expected_before =
        airwire_length_nm(pad_pos(&fps[0], "2"), pad_pos(&fps[1], "2")) + airwire_length_nm(pad_pos(&fps[0], "3"), pad_pos(&fps[2], "2"));
    let expected_after =
        airwire_length_nm(pad_pos(&fps[0], "3"), pad_pos(&fps[1], "2")) + airwire_length_nm(pad_pos(&fps[0], "2"), pad_pos(&fps[2], "2"));
    assert_eq!(before_nm, expected_before);
    assert_eq!(after_nm, expected_after);
    assert_eq!(saved_nm, expected_before - expected_after);
}

/// A read-only session may review and discard a swap, but approving it is an edit.
#[test]
fn read_only_sessions_preview_and_cancel_swaps_but_cannot_apply_them() {
    let (s, params) = fixture(true, true);
    let snapshot = s.snapshot().unwrap();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(snapshot.clone());
    let revision = reader.revision();
    let first = run(&mut reader, PREVIEW_SWAP, params.clone());
    assert_eq!(first["back_annotation_preview"]["changes"][0]["kind"], "gate");
    run(&mut reader, CANCEL_SWAP, json!({"plan_token":first["back_annotation_preview"]["plan_token"]}));
    assert!(reader.swap_plan.is_none());
    let second = run(&mut reader, PREVIEW_SWAP, params);
    let error = reader.apply(APPLY_SWAP, &approval(&second)).unwrap_err();
    assert!(matches!(error, CommandError::OutOfScope { command } if command == APPLY_SWAP), "{error}");
    assert!(reader.swap_plan.is_some());
    assert_eq!(reader.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
}

/// A completed deferred answer cannot replace a newer preview or cross an authored edit.
#[test]
fn deferred_swap_review_refuses_replaced_or_stale_results() {
    let (mut s, mut params) = fixture(true, true);
    params["expected_revision"] = json!(s.revision());
    let finish = |mut job: TerminalSwapJob| {
        assert!(!job.step(1));
        while !job.step(256) {}
        job.take_result().unwrap().unwrap()
    };
    let older = finish(s.prepare_terminal_swap(&params).unwrap());
    let newer = finish(s.prepare_terminal_swap(&params).unwrap());
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    assert!(matches!(s.install_terminal_swap_preview(older), Err(CommandError::Unavailable(_))));
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((s.undo.len(), s.redo.len()), history);
    let report = s.install_terminal_swap_preview(newer).unwrap();
    let pending = finish(s.prepare_terminal_swap(&params).unwrap());
    assert_eq!(s.apply(APPLY_SWAP, &approval(&report)).unwrap(), revision + 1);
    let edited = s.snapshot().unwrap();
    let history = (s.undo.len(), s.redo.len());
    assert!(matches!(s.install_terminal_swap_preview(pending), Err(CommandError::StaleRevision { .. })));
    assert_eq!(s.revision(), revision + 1);
    assert!(Arc::ptr_eq(&edited, &s.snapshot().unwrap()));
    assert_eq!((s.undo.len(), s.redo.len()), history);
}

/// Preview authority is session-local and single use; cancellation, replacement and edits invalidate it.
#[test]
fn swap_approval_refuses_foreign_cancelled_replaced_or_stale_previews() {
    let (mut s, params) = fixture(true, true);
    let before = s.snapshot().unwrap();
    let first = approval(&run(&mut s, PREVIEW_SWAP, params.clone()));
    let mut foreign = Session { project: Some(before.clone()), revision: s.revision(), ..Session::default() };
    assert!(matches!(foreign.apply(APPLY_SWAP, &first), Err(CommandError::Unavailable(_))));
    let newer = approval(&run(&mut s, PREVIEW_SWAP, params.clone()));
    assert_ne!(first["plan_token"], newer["plan_token"]);
    assert!(matches!(s.apply(APPLY_SWAP, &first), Err(CommandError::Unavailable(_))));
    assert!(matches!(s.apply(CANCEL_SWAP, &json!({"plan_token":first["plan_token"]})), Err(CommandError::Unavailable(_))));
    run(&mut s, CANCEL_SWAP, json!({"plan_token":newer["plan_token"]}));
    assert!(matches!(s.apply(APPLY_SWAP, &newer), Err(CommandError::Unavailable(_))));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let mut stale = approval(&run(&mut s, PREVIEW_SWAP, params));
    run(&mut s, "project.rename", json!({"name":"Renamed"}));
    let edited = s.snapshot().unwrap();
    assert!(matches!(s.apply(APPLY_SWAP, &stale), Err(CommandError::StaleRevision { .. })));
    stale["expected_revision"] = json!(s.revision());
    assert!(matches!(s.apply(APPLY_SWAP, &stale), Err(CommandError::Unavailable(_))));
    assert!(Arc::ptr_eq(&edited, &s.snapshot().unwrap()));
}

/// Persisted `pin_slots` must use sheet format 21, form a valid swap-group bijection, and refuse
/// gate swaps whose target unit does not declare a matching pin swap group.
#[test]
fn pin_slots_validation_and_gate_swap_after_pin_swap() {
    let (mut s, params) = fixture(true, true);
    let report = run(&mut s, PREVIEW_SWAP, pin_swap_params(params.clone()));
    s.apply(APPLY_SWAP, &approval(&report)).unwrap();

    // Unit b has no pin swap group for 5/6, so gate swap a <-> b must refuse cleanly.
    assert_preview_refused(&mut s, params, "pin-swapped gate roles must share pin swap groups");
    // The schematic-only unit command must not carry A's slot keys onto B either.
    let before = s.snapshot().unwrap();
    for dry_run in [true, false] {
        let request = json!({"symbol":before.symbols()[0].id(),"with":before.symbols()[1].id(),"dry_run":dry_run,"expected_revision":s.revision()});
        let error = s.execute(crate::schematic::swap_units::SWAP_UNITS, &request).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(message) if message.contains("pin swaps")));
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }

    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let sheet_path = format!("sheets/{}.json", s.project().unwrap().sheet_target().id());
    let edit_sheet = |mutate: &dyn Fn(&mut Value)| {
        let mut altered = docs.clone();
        let mut sheet: Value = serde_json::from_slice(&altered[&sheet_path]).unwrap();
        mutate(&mut sheet);
        altered.insert(sheet_path.clone(), serde_json::to_vec_pretty(&sheet).unwrap());
        decode_documents(&altered).unwrap_err()
    };
    assert!(edit_sheet(&|v| v["format"] = json!("pcbcraft-sheet/20")).contains("sheet format 21"));
    assert!(
        edit_sheet(&|v| {
            v["symbols"][0].as_object_mut().unwrap().remove("pin_slots");
        })
        .contains("sheet format 21")
    );
    assert!(edit_sheet(&|v| v["symbols"][0]["pin_slots"] = json!({})).contains("nonempty"));
    assert!(edit_sheet(&|v| v["symbols"][0]["pin_slots"] = json!({"2": "2"})).contains("map to itself"));
    assert!(edit_sheet(&|v| v["symbols"][0]["pin_slots"] = json!({"2": "3"})).contains("bijection"));
    assert!(edit_sheet(&|v| v["symbols"][0]["pin_slots"] = json!({"1": "2", "2": "1"})).contains("do not share a pin swap group"));
}

/// An assigned but unplaced peer on an affected net is surfaced in `missing_endpoints` with
/// `length_estimate_partial: true`, while unrelated unplaced peers are excluded.
#[test]
fn swap_preview_reports_affected_unplaced_peers_and_excludes_unrelated_ones() {
    let (mut s, params) = fixture(true, false);
    let board = params["board"].clone();
    let u3 = s.project().unwrap().symbols()[0].id();

    let resistor = crate::board::definition::basic_components("resistor-0402").unwrap();
    // Add an affected peer on U3.2: assigned to the board, but never placed.
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":60*GRID_NM,"y_nm":20*GRID_NM}));
    let affected_sym = s.project().unwrap().symbols().last().unwrap().id();
    let affected_part = s.project().unwrap().symbols().last().unwrap().component_id();
    run(&mut s, CONNECT_PINS, json!({"from":{"symbol":u3,"terminal":"2"},"to":{"symbol":affected_sym,"terminal":"1"}}));
    run(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"board":board,"component":affected_part,"library":resistor.library,"definition":resistor.id,"definition_revision":resistor.revision,"mapping":{"1":"1","2":"2"}}),
    );

    // Add an unrelated peer on U3.1 (not exchanged in 2<->3): assigned, unplaced.
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":80*GRID_NM,"y_nm":20*GRID_NM}));
    let unrelated_sym = s.project().unwrap().symbols().last().unwrap().id();
    let unrelated_part = s.project().unwrap().symbols().last().unwrap().component_id();
    run(&mut s, CONNECT_PINS, json!({"from":{"symbol":u3,"terminal":"1"},"to":{"symbol":unrelated_sym,"terminal":"1"}}));
    run(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"board":board,"component":unrelated_part,"library":resistor.library,"definition":resistor.id,"definition_revision":resistor.revision,"mapping":{"1":"1","2":"2"}}),
    );

    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    let report = run(&mut s, PREVIEW_SWAP, pin_swap_params(params));
    let change = &report["back_annotation_preview"]["changes"][0];
    assert_eq!(change["length_estimate_partial"], true);
    let missing = change["missing_endpoints"].as_array().unwrap();
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert_eq!(missing[0]["part_instance"], affected_part);
    assert_eq!(missing[0]["terminal"], "1");
    assert_eq!(missing[0]["reason"], "unplaced");
}

/// Swapping a pin that shares an internal jumper with a non-swapped pin on the same net would
/// split the jumper across two different nets and must be refused even with `allow_routed: true`.
#[test]
fn swap_refuses_splitting_internal_jumper_across_different_nets() {
    use crate::board::pad_groups::Group;
    let (mut s, params) = fixture(true, false);
    let board = params["board"].clone();
    let u3_a = s.project().unwrap().symbols()[0].id();
    let u3_b = s.project().unwrap().symbols()[1].id();
    // Tie U3.4 to U3.2's net (Net A) while U3.3 remains on Net B.
    run(&mut s, CONNECT_PINS, json!({"from":{"symbol":u3_a,"terminal":"2"},"to":{"symbol":u3_b,"terminal":"4"}}));
    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));

    // Add overlapping jumper groups 2-14 and 14-4 on the pinned footprint definition.
    let mut snapshot = s.snapshot().unwrap();
    let b = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
    let key = b.footprints[0].key().unwrap();
    let def = Arc::make_mut(b.definitions.get_mut(&key).unwrap());
    def.jumper_groups =
        vec![Group { id: "j1".into(), pads: vec!["2".into(), "14".into()] }, Group { id: "j2".into(), pads: vec!["14".into(), "4".into()] }];
    s.open_snapshot(snapshot);

    let mut pin_params = pin_swap_params(params);
    assert_preview_refused(&mut s, pin_params.clone(), "swap would split an internal jumper across different nets");
    pin_params["allow_routed"] = json!(true);
    assert_preview_refused(&mut s, pin_params, "swap would split an internal jumper across different nets");
}

/// Install a fixed jumper, leaving auxiliary pad 15 unmapped. With one peer only pin 2 is wired.
fn jumper_fixture(jumper_pads: [&str; 2], peers: i64) -> (Session, Value) {
    let mut s = Session::default();
    run(&mut s, "project.new", json!({"create_board":true}));
    let mut pkg = package_with_pad_count(15);
    pkg["format"] = json!("pcbcraft-footprint/14");
    pkg["jumper_groups"] = json!([{"id":"aux","pads":jumper_pads}]);
    place_with_package(&mut s, &quad_symbol(), &pkg);
    let first = s.project().unwrap().symbols()[0].id();
    let part = s.project().unwrap().symbols()[0].component_id();
    run(&mut s, SET_SYMBOL_FIELDS, json!({"symbol":first,"reference":"U3"}));
    let board = s.project().unwrap().board_target().unwrap().board;
    let mapping: serde_json::Map<String, Value> = (1..=14).map(|n| (n.to_string(), json!(n.to_string()))).collect();
    run(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"board":board,"component":part,"library":"swap-tests","definition":"quad-package","definition_revision":1,"mapping":mapping,"unconnected_pads":["15"]}),
    );
    run(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"board":board,"component":part,"x_nm":0,"y_nm":0}));
    let footprint = s.project().unwrap().boards().next().unwrap().footprint_ids().next().unwrap();
    for i in 1..=peers {
        run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":i*20*GRID_NM,"y_nm":20*GRID_NM}));
        let peer = s.project().unwrap().symbols().last().unwrap().id();
        run(&mut s, CONNECT_PINS, json!({"from":{"symbol":first,"terminal":(i+1).to_string()},"to":{"symbol":peer,"terminal":"2"}}));
        run(
            &mut s,
            PLACE_FOOTPRINT,
            json!({"board":board,"symbol":peer,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":i*30_000_000,"y_nm":0}),
        );
    }
    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    (s, json!({"board":board,"footprint":footprint,"kind":"pin","from":"2","to":"3"}))
}

/// Moving the only accepted connection off 2–15 makes the jumper unexportable, even without routes.
#[test]
fn swap_refuses_removing_the_last_jumper_net() {
    let (mut s, mut params) = jumper_fixture(["2", "15"], 1);
    let project = s.snapshot().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let fp = view.footprint(params["footprint"].as_str().unwrap()).unwrap();
    let net = |pad: &str| fp.pads.iter().find(|p| p.number == pad).unwrap().net_membership;
    assert!(net("2").is_some());
    assert_eq!(net("15"), net("2"));
    assert_eq!(net("3"), None);
    for allow in [false, true] {
        params["allow_routed"] = json!(allow);
        assert_preview_refused(&mut s, params.clone(), "swap would leave an internal jumper without an accepted net");
    }
}

/// Both directly mapped pads stay connected when the single wired terminal moves within 2–3.
#[test]
fn swap_reports_inherited_nets_on_direct_pads_in_both_board_views() {
    let (mut s, params) = jumper_fixture(["2", "3"], 1);
    let before = s.snapshot().unwrap();
    let report = run(&mut s, PREVIEW_SWAP, params.clone());
    let candidate = &s.swap_plan.as_ref().unwrap().next;
    let rows = report["back_annotation_preview"]["changes"][0]["pads"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (project, key, wired, unwired) in [(&before, "before_net", "2", "3"), (candidate, "after_net", "3", "2")] {
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let fp = view.footprint(params["footprint"].as_str().unwrap()).unwrap();
        let owner = project.symbols()[0].component;
        let index = project.board.baseline.as_ref().unwrap().terminal_net_index();
        assert!(index.contains_key(&(owner, wired)));
        assert!(!index.contains_key(&(owner, unwired)));
        for pad in ["2", "3"] {
            let installed = fp.pads.iter().find(|p| p.number == pad).unwrap();
            let row = rows.iter().find(|row| row["pad"] == pad).unwrap();
            assert_eq!(installed.net_membership, index.get(&(owner, wired)).copied());
            assert_eq!(row[key], installed.net.as_deref().unwrap());
        }
    }
    s.apply(APPLY_SWAP, &approval(&report)).unwrap();
}

/// Routed auxiliary pads require opt-in and disclosure; unrelated jumpers do not.
#[test]
fn swap_checks_and_discloses_jumper_connected_auxiliary_pads() {
    use crate::{
        ADD_TRACKS, INITIALIZE_BOARD_SETUP,
        board::setup::{LayerPurpose, Side},
    };
    let setup_with_jumper = |jumper_pads| {
        let (mut s, params) = jumper_fixture(jumper_pads, 2);
        let board = &params["board"];
        let footprint = params["footprint"].as_str().unwrap();
        run(&mut s, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":2,"resolve_existing_footprints":true}));

        let p = s.project().unwrap();
        let view = p.board_view(p.board_target().unwrap()).unwrap();
        let pad15 = view.footprints().find(|f| f.id == footprint).unwrap().pads.iter().find(|p| p.number == "15").unwrap().center;
        let layer = p.board_setup().unwrap().layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
        run(
            &mut s,
            ADD_TRACKS,
            json!({"board":board,"layer":layer,"points":[{"x_nm":pad15.x_nm,"y_nm":pad15.y_nm},{"x_nm":pad15.x_nm,"y_nm":pad15.y_nm+5_000_000}]}),
        );
        (s, params)
    };

    // Affected jumper 2-15: refused by default, allowed with allow_routed: true, and pad 15 is disclosed.
    let (mut s, mut params) = setup_with_jumper(["2", "15"]);
    assert_preview_refused(&mut s, params.clone(), "swap touches routed copper; pass allow_routed: true to include routed connections");
    params["allow_routed"] = json!(true);
    let report = run(&mut s, PREVIEW_SWAP, params);
    let change = &report["back_annotation_preview"]["changes"][0];
    assert_eq!(change["touches_routed_copper"], true);
    let pads = change["pads"].as_array().unwrap();
    let pad2 = pads.iter().find(|r| r["pad"] == "2").unwrap();
    let pad15 = pads.iter().find(|r| r["pad"] == "15").unwrap();
    assert!(pad15["terminal"].is_null());
    assert_eq!(pad15["before_net"], pad2["before_net"]);
    assert_eq!(pad15["after_net"], pad2["after_net"]);
    assert_ne!(pad15["before_net"], pad15["after_net"]);

    // Unrelated jumper 10-15: not refused and pad 15 is not in the disclosure.
    let (mut s, params) = setup_with_jumper(["10", "15"]);
    let report = run(&mut s, PREVIEW_SWAP, params);
    let change = &report["back_annotation_preview"]["changes"][0];
    assert_eq!(change["touches_routed_copper"], false);
    let pads = change["pads"].as_array().unwrap();
    assert!(pads.iter().all(|r| r["pad"] != "15"), "{pads:?}");
}

/// Pin and gate swaps keep review comments, simulation probes, open-pin ERC waivers and
/// decoupling ties on the drawn pin, and browser worker patches match native byte-for-byte.
#[test]
fn pin_and_gate_swaps_follow_comments_probes_waivers_and_decoupling_in_native_and_browser() {
    for is_pin in [true, false] {
        let (mut native, base_params) = fixture(true, false);
        run(&mut native, PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":60*GRID_NM,"y_nm":20*GRID_NM}));
        let project = native.project().unwrap();
        let sym_a = project.symbols()[0].id();
        let sym_b = project.symbols()[1].id();
        let part = project.symbols()[0].component_id();
        let cap_symbol = project.symbols().last().unwrap().id();
        let capacitor = project.symbols().last().unwrap().component_id();
        let sheet = project.sheet_target().id();
        if is_pin {
            // Leave just one input open so ERC can waive it and the other input keeps its net.
            let open = Terminal::parse(&json!({"symbol":sym_a,"terminal":"3"})).unwrap();
            let wire = project.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::Terminal(open))).unwrap().id();
            run(&mut native, DELETE_ITEMS, json!({"items":{"symbols":[],"wires":[wire]}}));
        }
        run(&mut native, CONNECT_PINS, json!({"from":{"symbol":sym_a,"terminal":"2"},"to":{"symbol":cap_symbol,"terminal":"1"}}));
        run(
            &mut native,
            PLACE_FOOTPRINT,
            json!({"board":base_params["board"],"symbol":cap_symbol,"definition":"capacitor-0402","mapping":{"1":"1","2":"2"},"x_nm":90_000_000,"y_nm":0}),
        );
        run(&mut native, INITIALIZE_UPDATE_BASELINE, json!({"board":base_params["board"]}));

        let comment_pin = if is_pin { "2" } else { "1" };
        let waiver_pin = if is_pin { "3" } else { "6" };
        let comment = run(
            &mut native,
            crate::review_comments::ADD,
            json!({"object":{"pin":{"symbol":sym_a,"terminal":comment_pin}},"text":"Check pin","author":"Ada"}),
        );
        let comment_id: Uuid = serde_json::from_value(comment["comment"].clone()).unwrap();

        let pin = |symbol: &str, number: &str| json!({"symbol":symbol,"number":number});
        let configuration = json!({"probes":[
            {"anchor":{"Pin":pin(&sym_a, "2")},"reading":{"PinCurrent":pin(&sym_a, "2")}},
            {"anchor":{"Symbol":sym_a},"reading":{"VoltageAt":{"Pin":pin(&sym_a, "3")}}},
            {"anchor":{"Pin":pin(&sym_b, "5")},"reading":{"Differential":[{"Pin":pin(&sym_a, "1")},{"Pin":pin(&sym_a, "13")}]}}
        ]});
        run(&mut native, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet,"configuration":configuration}));
        let key = |p: &str| format!("unconnected_pin/{part}/{p}");
        run(&mut native, crate::erc::waivers::WAIVE, json!({"finding":{"key":key(waiver_pin)},"reason":"Spare input"}));
        run(&mut native, crate::decoupling::EDIT, json!({"ties":[{"capacitor":capacitor,"part":part,"pins":["1","2","13"]}]}));

        let base = native.snapshot().unwrap();
        let mut browser = Session::default();
        browser.open_snapshot(base.clone());

        let params = if is_pin { pin_swap_params(base_params) } else { base_params };
        let native_report = run(&mut native, PREVIEW_SWAP, params.clone());
        native.apply(APPLY_SWAP, &approval(&native_report)).unwrap();

        let mut browser_params = params;
        browser_params["expected_revision"] = json!(browser.revision());
        let mut job = browser.prepare_terminal_swap(&browser_params).unwrap();
        let request = (1..256).find_map(|_| job.capture_browser_request(32).unwrap()).unwrap();
        let response = worker::execute(&request).unwrap();
        let browser_report = browser.install_terminal_swap_preview(finish_browser(job, &response)).unwrap();
        assert_eq!(browser_report["back_annotation_preview"]["changes"], native_report["back_annotation_preview"]["changes"]);
        browser.apply(APPLY_SWAP, &approval(&browser_report)).unwrap();

        let native_after = native.snapshot().unwrap();
        let browser_after = browser.snapshot().unwrap();
        assert_browser_matches_native(&browser_after, &native_after);

        let expected_comment_pin = if is_pin { "3" } else { "4" };
        assert_eq!(
            native_after.review_comments.get(&comment_id).unwrap().anchor.object,
            Some(crate::review_comments::Object::Pin(crate::review_comments::PinAddress {
                symbol: sym_a.clone(),
                terminal: expected_comment_pin.into(),
            }))
        );
        let probes = serde_json::to_value(&native_after.simulation_setup().unwrap().probes).unwrap();
        let expected_probes = if is_pin {
            json!([
                {"anchor":{"Pin":pin(&sym_a, "3")},"reading":{"PinCurrent":pin(&sym_a, "3")}},
                {"anchor":{"Symbol":sym_a},"reading":{"VoltageAt":{"Pin":pin(&sym_a, "2")}}},
                {"anchor":{"Pin":pin(&sym_b, "5")},"reading":{"Differential":[{"Pin":pin(&sym_a, "1")},{"Pin":pin(&sym_a, "13")}]}}
            ])
        } else {
            json!([
                {"anchor":{"Pin":pin(&sym_a, "5")},"reading":{"PinCurrent":pin(&sym_a, "5")}},
                {"anchor":{"Symbol":sym_a},"reading":{"VoltageAt":{"Pin":pin(&sym_a, "6")}}},
                {"anchor":{"Pin":pin(&sym_b, "2")},"reading":{"Differential":[{"Pin":pin(&sym_a, "4")},{"Pin":pin(&sym_a, "13")}]}}
            ])
        };
        assert_eq!(probes, expected_probes);
        let expected_waiver = if is_pin { key("2") } else { key("3") };
        assert_eq!(native_after.erc_waivers.len(), 1);
        assert_eq!(native_after.erc_waivers[0].finding.key, expected_waiver);
        native.apply(crate::erc::RUN, &json!({})).unwrap();
        let (report, _) = native.erc_report().unwrap();
        assert!(report.stale_waivers.is_empty());
        assert_eq!(report.waived[0].id.key, expected_waiver);
        let expected_tie = if is_pin { ["1", "13", "3"] } else { ["13", "4", "5"] };
        assert_eq!(native_after.decoupling.ties[0].pins, expected_tie);
        let inspection = run(&mut native, crate::decoupling::INSPECT, json!({}));
        let tie = &inspection["decoupling"]["ties"][0];
        assert_eq!(tie["state"], "measured", "{tie}");
        assert_eq!(tie["pin_pad"]["pin"], if is_pin { "3" } else { "5" });
        let docs = encode_documents(native_after).unwrap();
        assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
        run(&mut native, "edit.undo", json!({}));
        assert_same_content(&base, &native.snapshot().unwrap());
    }
}

/// A gate swap that replaces short pin numbers with longer ones still enforces the 64 KiB
/// simulation setup limit.
#[test]
fn swap_refuses_simulation_setup_exceeding_size_limit() {
    let (mut s, mut params) = fixture(false, false);
    let project = s.project().unwrap();
    let sym_a = project.symbols()[0].id();
    let part = project.symbols()[0].component_id();
    let sheet = project.sheet_target().id();
    run(&mut s, PLACE_UNIT, json!({"component":part,"unit":"d","x_nm":20*GRID_NM,"y_nm":0}));
    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({"board":params["board"]}));

    // Fill exactly the available space. Rebinding 1 to 10 grows the leader by one byte.
    let mut cfg: crate::simulation_setup::Configuration = serde_json::from_value(json!({"probes":[
        {"anchor":{"Pin":{"symbol":sym_a,"number":"1"}},"reading":{"Expression":""}}
    ]}))
    .unwrap();
    let remaining = 64 * 1024 - serde_json::to_vec(&cfg).unwrap().len();
    cfg.probes[0].reading = crate::simulation_setup::Reading::Expression("x".repeat(remaining));
    run(&mut s, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet,"configuration":cfg}));
    let before = s.snapshot().unwrap();

    params["to"] = json!("d");
    params["expected_revision"] = json!(s.revision());
    let error = s.execute(PREVIEW_SWAP, &params).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains("64 KiB")), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert!(s.swap_plan.is_none());
}
