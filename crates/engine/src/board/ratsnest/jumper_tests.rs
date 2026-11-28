//! Wire jumpers: pads of one jumper group are joined by the part itself, so the ratsnest
//! draws no line between same-net resolved members.

use super::*;
use crate::{
    ADD_TRACKS, ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, Session,
    board::{
        definition::{CURRENT_FORMAT, ORIENTATION_FORMAT},
        track::tests::{copper_layers, view},
    },
    net_labels,
    persistence::{decode_documents, encode_documents},
};
use serde_json::{Value, json};

/// Two 0.6 mm square surface pads `pitch_nm` apart, optionally joined as jumper group 1.
pub(crate) fn two_pads(id: &str, pitch_nm: i64, jumper: bool) -> Value {
    let pad = |number: &str, x_nm: i64| {
        json!({"number":number,"center":{"x_nm":x_nm,"y_nm":0},"width_nm":600_000,"height_nm":600_000,
            "rotation":0,"shape":"rectangle","copper":"component_side"})
    };
    let mut definition = json!({
        "format":"pcbcraft-footprint/1","library":"jumper-fixture","id":id,"revision":1,
        "name":id,"license":"MIT OR Apache-2.0",
        "source":{"kind":"original","reference":"test fixture","locator":"wire-jumper ratsnest tests"},
        "pads":[pad("1", -pitch_nm / 2), pad("2", pitch_nm / 2)],"graphics":[]
    });
    if jumper {
        definition["format"] = json!(CURRENT_FORMAT);
        definition["jumpers"] = json!([{"group":1,"pads":["1","2"]}]);
    }
    definition
}

/// R1 uses `first`, a part 5 mm wide with both pins on SIG, placed at x = 10 mm. R2 uses an
/// ordinary 2 mm part at x = 20 mm with pin 1 on SIG and pin 2 on OTHER. The accepted
/// connectivity is taken after placement. Every step is a shared command.
fn fixture(first: &Value) -> Session {
    fixture_pair(first, "plain-2", ["SIG", "OTHER"])
}

/// Place both packages through shared commands; the second may reuse the first definition.
fn fixture_pair(first: &Value, second: &str, second_nets: [&str; 2]) -> Session {
    let manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":"jumper-fixture","name":"Wire-jumper fixture","license":"MIT OR Apache-2.0"});
    let documents = json!({
        "library.json":manifest.to_string(),
        format!("footprints/{}.json", first["id"].as_str().unwrap()):first.to_string(),
        "footprints/plain-2.json":two_pads("plain-2", 2_000_000, false).to_string(),
    });
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply("library.load_source", &json!({"source":"jumper-fixture","documents":documents})).unwrap();
    for (index, (x_nm, names, definition)) in
        [(0, ["SIG", "SIG"], first["id"].as_str().unwrap()), (20_000_000, second_nets, second)].into_iter().enumerate()
    {
        s.apply(PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let symbol = &s.project().unwrap().symbols[index];
        let (component, pins) = (symbol.component_id(), symbol.pins());
        for (name, pin) in names.into_iter().zip(&pins) {
            s.apply(net_labels::ADD, &json!({"name":name,"style":"global","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":s.revision()}))
                .unwrap();
        }
        s.apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":"jumper-fixture","definition":definition,"definition_revision":1,
                "mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    for (index, x_nm) in [10_000_000, 20_000_000].into_iter().enumerate() {
        let component = s.project().unwrap().symbols[index].component_id();
        s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x_nm,"y_nm":10_000_000,"expected_revision":s.revision()})).unwrap();
    }
    s.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    s
}

fn ratsnest(project: &crate::Project) -> Ratsnest {
    project.board_view(project.board_target().unwrap()).unwrap().ratsnest().unwrap()
}

