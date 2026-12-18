use std::sync::Arc;

use super::*;
use crate::{
    ASSIGN_FOOTPRINT, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM, SET_SYMBOL_FIELDS, SessionScope,
    board::update::PREVIEW_UPDATE, persistence::encode_documents,
};

fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Create real resistors in schematic order, but independently place them on the PCB.
fn fixture(positions: &[Option<(i64, i64)>]) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for (i, position) in positions.iter().enumerate() {
        edit(&mut session, PLACE_RESISTOR, json!({"x_nm":i as i64 * 10_000_000,"y_nm":0}));
        if let Some((x, y)) = *position {
            place_package(&mut session, "resistor-0603", json!({"1":"1","2":"2"}), json!([]), x, y);
        }
    }
    session
}

/// Give the last captured part a real package and place it at the supplied millimeter coordinates.
fn place_package(session: &mut Session, definition: &str, mapping: Value, unconnected: Value, x: i64, y: i64) {
    let component = session.project().unwrap().components().last().unwrap().id();
    let package = crate::board::definition::basic_components(definition).unwrap();
    edit(
        session,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,
            "mapping":mapping,"unconnected_pads":unconnected}),
    );
    edit(session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x * 1_000_000,"y_nm":y * 1_000_000}));
}

/// Give the other part or unit a real, independently scoped sheet.
fn add_sheet(session: &mut Session, name: &str) -> Uuid {
    edit(session, crate::sheets::CREATE_SHEET, json!({"name":name}));
    session.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target.id()
}

