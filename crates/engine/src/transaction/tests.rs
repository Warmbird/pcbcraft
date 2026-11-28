use super::*;
use crate::{
    Project,
    board::setup::LayerPurpose,
    edits::{CommittedEdit, EditObserver},
    error_codes::ErrorCode,
    persistence::encode_packed,
};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

/// Start with a real board created by a shared command and no earlier undo history.
fn fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Transaction fixture","create_board":true})).unwrap();
    session.open_snapshot(session.snapshot().unwrap());
    session
}

/// Make a step that can allocate a fresh drawing UUID through ordinary board validation.
fn add_drawing(session: &Session) -> Value {
    let view = session.project().unwrap().boards().next().unwrap();
    let outline = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    json!({"command":ADD_DRAWING,"params":{"board":view.target.board,"layer":outline,
        "points":[{"x_nm":-4_000_000,"y_nm":0},{"x_nm":4_000_000,"y_nm":0}],"closed":false}})
}

/// Address the actual board, keeping the outer revision separate from its step parameters.
fn origin_at(session: &Session, anchor: Value) -> Value {
    let board = session.project().unwrap().board_target().unwrap().board;
    json!({"command":SET_PLACEMENT_ORIGIN,"params":{"board":board,"origin":anchor}})
}

#[derive(Debug, Default)]
struct Edits(Mutex<Vec<CommittedEdit>>);

impl EditObserver for Edits {
    /// The fixture counts committed edits, not initial history roots.
    fn opened(&self, _: Arc<Project>) {}

    /// Retain exactly what the live session would send to a recovery observer.
    fn committed(&self, edit: CommittedEdit) {
        self.0.lock().unwrap().push(edit);
    }
}

/// A third step rejected by the normal handler leaves packed save bytes, revision, history,
/// and the edit observer unchanged after two valid edits, one of which creates a UUID.
#[test]
fn rejected_third_step_preserves_archive_hash_revision_and_history() {
    let mut session = fixture();
    let original_origin = origin_at(&session, json!({"kind":"board_zero"}));
    let mut params = original_origin["params"].clone();
    params["expected_revision"] = json!(session.revision());
    session.apply(SET_PLACEMENT_ORIGIN, &params).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let archive = encode_packed(snapshot.clone()).unwrap();
    let hash = Sha256::digest(&archive);
    let crate::HistoryEntry::Project(Some(redo)) = &session.redo[0] else { panic!("expected a project redo entry") };
    let redo = redo.clone();
    let log = Arc::new(Edits::default());
    session.observe_edits(Some(log.clone()));

    let refusal = session
        .apply(
            APPLY_TRANSACTION,
            &json!({"expected_revision":revision,"steps":[
                add_drawing(&session),original_origin,
                {"command":DELETE_DRAWING,"params":{"drawing":"00000000-0000-4000-8000-000000000001"}}
            ]}),
        )
        .unwrap_err();

    assert_eq!(refusal.code(), ErrorCode::NotFound);
    assert_eq!(refusal.details(), json!({"failed_index":2}));
    assert_eq!(refusal.to_string(), "transaction step 2 failed: unknown board drawing");
    assert_eq!(session.revision(), revision);
    let after = session.snapshot().unwrap();
    assert!(Arc::ptr_eq(&snapshot, &after));
    let after_archive = encode_packed(after).unwrap();
    assert_eq!(Sha256::digest(&after_archive), hash);
    assert_eq!(after_archive, archive);
    assert!(session.undo.is_empty());
    assert_eq!(session.redo.len(), 1);
    let crate::HistoryEntry::Project(Some(after_redo)) = &session.redo[0] else { panic!("expected a project redo entry") };
    assert!(Arc::ptr_eq(&redo, after_redo));
    assert!(log.0.lock().unwrap().is_empty());
}

/// A valid standalone preview is not an edit step. Refusing it rolls back the prior drawing.
#[test]
fn symbol_field_preview_refuses_batch_without_publication() {
    let mut session = fixture();
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let mut origin = origin_at(&session, json!({"kind":"board_zero"}))["params"].clone();
    origin["expected_revision"] = json!(session.revision());
    session.apply(SET_PLACEMENT_ORIGIN, &origin).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let crate::HistoryEntry::Project(Some(undo)) = &session.undo[0] else { panic!("expected a project undo entry") };
    let undo = undo.clone();
    let crate::HistoryEntry::Project(Some(redo)) = &session.redo[0] else { panic!("expected a project redo entry") };
    let redo = redo.clone();
    let log = Arc::new(Edits::default());
    session.observe_edits(Some(log.clone()));

    let symbol = &session.inspect()["project"]["schematic"]["symbols"][0]["id"];
    let preview = json!({"symbol":symbol,"reference":"R1","value":"220R","dry_run":true,"expected_revision":revision});
    let report = session.execute(SET_SYMBOL_FIELDS, &preview).unwrap();
    assert_eq!(report["provisional"], true);
    assert!(!report["changes"].as_array().unwrap().is_empty());
    let refusal = session
        .apply(
            APPLY_TRANSACTION,
            &json!({"expected_revision":revision,"steps":[add_drawing(&session),
                {"command":SET_SYMBOL_FIELDS,"params":{"symbol":symbol,"reference":"R1","value":"220R","dry_run":true}}
            ]}),
        )
        .unwrap_err();

    assert_eq!(refusal.code(), ErrorCode::InvalidParams);
    assert_eq!(refusal.details(), json!({"failed_index":1}));
    assert!(refusal.to_string().contains("dry_run: true"));
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.undo.len(), 1);
    assert_eq!(session.redo.len(), 1);
    let crate::HistoryEntry::Project(Some(after_undo)) = &session.undo[0] else { panic!("expected a project undo entry") };
    let crate::HistoryEntry::Project(Some(after_redo)) = &session.redo[0] else { panic!("expected a project redo entry") };
    assert!(Arc::ptr_eq(&undo, after_undo));
    assert!(Arc::ptr_eq(&redo, after_redo));
    assert!(log.0.lock().unwrap().is_empty());
}