/// Each airwire as ("R1.1", "R2.1"): the part's place in the fixture and the pad number.
fn lines(s: &Session) -> Vec<(String, String)> {
    let project = s.project().unwrap();
    let name = |endpoint: &Endpoint| {
        let part = project.symbols.iter().position(|symbol| symbol.component == endpoint.terminal.component).unwrap() + 1;
        format!("R{part}.{}", endpoint.pad.number.as_str())
    };
    ratsnest(project).lines.iter().map(|line| (name(&line.from), name(&line.to))).collect()
}

fn pad_center(s: &Session, reference: &str, number: &str) -> Point {
    let footprint = view(s).footprints().find(|f| f.reference == reference).unwrap();
    footprint.pads.iter().find(|pad| pad.number == number).unwrap().center
}

/// A front-layer track from R2's SIG pad to R1's far pad, leaving both pads vertically by
/// 2 mm so it touches no other pad: R1's near pad is reached only through the jumper.
fn route_to_far_pad(s: &mut Session) {
    let (from, to) = (pad_center(s, "R2", "1"), pad_center(s, "R1", "1"));
    let y_nm = from.y_nm + 2_000_000;
    let points = [from, Point { x_nm: from.x_nm, y_nm }, Point { x_nm: to.x_nm, y_nm }, to];
    let (board, layer) = (view(s).target.board, copper_layers(s)[0]);
    s.apply(ADD_TRACKS, &json!({"board":board,"layer":layer,"width_nm":250_000,"points":points,"expected_revision":s.revision()})).unwrap();
}

fn unconnected_drc(s: &Session) -> usize {
    view(s).check_design(super::super::drc::Rules::default()).counts.get(&super::super::drc::Kind::Unconnected).copied().unwrap_or(0)
}

/// Done test. A two-pad footprint whose pads form jumper group 1 loads from a library, survives
/// save and reopen with its group, and routes as one connection: the ratsnest has no line
/// between the two pads, and one track to the far pad leaves nothing unrouted in ratsnest or DRC.
#[test]
fn jumper_group_loads_saves_and_routes_as_one_connection_with_no_line_between_its_pads() {
    let mut session = fixture(&two_pads("jumper-2", 5_000_000, true));
    let project = session.snapshot().unwrap();
    let reopened = decode_documents(&encode_documents(project.clone()).unwrap()).unwrap();
    let definition = reopened.board.definition_for(&reopened.board.footprints[0]).unwrap();
    assert_eq!(definition.format, CURRENT_FORMAT);
    assert_eq!(json!(definition.jumpers), json!([{"group":1,"pads":["1","2"]}]));
    let inspected = session.inspect();
    assert_eq!(inspected["board"]["footprints"][0]["jumpers"], json!(definition.jumpers));
    assert!(inspected["board"]["footprints"][1].get("jumpers").is_none());
    assert_eq!(ratsnest(&reopened), ratsnest(&project));

    assert_eq!(lines(&session), [("R1.2".to_owned(), "R2.1".to_owned())], "only the jumper's near pad needs routing to R2");
    assert_eq!(unconnected_drc(&session), 1);
    route_to_far_pad(&mut session);
    assert_eq!(lines(&session), [], "the track reaches R1.1 and the jumper reaches R1.2");
    assert_eq!(unconnected_drc(&session), 0);
}

/// The same pads without a jumper group are two connections: the ratsnest joins them, and the
/// same track leaves the near pad unrouted in both ratsnest and DRC.
#[test]
fn the_same_pads_without_a_group_still_need_copper_between_them() {
    let mut session = fixture(&two_pads("plain-5", 5_000_000, false));
    assert_eq!(lines(&session), [("R1.1".to_owned(), "R1.2".to_owned()), ("R1.2".to_owned(), "R2.1".to_owned())]);
    assert_eq!(unconnected_drc(&session), 2);
    route_to_far_pad(&mut session);
    assert_eq!(lines(&session), [("R1.1".to_owned(), "R1.2".to_owned())]);
    assert_eq!(unconnected_drc(&session), 1);
}