/// Board order drives the shared names, not placement or connectivity, in one undoable edit.
#[test]
fn board_order_renames_in_one_edit_without_changing_accepted_board_connectivity() {
    let mut session = fixture(&[Some((20, 20)), Some((0, 0)), Some((10, 20)), Some((20, 0)), Some((0, 20)), Some((10, 0))]);
    let symbols: Vec<_> = session.project().unwrap().all_symbols().map(SymbolPlacement::id).collect();
    for (symbol, reference) in symbols.iter().zip(["R18", "R15", "R32", "R11", "R25", "R9"]) {
        edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":"10k"}));
    }
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let snapshot = session.snapshot().unwrap();
    let before = encode_documents(snapshot.clone()).unwrap();
    let revision = session.revision();
    let preview = session.execute(PREVIEW, &json!({"options":{"source":"board","renumber_unlocked":true}})).unwrap();
    let report = &preview["annotation_preview"];
    assert_eq!(report["errors"], json!([]));
    assert_eq!(report["not_on_board"], json!([]));
    let rows = report["rows"].as_array().unwrap();
    let refs = |field: &str| rows.iter().map(|row| row[field].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(refs("current"), ["R15", "R9", "R11", "R25", "R32", "R18"]);
    assert_eq!(refs("proposed"), ["R1", "R2", "R3", "R4", "R5", "R6"]);
    assert_eq!(refs("side"), ["top"; 6]);
    assert_eq!(rows[1]["at"], json!({"x_nm":10_000_000,"y_nm":0}));
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));

    session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let project = session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let old_board = snapshot.board_view(snapshot.board_target().unwrap()).unwrap();
    let inspection = session.inspect();
    let symbols = inspection["project"]["schematic"]["symbols"].as_array().unwrap();
    for row in rows {
        let id = row["part_instance"].as_str().unwrap();
        let symbol = symbols.iter().find(|symbol| symbol["id"] == row["symbol"]).unwrap();
        assert_eq!(symbol["component_id"], id);
        assert_eq!(symbol["reference"], row["proposed"]);
        let placed = board.footprints().find(|footprint| footprint.component == id).unwrap();
        let was = old_board.footprints().find(|footprint| footprint.component == id).unwrap();
        assert_eq!((placed.id, placed.position), (was.id, was.position));
        assert_eq!(placed.reference, row["proposed"].as_str().unwrap());
    }
    assert_eq!(
        encode_documents(session.snapshot().unwrap()).unwrap()[&project.board_document_path().unwrap()],
        before[&project.board_document_path().unwrap()]
    );
    session.execute(PREVIEW_UPDATE, &json!({"expected_revision":session.revision()})).unwrap();
    assert!(session.cached_board_update().unwrap().changes.is_noop());
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Board-ordered annotation and Renumber by position share one reading key. A footprint 0.6 mm
/// below its row still reads first in that row, top precedes bottom, and both commands propose
/// the same reference for every part in the same order. Once the batch is applied, annotation
/// proposes no further change.
#[test]
fn board_annotation_and_renumber_by_position_share_one_order() {
    let mut session = fixture(&[Some((20, 20)), Some((0, 0)), Some((10, 20)), Some((20, 0)), Some((0, 20)), Some((10, 0)), Some((5, 0))]);
    let symbols: Vec<_> = session.project().unwrap().all_symbols().map(SymbolPlacement::id).collect();
    for (symbol, reference) in symbols.iter().zip(["R18", "R15", "R32", "R11", "R25", "R9", "R40"]) {
        edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":"10k"}));
    }
    let footprint_at = |session: &Session, x_mm: i64| {
        let footprints = session.project().unwrap().board.footprints();
        format!("footprint-{}", footprints.iter().find(|footprint| (footprint.x_nm, footprint.y_nm) == (x_mm * 1_000_000, 0)).unwrap().id)
    };
    // An exact-Y sort would read this footprint after (10, 0) and (20, 0).
    let nudged = footprint_at(&session, 0);
    edit(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":nudged,"x_nm":0,"y_nm":600_000,"rotation":0,"side":"front"}));
    let flipped = footprint_at(&session, 5);
    edit(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":flipped,"x_nm":5_000_000,"y_nm":0,"rotation":0,"side":"back"}));
    let board = session.project().unwrap().board_target().unwrap().board.to_string();

    let annotation = session.execute(PREVIEW, &json!({"options":{"source":"board","renumber_unlocked":true}})).unwrap();
    let report = &annotation["annotation_preview"];
    assert_eq!(report["errors"], json!([]));
    let rows = report["rows"].as_array().unwrap();
    let current: Vec<_> = rows.iter().map(|row| row["current"].as_str().unwrap()).collect();
    assert_eq!(current, ["R15", "R9", "R11", "R25", "R32", "R18", "R40"]);
    let annotated: Vec<_> = rows.iter().map(|row| (row["part_instance"].clone(), row["proposed"].clone())).collect();
    let proposed: Vec<_> = annotated.iter().map(|(_, reference)| reference.as_str().unwrap()).collect();
    assert_eq!(proposed, ["R1", "R2", "R3", "R4", "R5", "R6", "R7"]);

    let renumber = session.execute(crate::PREVIEW_REFERENCE_RENUMBER, &json!({"board":board,"expected_revision":session.revision()})).unwrap();
    let review = &renumber["back_annotation_preview"];
    let changes = review["changes"].as_array().unwrap();
    let renumbered: Vec<_> = changes.iter().map(|change| (change["part_instance"].clone(), change["after"].clone())).collect();
    assert_eq!(annotated, renumbered);

    let revision = session.revision();
    let apply = json!({"board":board,"token":review["token"],"expected_revision":revision});
    session.execute(crate::APPLY_REFERENCE_RENAME, &apply).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let again = session.execute(PREVIEW, &json!({"options":{"source":"board","renumber_unlocked":true}})).unwrap();
    let rows = again["annotation_preview"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 7);
    assert!(rows.iter().all(|row| row["current"] == row["proposed"]), "{rows:?}");
}

/// Both sides use top-view coordinates; unchanged parts reserve their names and a flip stales the review.
#[test]
fn board_sides_prefix_starts_locks_and_unplaced_parts_keep_their_scope() {
    let mut session = fixture(&[Some((20, 0)), Some((10, 0)), Some((0, 0)), None]);
    let ids: Vec<_> = session.project().unwrap().board.footprints().iter().map(|f| format!("footprint-{}", f.id)).collect();
    for (id, x) in ids.iter().zip([20, 10, 0]).skip(1) {
        edit(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":id,"x_nm":x * 1_000_000,"y_nm":0,"rotation":0,"side":"back"}));
    }
    let top = session.project().unwrap().symbols()[0].id();
    edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":top,"value":"10k","reference":"R1","designator_locked":true}));
    let revision = session.revision();
    let review =
        session.execute(PREVIEW, &json!({"options":{"source":"board","side":"bottom","renumber_unlocked":true,"prefix_starts":{"R":100}}})).unwrap();
    let report = &review["annotation_preview"];
    assert_eq!(report["errors"], json!([]));
    let rows = report["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["current"], "R3");
    assert_eq!(rows[0]["proposed"], "R100");
    assert_eq!(rows[1]["current"], "R2");
    assert_eq!(rows[1]["proposed"], "R101");
    assert_eq!(rows[1]["side"], "bottom");
    assert_eq!(report["not_on_board"].as_array().unwrap().len(), 1);
    assert_eq!(report["not_on_board"][0]["current"], "R4");

    edit(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":ids[1],"x_nm":10_000_000,"y_nm":0,"rotation":180,"side":"front"}));
    let stale = session.apply(APPLY, &json!({"token":review["token"]}));
    assert!(matches!(stale, Err(CommandError::StaleAnnotation { part_instances, .. }) if json!(part_instances) == json!([rows[1]["part_instance"]])));
    assert_eq!(session.revision(), revision + 1);
    let combined = session.execute(PREVIEW, &json!({"options":{"source":"board","renumber_unlocked":true}})).unwrap();
    let rows = combined["annotation_preview"]["rows"].as_array().unwrap();
    assert_eq!(rows[0]["current"], "R2");
    assert_eq!(rows[1]["current"], "R1");
    assert_eq!(rows[1]["locked"], true);
    assert_eq!(rows[1]["proposed"], "R1");
    assert_eq!(rows[2]["current"], "R3");
    // R4 is reserved by the unplaced resistor, even when its number is the requested start.
    let reserved =
        session.execute(PREVIEW, &json!({"options":{"source":"board","side":"top","renumber_unlocked":true,"prefix_starts":{"R":4}}})).unwrap();
    assert_eq!(reserved["annotation_preview"]["errors"][0]["code"], "start_collision");
}

/// A disposable prefix start leaves the sheet's authored range in control.
#[test]
fn board_prefix_start_does_not_override_a_saved_range() {
    let mut session = fixture(&[Some((0, 0)), Some((10, 0))]);
    let sheet = session.project().unwrap().sheet_target().id();
    edit(&mut session, ranges::SET, json!({"sheet":sheet,"ranges":[{"prefix":"R","start":300,"end":310}]}));
    let report = session.execute(PREVIEW, &json!({"options":{"source":"board","renumber_unlocked":true,"prefix_starts":{"R":100}}})).unwrap();
    let preview = &report["annotation_preview"];
    assert_eq!(preview["errors"], json!([]));
    assert_eq!(preview["rows"][0]["proposed"], "R300");
    assert_eq!(preview["rows"][1]["proposed"], "R301");
}

/// A board start and a suffixed saved range must not both claim the same displayed slot.
#[test]
fn board_prefix_start_shares_numeric_claims_in_both_physical_orders() {
    for ranged_first in [false, true] {
        let mut session = fixture(&[Some((if ranged_first { 20 } else { 0 }, 0))]);
        let default = session.project().unwrap().sheet_target().id();
        let ranged = add_sheet(&mut session, "Ranged");
        edit(&mut session, PLACE_RESISTOR, json!({"sheet":ranged,"x_nm":0,"y_nm":0}));
        let x = if ranged_first { 0 } else { 20 };
        place_package(&mut session, "resistor-0603", json!({"1":"1","2":"2"}), json!([]), x, 0);
        edit(&mut session, ranges::SET, json!({"sheet":ranged,"ranges":[{"prefix":"R","start":100,"end":100}]}));
        let options = json!({"source":"board","renumber_unlocked":true,"prefix_starts":{"R":100},
            "sheets":{(ranged.to_string()):{"suffix":"_A"}}});
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let reply = session.execute(PREVIEW, &json!({"options":options})).unwrap();
        let report = &reply["annotation_preview"];
        let (winner, loser) = if ranged_first { (ranged, default) } else { (default, ranged) };
        assert_eq!(report["rows"].as_array().unwrap().len(), 2);
        assert_eq!(report["rows"][0]["sheet"], json!(winner));
        assert_eq!(report["rows"][0]["proposed"], if ranged_first { "R100_A" } else { "R100" });
        assert_eq!(report["rows"][1]["sheet"], json!(loser));
        assert_eq!(report["rows"][1]["proposed"], report["rows"][1]["current"]);
        let errors = report["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["sheet"], json!(loser));
        assert_eq!(errors[0]["part_instance"], report["rows"][1]["part_instance"]);
        if ranged_first {
            assert_eq!(errors[0]["code"], "start_collision");
            assert_eq!(errors[0]["reference"], "R100");
        } else {
            assert_eq!(errors[0]["code"], "range_full");
            assert_eq!((&errors[0]["start"], &errors[0]["end"]), (&json!(100), &json!(100)));
        }
        assert!(
            matches!(session.apply(APPLY, &json!({"token":reply["token"]})), Err(CommandError::Unavailable(message)) if message.contains("preview errors"))
        );
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

        let symbol = session
            .project()
            .unwrap()
            .all_symbols()
            .find(|unit| json!(unit.id()) == report["rows"][if ranged_first { 0 } else { 1 }]["symbol"])
            .unwrap()
            .id();
        edit(&mut session, SET_SYMBOL_FIELDS, json!({"sheet":ranged,"symbol":symbol,"reference":"R100_A","value":"fixture"}));
        let footprint = format!("footprint-{}", session.project().unwrap().board.footprints()[1].id);
        edit(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":x * 1_000_000,"y_nm":0,"rotation":0,"side":"back"}));
        let mut top_only = options.clone();
        top_only["side"] = json!("top");
        let mut sheet_only = options;
        sheet_only.as_object_mut().unwrap().remove("sheets");
        // Each exclusion on its own keeps the other part's claim but removes its proposal.
        for params in [json!({"sheet":default,"options":sheet_only}), json!({"options":top_only})] {
            let preview = session.execute(PREVIEW, &params).unwrap();
            let report = &preview["annotation_preview"];
            assert_eq!(report["rows"].as_array().unwrap().len(), 1);
            assert_eq!(report["rows"][0]["sheet"], json!(default));
            assert_eq!(report["not_on_board"], json!([]));
            assert_eq!(report["errors"][0]["code"], "start_collision");
            assert_eq!(report["errors"][0]["reference"], "R100");
        }
        // With just an unrelated saved rule, two unranged literals may share this number.
        edit(&mut session, ranges::SET, json!({"sheet":ranged,"ranges":[{"prefix":"C","start":100,"end":100}]}));
        let control = session.execute(PREVIEW, &json!({"options":top_only})).unwrap();
        assert_eq!(control["annotation_preview"]["errors"], json!([]));
        assert_eq!(control["annotation_preview"]["rows"][0]["proposed"], "R100");
    }
}

/// Changing the representative unit must not change the saved pool of its one physical part.
#[test]
fn board_multi_unit_saved_policy_is_scope_invariant() {
    let mut session = fixture(&[]);
    let a = session.project().unwrap().sheet_target().id();
    let b = add_sheet(&mut session, "Other unit");
    session
        .execute(
            "library.load_source",
            &json!({"source":"board-range-fixture","documents":{
                "library.json":include_str!("../../../../examples/native-parts/library.json"),
                "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
            }}),
        )
        .unwrap();
    let definition = session.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    edit(
        &mut session,
        crate::PLACE_SYMBOL,
        json!({"sheet":a,"library":"parts-demo","definition":"dual-amplifier",
        "definition_revision":1,"definition_digest":digest,"unit":"b","x_nm":0,"y_nm":0}),
    );
    let part = session.project().unwrap().components().next().unwrap().id();
    edit(&mut session, crate::PLACE_UNIT, json!({"sheet":b,"component":part,"unit":"a","x_nm":0,"y_nm":0}));
    place_package(&mut session, "soic8", json!({"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6"}), json!(["7", "8"]), 20, 0);
    let original = session.project().unwrap().board.footprints()[0].id;
    let rule = |sheet, start, end| json!({"sheet":sheet,"ranges":[{"prefix":"U","start":start,"end":end}]});
    edit(&mut session, ranges::SET, rule(a, 150, 199));
    edit(&mut session, ranges::SET, rule(b, 200, 299));
    let params = |scope| {
        let mut params = json!({"options":{"source":"board","renumber_unlocked":true,"prefix_starts":{"U":300}}});
        if let Some(id) = scope {
            params["sheet"] = json!(id);
        }
        params
    };
    let check_row = |reply: &Value, scope: Option<Uuid>| {
        let report = &reply["annotation_preview"];
        assert_eq!(report["rows"].as_array().unwrap().len(), 1);
        assert_eq!(report["not_on_board"], json!([]));
        let row = &report["rows"][0];
        assert_eq!(row["part_instance"], part);
        assert_eq!(row["sheet"], json!(scope.unwrap_or(b))); // unit a is the whole-project representative
        assert_eq!(row["side"], "top");
        assert_eq!(row["at"], json!({"x_nm":20_000_000,"y_nm":0}));
    };
    let revision = session.revision();
    for scope in [None, Some(a), Some(b)] {
        let reply = session.execute(PREVIEW, &params(scope)).unwrap();
        check_row(&reply, scope);
        assert_eq!(reply["annotation_preview"]["errors"], json!([{"code":"range_policy_conflict","part_instance":part,"sheets":[a,b]}]));
        assert!(
            matches!(session.apply(APPLY, &json!({"token":reply["token"]})), Err(CommandError::Unavailable(message)) if message.contains("preview errors"))
        );
        assert_eq!(session.revision(), revision);
    }
    edit(&mut session, ranges::SET, json!({"sheet":b,"ranges":[]}));
    for scope in [None, Some(a), Some(b)] {
        let reply = session.execute(PREVIEW, &params(scope)).unwrap();
        check_row(&reply, scope);
        assert_eq!(reply["annotation_preview"]["errors"], json!([]));
        assert_eq!(reply["annotation_preview"]["rows"][0]["proposed"], "U150");
        if scope == Some(b) {
            let revision = session.revision();
            session.apply(APPLY, &json!({"token":reply["token"]})).unwrap();
            assert_eq!(session.revision(), revision + 1);
            let project = session.project().unwrap();
            assert_eq!(project.components().next().unwrap().id(), part);
            assert_eq!(project.components().next().unwrap().reference(), "U150");
            assert_eq!(project.all_symbols().count(), 2);
            assert_eq!(project.board.footprints().len(), 1);
            let placed = project.board_view(project.board_target().unwrap()).unwrap().footprints().next().unwrap();
            assert_eq!(placed.id, format!("footprint-{original}"));
            assert_eq!(placed.reference, "U150");
            let symbol = project.for_sheet(project.sheets().find(|page| page.target.id() == b).unwrap().target).unwrap().symbols()[0].id();
            edit(&mut session, SET_SYMBOL_FIELDS, json!({"sheet":b,"symbol":symbol,"reference":"U160","value":"fixture","designator_locked":true}));
        }
    }
    for scope in [None, Some(a), Some(b)] {
        let reply = session.execute(PREVIEW, &params(scope)).unwrap();
        check_row(&reply, scope);
        assert_eq!(reply["annotation_preview"]["errors"], json!([]));
        assert_eq!(reply["annotation_preview"]["rows"][0]["locked"], true);
        assert_eq!(reply["annotation_preview"]["rows"][0]["proposed"], "U160");
    }
}

/// Published source rules match command behavior, including the legacy omitted-source request.
#[test]
fn annotation_source_options_describe_the_runtime_combinations() {
    let schema = options::schema();
    assert_eq!(schema["properties"]["source"]["default"], "schematic");
    assert_eq!(schema["if"], json!({"anyOf":[{"required":["source"]},{"required":["side"]},{"required":["prefix_starts"]}]}));
    assert_eq!(
        schema["then"],
        json!({
            "required":["source"], "if":{"properties":{"source":{"const":"board"}}},
            "then":{"not":{"required":["origin"]}}, "else":{"not":{"anyOf":[{"required":["side"]},{"required":["prefix_starts"]}]}}
        })
    );
    let examples = schema["examples"].as_array().unwrap();
    let mut session = fixture(&[]);
    for (opts, board) in [
        (json!({}), false),
        (json!({"origin":"designator"}), false),
        (json!({"source":"schematic","origin":"designator"}), false),
        (json!({"source":"board"}), true),
        (json!({"source":"board","side":"top","prefix_starts":{"R":100}}), true),
    ] {
        let reply = session.execute(PREVIEW, &json!({"options":opts})).unwrap();
        assert_eq!(reply["annotation_preview"].get("not_on_board").is_some(), board, "{opts}");
    }
    for example in examples {
        assert!(session.execute(PREVIEW, &json!({"options":example})).is_ok(), "{example}");
    }
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    for opts in [
        json!({"side":"top"}),
        json!({"prefix_starts":{"R":100}}),
        json!({"side":"top","prefix_starts":{"R":100}}),
        json!({"source":"schematic","side":"bottom"}),
        json!({"source":"schematic","prefix_starts":{"R":100}}),
        json!({"source":"board","origin":"designator"}),
        json!({"source":"board","origin":"part_center"}),
    ] {
        assert!(matches!(session.execute(PREVIEW, &json!({"options":opts})), Err(CommandError::InvalidParams(_))), "{opts}");
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }
}

/// Schematic projects still preview without a board and reject board-only options.
#[test]
fn board_mode_requires_a_physical_board_and_valid_board_options() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    assert!(matches!(session.execute(PREVIEW, &json!({"options":{"source":"board"}})), Err(CommandError::Unavailable(_))));
    assert!(session.execute(PREVIEW, &json!({})).unwrap()["annotation_preview"].get("not_on_board").is_none());
    let mut session = fixture(&[]);
    for options in [
        json!({"side":"top"}),
        json!({"source":"board","origin":"designator"}),
        json!({"source":"board","side":null}),
        json!({"source":"board","prefix_starts":{"r":5}}),
        json!({"source":"board","prefix_starts":{"R":0}}),
    ] {
        assert!(matches!(session.execute(PREVIEW, &json!({"options":options})), Err(CommandError::InvalidParams(_))));
    }
}

/// Read-only sessions allow board-ordered previews and refuse Apply without mutating the project.
#[test]
fn read_only_session_previews_board_annotation_and_refuses_apply() {
    let writer = fixture(&[Some((20, 0)), Some((0, 0))]);
    let snapshot = writer.snapshot().unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(snapshot.clone());
    let revision = reader.revision();
    let preview = reader.execute(PREVIEW, &json!({"options":{"source":"board","renumber_unlocked":true}})).unwrap();
    assert_eq!(preview["annotation_preview"]["rows"][0]["proposed"], "R1");
    assert_eq!(preview["annotation_preview"]["rows"][1]["proposed"], "R2");
    assert_eq!(reader.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
    assert!(matches!(reader.apply(APPLY, &json!({"token":preview["token"]})), Err(CommandError::OutOfScope { command }) if command == APPLY));
    assert_eq!(reader.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
}

/// Integral JSON decimals, bounded prefix names, and schema guards match runtime parsing.
#[test]
fn board_options_match_schema_for_integral_decimals_and_prefix_names() {
    let schema = options::schema();
    assert_eq!(schema["properties"]["prefix_starts"]["propertyNames"], json!({"minLength":1,"maxLength":4,"not":{"pattern":"[^A-Z]"}}));
    assert_eq!(schema["properties"]["prefix_starts"]["maxProperties"], 64);

    let mut session = fixture(&[Some((0, 0))]);
    let sheet = session.project().unwrap().sheet_target().id();
    let before = session.snapshot().unwrap();
    let revision = session.revision();

    let integral_prefix: Value =
        serde_json::from_str(r#"{"options":{"source":"board","renumber_unlocked":true,"prefix_starts":{"R":1e2,"C":1000000.0}}}"#).unwrap();
    let reply = session.execute(PREVIEW, &integral_prefix).unwrap();
    assert_eq!(reply["annotation_preview"]["rows"][0]["proposed"], "R100");

    let integral_sheet: Value =
        serde_json::from_str(&format!(r#"{{"options":{{"source":"board","renumber_unlocked":true,"sheets":{{"{sheet}":{{"start":2e2}}}}}}}}"#))
            .unwrap();
    let reply = session.execute(PREVIEW, &integral_sheet).unwrap();
    assert_eq!(reply["annotation_preview"]["rows"][0]["proposed"], "R200");

    let mut too_many = serde_json::Map::new();
    for index in 0..65u8 {
        let key = format!("{}{}", char::from(b'A' + index / 26), char::from(b'A' + index % 26));
        too_many.insert(key, json!(1));
    }
    let bad_cases = [
        serde_json::from_str(r#"{"options":{"source":"board","prefix_starts":{"R":100.5}}}"#).unwrap(),
        serde_json::from_str(r#"{"options":{"source":"board","prefix_starts":{"R":0.0}}}"#).unwrap(),
        serde_json::from_str(r#"{"options":{"source":"board","prefix_starts":{"R":1000001.0}}}"#).unwrap(),
        serde_json::from_str(r#"{"options":{"source":"board","prefix_starts":{"R\n":100}}}"#).unwrap(),
        json!({"options":{"source":"board","prefix_starts":null}}),
        json!({"options":{"source":"board","prefix_starts":Value::Object(too_many)}}),
    ];
    for params in bad_cases {
        assert!(matches!(session.execute(PREVIEW, &params), Err(CommandError::InvalidParams(_))), "{params}");
    }
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}