/// The last of two ordered origin changes wins; the drawing and its UUID come and go with a
/// single Undo/Redo. Only the outer edit reaches the observer and a new edit clears Redo.
#[test]
fn transaction_publishes_once_and_undo_redo_restore_both_edits() {
    let mut session = fixture();
    let mut prior = origin_at(&session, json!({"kind":"board_zero"}))["params"].clone();
    prior["expected_revision"] = json!(session.revision());
    session.apply(SET_PLACEMENT_ORIGIN, &prior).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let revision = session.revision();
    let history_root = session.history_root_revision();
    let before = session.snapshot().unwrap();
    let log = Arc::new(Edits::default());
    session.observe_edits(Some(log.clone()));
    let last = json!({"kind":"point","x_nm":300,"y_nm":700});
    let params = json!({"expected_revision":revision,"steps":[add_drawing(&session),
        origin_at(&session,json!({"kind":"board_zero"})),origin_at(&session,last.clone())]});
    let result = session.execute(APPLY_TRANSACTION, &params).unwrap();
    assert_eq!(result["revision"], revision + 1);
    assert_eq!(result["project"]["boards"][0]["placement_origin"]["authored"]["anchor"], last);
    assert_eq!(result["project"]["boards"][0]["drawings"].as_array().unwrap().len(), 1);
    assert_eq!(session.history_root_revision(), history_root);
    let after = session.snapshot().unwrap();
    {
        let updates = log.0.lock().unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].command, APPLY_TRANSACTION);
        assert_eq!(updates[0].params, params);
        assert!(Arc::ptr_eq(&updates[0].project, &after));
    }
    assert_eq!(session.undo.len(), 1);
    assert!(session.redo.is_empty());
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &session.snapshot().unwrap());
    session.apply("edit.redo", &Value::Null).unwrap();
    crate::assert_same_content(&after, &session.snapshot().unwrap());
}

/// Stale requests fail before inspecting the steps. The smallest and largest valid arrays of
/// no-ops preserve the snapshot and do not remove the ability to redo an earlier edit.
#[test]
fn transaction_rejects_outer_errors_and_limits_without_mutation() {
    let mut session = fixture();
    let mut prior = origin_at(&session, json!({"kind":"board_zero"}))["params"].clone();
    prior["expected_revision"] = json!(session.revision());
    session.apply(SET_PLACEMENT_ORIGIN, &prior).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let noop = origin_at(&session, Value::Null);
    for count in [1, MAX_STEPS] {
        let result = session.apply(APPLY_TRANSACTION, &json!({"expected_revision":revision,"steps":vec![noop.clone();count]})).unwrap();
        assert_eq!(result, revision);
    }
    for (params, code, details) in [
        (json!({"expected_revision":revision-1,"steps":false}), ErrorCode::StaleRevision, json!({"current_revision":revision})),
        (json!({"expected_revision":revision,"steps":[]}), ErrorCode::InvalidParams, json!({})),
        (json!({"expected_revision":revision,"steps":vec![noop;MAX_STEPS+1]}), ErrorCode::CapExceeded, json!({})),
    ] {
        let refused = session.apply(APPLY_TRANSACTION, &params).unwrap_err();
        assert_eq!(refused.code(), code);
        assert_eq!(refused.details(), details);
    }
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert!(session.undo.is_empty());
    assert_eq!(session.redo.len(), 1);
}

/// A disallowed, unknown, malformed or independently revisioned step cannot escape staging.
#[test]
fn transaction_refuses_ineligible_steps_at_their_exact_index() {
    let mut session = fixture();
    let revision = session.revision();
    let before = session.snapshot().unwrap();
    for (step, code, message) in [
        (json!(null), ErrorCode::InvalidParams, "needs only a command string and a params object"),
        (json!({"command":ADD_DRAWING,"params":null}), ErrorCode::InvalidParams, "needs only a command string and a params object"),
        (json!({"command":ADD_DRAWING,"params":{},"extra":true}), ErrorCode::InvalidParams, "needs only a command string and a params object"),
        (json!({"command":"unknown.edit","params":{}}), ErrorCode::UnknownCommand, "unknown command"),
        (json!({"command":APPLY_TRANSACTION,"params":{}}), ErrorCode::InvalidParams, "cannot run in an edit transaction"),
        (json!({"command":"edit.undo","params":{}}), ErrorCode::InvalidParams, "cannot run in an edit transaction"),
        (json!({"command":crate::ADD_TRACKS,"params":{}}), ErrorCode::InvalidParams, "cannot run in an edit transaction"),
        (
            json!({"command":SET_PLACEMENT_ORIGIN,"params":{"expected_revision":revision}}),
            ErrorCode::InvalidParams,
            "expected_revision belongs to the transaction",
        ),
    ] {
        let params = json!({"expected_revision":revision,"steps":[add_drawing(&session),step]});
        let refusal = session.apply(APPLY_TRANSACTION, &params).unwrap_err();
        assert_eq!(refusal.code(), code);
        assert_eq!(refusal.details(), json!({"failed_index":1}));
        assert!(refusal.to_string().contains(message), "{refusal}");
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert!(session.undo.is_empty());
}