/// A group needs two distinct pads of the footprint, a number in range, and a matching format.
#[test]
fn malformed_jumper_groups_are_refused_when_read() {
    let read = |definition: &Value| super::super::definition::read_saved(&serde_json::to_vec(definition).unwrap()).map(|_| ());
    let good = two_pads("jumper-2", 5_000_000, true);
    assert_eq!(read(&good), Ok(()));
    let mut cases = Vec::new();
    for (pointer, value) in [
        ("/jumpers/0/pads", json!(["1"])),
        ("/jumpers/0/pads", json!(["1", "3"])),
        ("/jumpers/0/group", json!(0)),
        ("/jumpers/0/group", json!(super::super::definition::MAX_JUMPER_GROUP + 1)),
        ("/jumpers", json!([{"group":1,"pads":["1","2"]},{"group":1,"pads":["1","2"]}])),
        ("/jumpers", json!([{"group":1,"pads":["1","2"]},{"group":2,"pads":["2","1"]}])),
        ("/jumpers", json!([])),
        ("/format", json!("pcbcraft-footprint/1")),
        ("/format", json!("pcbcraft-footprint/6")),
        ("/format", json!(ORIENTATION_FORMAT)),
    ] {
        let mut bad = good.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        cases.push(read(&bad).unwrap_err());
    }
    let mut no_groups = good.clone();
    no_groups.as_object_mut().unwrap().remove("jumpers");
    assert_eq!(read(&no_groups), Ok(()));
    let mut positional = good;
    positional["jumpers"] = json!([[1, ["1", "2"]]]);
    assert!(read(&positional).unwrap_err().contains("a jumper group object"));
    assert_eq!(&cases[..2], ["jumper group 1 joins at least two pads", "jumper pad 3 is not a pad of this footprint"]);
    assert_eq!(cases[2], "jumper group numbers run from 1 through 1024, not 0");
    assert_eq!(cases[3], "jumper group numbers run from 1 through 1024, not 1025");
    assert_eq!(cases[4], "jumper group 1 is listed more than once");
    assert_eq!(cases[5], "jumper pad 2 is listed more than once");
    assert!(cases[6].contains("at least one group"), "{}", cases[6]);
    let wrong_format = format!("jumper groups require footprint format {CURRENT_FORMAT}");
    for case in &cases[7..] {
        assert_eq!(case, &wrong_format);
    }
}

/// Schema-equivalent number spellings take the same path in library ingestion and pinned decode.
#[test]
fn whole_valued_group_numbers_agree_in_library_and_pinned_decoders() {
    let good = two_pads("jumper-2", 5_000_000, true);
    let s = fixture(&good);
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let bad_spelling = "jumper group must be a whole number from 1 through 1024";
    for (number, expected) in [
        (json!(1.0), Ok(1)),
        (json!(1024.0), Ok(1024)),
        (json!(1e2), Ok(100)),
        (json!(1), Ok(1)),
        (json!(1024), Ok(1024)),
        (json!(1.5), Err(bad_spelling)),
        (json!(0), Err("jumper group numbers run from 1 through 1024, not 0")),
        (json!(0.0), Err("jumper group numbers run from 1 through 1024, not 0")),
        (json!(-0.0), Err(bad_spelling)),
        (json!(-1), Err(bad_spelling)),
        (json!(1025), Err("jumper group numbers run from 1 through 1024, not 1025")),
        (json!(1025.0), Err("jumper group numbers run from 1 through 1024, not 1025")),
        (json!("1"), Err(bad_spelling)),
    ] {
        let mut definition = good.clone();
        definition["jumpers"][0]["group"] = number.clone();
        let mut catalog = Session::default();
        let loaded = catalog.execute("library.load_source", &json!({"source":"jumper-fixture","documents":{
            "library.json": json!({"format":crate::library::LIBRARY_FORMAT,"id":"jumper-fixture","name":"Wire-jumper fixture","license":"MIT OR Apache-2.0"}).to_string(),
            "footprints/jumper-2.json": definition.to_string()
        }})).unwrap();
        let source = loaded.as_array().unwrap().iter().find(|source| source["source"] == "jumper-fixture").unwrap();
        let mut changed = documents.clone();
        let (_, bytes) = changed.iter_mut().find(|(path, _)| path.ends_with("/jumper-2.r1.json")).unwrap();
        *bytes = serde_json::to_vec(&definition).unwrap();
        let result = decode_documents(&changed);
        match expected {
            Ok(group) => {
                assert_eq!(source["problems"], json!([]), "{number}: {source}");
                let project = result.unwrap();
                let definition = project.board.definition_for(&project.board.footprints[0]).unwrap();
                assert_eq!(definition.jumpers[0].group, group);
            }
            Err(expected_error) => {
                let problems = source["problems"].as_array().unwrap();
                assert_eq!(problems.len(), 1, "{number}: {source}");
                assert!(problems[0].as_str().unwrap().contains(expected_error), "{number}: {source}");
                let error = result.err().unwrap_or_else(|| panic!("pinned decoder accepted {number}"));
                assert!(error.contains(expected_error), "{number}: {error}");
            }
        }
    }
}

/// Two copies of one pinned group on a shared net still need one inter-placement airwire.
#[test]
fn repeated_placements_do_not_share_jumper_connectivity() {
    let s = fixture_pair(&two_pads("jumper-2", 5_000_000, true), "jumper-2", ["SIG", "SIG"]);
    assert_eq!(lines(&s), [("R1.2".into(), "R2.1".into())]);
}

/// Expand two real placements to a synthetic maximum-size mapping on the same accepted net.
/// Count actual index operations, not elapsed time or an inferred speedup.
#[test]
fn jumper_index_visits_a_1024_member_definition_once_across_placements() {
    let mut s = fixture_pair(&two_pads("jumper-2", 5_000_000, true), "jumper-2", ["SIG", "SIG"]);
    let mut project = (*s.snapshot().unwrap()).clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let key = board.footprints[0].key().unwrap();
    let definition = std::sync::Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    let template = definition.pads[0].clone();
    definition.pads = (1..=1024)
        .map(|i| {
            let mut pad = template.clone();
            pad.number = i.to_string();
            pad.center = Point { x_nm: (i % 32) * 250_000, y_nm: (i / 32) * 250_000 };
            pad
        })
        .collect();
    let numbers: Vec<_> = definition.pads.iter().map(|pad| pad.number.clone()).collect();
    definition.jumpers[0].pads.clone_from(&numbers);
    definition.validate().unwrap();
    let mapping: BTreeMap<String, crate::library::parts::PadIds> =
        serde_json::from_value(json!({"1": &numbers[..512], "2": &numbers[512..]})).unwrap();
    for footprint in &mut board.footprints {
        footprint.mapping = Some(mapping.clone());
    }
    s.open_snapshot(std::sync::Arc::new(project));
    INDEX_MEMBER_VISITS.set(0);
    INDEX_PROBES.set(0);
    let result = ratsnest(s.project().unwrap());
    assert_eq!(result.lines.len(), 1);
    assert!(result.missing.is_empty());
    assert_eq!(INDEX_MEMBER_VISITS.get(), 1024);
    assert_eq!(INDEX_PROBES.get(), 2048);
}

/// The published footprint codec keeps both capabilities; the editor still refuses orientation.
#[test]
fn orientation_and_jumpers_round_trip_without_allowing_editor_data_loss() {
    use crate::board::definition::{read_saved, write_saved};
    let mut value = two_pads("jumper-2", 5_000_000, true);
    let plain = read_saved(&serde_json::to_vec(&value).unwrap()).unwrap();
    for item in [crate::authoring::Item::edit_footprint(&plain), crate::authoring::Item::from_footprint(&plain)] {
        let item = item.unwrap();
        let reopened = crate::authoring::Item::decode(&item.encode().unwrap()).unwrap();
        assert_eq!(reopened.footprint().unwrap().jumpers, plain.jumpers);
    }
    value["orientation"] = json!({"polarized":true,"pin_1":"1","zero":"ipc-7351"});
    let parsed = read_saved(&serde_json::to_vec(&value).unwrap()).unwrap();
    let written: Value = serde_json::from_slice(&write_saved(&parsed).unwrap()).unwrap();
    assert_eq!(written, value);
    for edit in [crate::authoring::Item::edit_footprint(&parsed), crate::authoring::Item::from_footprint(&parsed)] {
        assert!(edit.unwrap_err().contains("assembly orientation"));
    }
}

/// Authoring Item::decode refuses format/kind mismatches around pcbcraft-library-item/12.
#[test]
fn item_decode_refuses_jumper_format_and_kind_mismatches() {
    use crate::authoring::{Action, Item, Kind, Session as AuthoringSession};

    let mut fp_session = AuthoringSession::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    fp_session.execute_change(0, Action::SetJumperGroup { group: 1, objects: vec![1, 2] }).unwrap();
    let encoded = fp_session.snapshot().encode().unwrap();
    let jumpered: Value = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(jumpered["format"], json!("pcbcraft-library-item/12"));
    assert!(Item::decode(&encoded).is_ok());

    let mut empty_v12 = jumpered.clone();
    empty_v12["jumper_groups"] = json!([]);
    assert_eq!(Item::decode(&serde_json::to_vec(&empty_v12).unwrap()).unwrap_err(), "Invalid or oversized native library item.");

    let mut omitted_v12 = jumpered.clone();
    omitted_v12.as_object_mut().unwrap().remove("jumper_groups");
    assert_eq!(Item::decode(&serde_json::to_vec(&omitted_v12).unwrap()).unwrap_err(), "Invalid or oversized native library item.");

    for format in ["pcbcraft-library-item/1", "pcbcraft-library-item/3", "pcbcraft-library-item/4", "pcbcraft-library-item/9"] {
        let mut wrong_format = jumpered.clone();
        wrong_format["format"] = json!(format);
        assert_eq!(
            Item::decode(&serde_json::to_vec(&wrong_format).unwrap()).unwrap_err(),
            "Invalid or oversized native library item.",
            "accepted {format} with jumper_groups"
        );
    }

    let symbol_bytes = Item::new(Kind::Symbol).unwrap().encode().unwrap();
    let symbol: Value = serde_json::from_slice(&symbol_bytes).unwrap();
    assert!(Item::decode(&symbol_bytes).is_ok());

    let mut symbol_with_jumpers = symbol.clone();
    symbol_with_jumpers["jumper_groups"] = json!([{"group": 1, "objects": ["1", "3"]}]);
    assert_eq!(Item::decode(&serde_json::to_vec(&symbol_with_jumpers).unwrap()).unwrap_err(), "Invalid or oversized native library item.");

    let mut symbol_v12_with_jumpers = symbol_with_jumpers;
    symbol_v12_with_jumpers["format"] = json!("pcbcraft-library-item/12");
    assert_eq!(Item::decode(&serde_json::to_vec(&symbol_v12_with_jumpers).unwrap()).unwrap_err(), "Invalid or oversized native library item.");

    let mut symbol_v12_empty = symbol;
    symbol_v12_empty["format"] = json!("pcbcraft-library-item/12");
    assert_eq!(Item::decode(&serde_json::to_vec(&symbol_v12_empty).unwrap()).unwrap_err(), "Invalid or oversized native library item.");
}

/// Format 8 and 9 refuse wire jumpers, format 18 accepts either pad-stack style (not mixed)
/// alongside jumpers and artwork-only definitions, and editor drafts revert cleanly between
/// library-item/12 and library-item/9.
#[test]
fn pad_stacks_and_jumpers_interoperate_in_format_18() {
    use crate::authoring::{Action, Item, Kind, Primitive, Session as AuthoringSession};
    use crate::board::definition::{JumperGroup, LAYER_PADSTACK_FORMAT, PADSTACK_FORMAT, basic_components, read_saved};
    use crate::board::padstack::{LandGeometry, LayerFeature, PadStack};

    let stack = PadStack { mounting_mask: Some(LayerFeature::Omitted), ..PadStack::default() };

    let mut legacy = basic_components("header-1x02-254").unwrap().as_ref().clone();
    let opposite = LandGeometry { width_nm: legacy.pads[0].width_nm + 30_000, ..legacy.pads[0].land() };
    legacy.format = PADSTACK_FORMAT.into();
    legacy.pads[0].opposite_copper = Some(opposite);
    legacy.jumpers = vec![JumperGroup { group: 1, pads: vec!["1".into(), "2".into()] }];
    assert_eq!(legacy.validate().unwrap_err(), format!("jumper groups require footprint format {CURRENT_FORMAT}"));
    legacy.format = CURRENT_FORMAT.into();
    assert!(read_saved(&serde_json::to_vec(&legacy).unwrap()).is_ok());

    let mut layered = basic_components("header-1x02-254").unwrap().as_ref().clone();
    layered.format = LAYER_PADSTACK_FORMAT.into();
    layered.pads[1].pad_stack = Some(Box::new(stack.clone()));
    layered.jumpers = vec![JumperGroup { group: 1, pads: vec!["1".into(), "2".into()] }];
    assert_eq!(layered.validate().unwrap_err(), format!("jumper groups require footprint format {CURRENT_FORMAT}"));
    layered.format = CURRENT_FORMAT.into();
    assert!(read_saved(&serde_json::to_vec(&layered).unwrap()).is_ok());

    layered.pads[0].opposite_copper = Some(opposite);
    assert_eq!(layered.validate().unwrap_err(), "footprint format does not match its authored pad stack");

    for format in [ORIENTATION_FORMAT, CURRENT_FORMAT] {
        let mut artwork_only = basic_components("resistor-0402").unwrap().as_ref().clone();
        artwork_only.format = format.into();
        artwork_only.pads.clear();
        artwork_only.validate().unwrap();
    }

    let mut item = Item::new(Kind::Footprint).unwrap();
    let pad_ids: Vec<u64> = item.objects.iter().filter_map(|(&id, p)| matches!(p, Primitive::Pad { .. }).then_some(id)).collect();
    if let Some(Primitive::Pad { pad }) = item.objects.get_mut(&pad_ids[0]) {
        pad.pad_stack = Some(Box::new(stack));
    }
    item.refresh_footprint_format();
    let mut editor = AuthoringSession::new(item, false).unwrap();
    let format_of = |snapshot: &Item| serde_json::to_value(snapshot).unwrap()["format"].as_str().unwrap().to_owned();
    assert_eq!(format_of(editor.snapshot().as_ref()), "pcbcraft-library-item/9");
    assert_eq!(editor.snapshot().native().unwrap()["format"], LAYER_PADSTACK_FORMAT);
    editor.execute_change(editor.revision(), Action::SetJumperGroup { group: 1, objects: pad_ids }).unwrap();
    assert_eq!(format_of(editor.snapshot().as_ref()), "pcbcraft-library-item/12");
    assert_eq!(editor.snapshot().native().unwrap()["format"], CURRENT_FORMAT);
    editor.execute_change(editor.revision(), Action::SetJumperGroup { group: 1, objects: Vec::new() }).unwrap();
    assert_eq!(format_of(editor.snapshot().as_ref()), "pcbcraft-library-item/9");
    assert_eq!(editor.snapshot().native().unwrap()["format"], LAYER_PADSTACK_FORMAT);
}
