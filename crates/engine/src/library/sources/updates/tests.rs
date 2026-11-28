use super::*;
use crate::{
    ASSIGN_FOOTPRINT, CommandError, PLACE_SYMBOL, Session,
    authoring::{
        Item as Draft, Kind as DraftKind,
        publishing::{new_library, prepare},
    },
    library::sources::{APPLY_ADOPTION, AVAILABLE_REVISIONS, Documents, LOAD, PREVIEW_ADOPTION, REMOVE, symbol_digest},
    persistence::{decode_documents, encode_documents},
};
use std::sync::{Arc, atomic::AtomicBool};

struct AdoptionState {
    project: Arc<crate::Project>,
    revision: u64,
    undo: Vec<crate::HistoryEntry>,
    redo: Vec<crate::HistoryEntry>,
    review: Option<Arc<adopt::Preview>>,
}

impl AdoptionState {
    fn capture(session: &Session) -> Self {
        Self {
            project: session.snapshot().unwrap(),
            revision: session.revision(),
            undo: session.undo.clone(),
            redo: session.redo.clone(),
            review: session.adoption_preview.clone(),
        }
    }

    fn assert_unchanged(&self, session: &Session) {
        assert!(Arc::ptr_eq(&self.project, &session.snapshot().unwrap()));
        assert_eq!(self.revision, session.revision());
        for (before, now) in [(&self.undo, &session.undo), (&self.redo, &session.redo)] {
            assert_eq!(before.len(), now.len());
            assert!(before.iter().zip(now).all(|(a, b)| a.same_entry(b)));
        }
        match (&self.review, &session.adoption_preview) {
            (Some(a), Some(b)) => assert!(Arc::ptr_eq(a, b)),
            (None, None) => (),
            _ => panic!("pending review changed"),
        }
    }
}

/// Publish independent synthetic symbols through the native authoring encoder.
fn symbols(last: u32) -> (Documents, Key) {
    let manifest = new_library("revision-demo", "Revision demo", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Draft::new(DraftKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut draft = first.item().as_ref().clone();
    draft.name = "Later drawing".into();
    draft.default_value = "New library default".into();
    let later = prepare(Arc::new(draft), &manifest, 1, Some(1), false).unwrap();
    let mut documents = first.documents().clone();
    // Publication reserves headroom for future edits. Source reading has no such authoring
    // restriction; exercise its full revision range with an independently encoded record.
    let mut native: Value = serde_json::from_str(later.documents().values().next().unwrap()).unwrap();
    native["revision"] = json!(last);
    documents.insert(format!("symbols/later-r{last}.json"), native.to_string());
    documents.insert("library.json".into(), manifest);
    let symbol = first.item().symbol().unwrap();
    (documents, Key { library: symbol.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: 1 })
}

/// Project pins are created only by the ordinary exact-digest placement command.
fn place(session: &mut Session, key: &Key) {
    let symbol = session.libraries().item(key).unwrap().symbol().unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":key.library,"definition":key.id,"definition_revision":key.revision,
        "definition_digest":symbol_digest(&symbol).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
}

/// Source loading is separate from authored project state, including in a boardless project.
fn fixture(last: u32) -> (Session, Documents, Key) {
    let (documents, key) = symbols(last);
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    (session, documents, key)
}

/// Exactly the two old instances are listed; current instances retain their pins. Querying
/// preserves bytes, snapshot ownership, revision, source generation and both history directions.
#[test]
fn available_revisions_lists_exactly_two_of_three_without_editing() {
    let (mut session, _, mut key) = fixture(2);
    place(&mut session, &key);
    place(&mut session, &key);
    key.revision = 2;
    place(&mut session, &key);
    session.apply("project.rename", &json!({"name":"Temporary name"})).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let before = session.snapshot().unwrap();
    let inspection = session.inspect();
    let bytes = encode_documents(before.clone()).unwrap();
    let catalog_generation = session.libraries().generation();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let instances: Vec<_> = before.components().map(|instance| instance.id()).collect();
    assert_eq!(report["outdated_instances"], json!(&instances[..2]));
    assert_eq!(report["instances"].as_array().unwrap().len(), 3);
    for row in &report["instances"].as_array().unwrap()[..2] {
        assert_eq!(row["items"][0]["status"], "Update available");
        assert_eq!(row["items"][0]["pinned"]["revision"], 1);
        assert_eq!(row["items"][0]["latest"]["revision"], 2);
        assert_eq!(row["items"][0]["latest_digest"].as_str().unwrap().len(), 64);
        assert!(row["items"][0]["diagnostic"].is_null());
    }
    assert_eq!(report["instances"][2]["items"][0]["status"], "Matches source");
    assert_eq!(report["revision"], session.revision());
    assert_eq!(report["project"], json!(before.id()));
    assert!(report["board"].is_null());
    assert_eq!(session.inspect(), inspection);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.libraries().generation(), catalog_generation);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    session.apply(AVAILABLE_REVISIONS, &Value::Null).unwrap();
    assert_eq!(session.inspect(), inspection);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.inspect()["project"]["name"], "Temporary name");
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
}

/// Keep a selected batch in one history step; its pins and unit drawings survive offline Save.
#[test]
fn adoption_updates_selected_symbol_text_in_one_undo_step() {
    let (mut session, _, mut key) = fixture(2);
    place(&mut session, &key);
    place(&mut session, &key);
    key.revision = 2;
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    let ids: Vec<_> = before.components().take(2).map(|component| component.id()).collect();
    let revision = session.revision();
    let params = json!({"instances":ids,"expected_revision":revision});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["changes"].as_array().unwrap().len(), 2);
    assert_eq!(preview["changes"][0]["fields"][0]["after"], "Later drawing");
    assert_eq!(preview["changes"][0]["fields"][1]["after"], "New library default");
    let mut apply = params;
    apply["preview"] = preview["preview"].clone();
    let applied = session.execute(APPLY_ADOPTION, &apply).unwrap();
    assert_eq!(applied["changes"], preview["changes"]);
    assert_eq!(applied["applied"], true);
    assert_eq!(session.revision(), revision + 1);
    let after = session.snapshot().unwrap();
    for (old, new) in before.components().zip(after.components()) {
        assert_eq!(old.id(), new.id());
        assert_eq!(old.value(), new.value());
        assert_eq!(old.reference(), new.reference());
        assert_eq!(new.definition.revision(), 2);
    }
    for (old, new) in before.symbols().iter().zip(after.symbols()) {
        assert_eq!(old.position, new.position);
        assert_eq!(new.definition.revision(), 2);
    }
    let saved = encode_documents(after).unwrap();
    let offline = decode_documents(&saved).unwrap();
    assert!(offline.components().all(|instance| instance.definition.revision() == 2));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
}

/// A mixed selection with an ineligible component cannot update even its first valid member.
#[test]
fn adoption_refuses_entire_batch_when_any_selected_root_cannot_advance() {
    let (mut session, _, mut key) = fixture(2);
    place(&mut session, &key);
    key.revision = 2;
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let ids: Vec<_> = before.components().map(|component| component.id()).collect();
    let revision = session.revision();
    let inspection = session.inspect();
    let mut params = json!({"instances":ids,"expected_revision":revision});
    assert!(session.execute(PREVIEW_ADOPTION, &params).unwrap_err().to_string().contains("Matches source"));
    let review = session.execute(PREVIEW_ADOPTION, &json!({"instances":[ids[0]],"expected_revision":revision})).unwrap();
    params["preview"] = review["preview"].clone();
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("selected instances changed after review"));
    assert_eq!(session.inspect(), inspection);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An intervening edit defeats both the old expected revision and an attempted restamp.
#[test]
fn adoption_refuses_stale_project_preview_even_when_expected_revision_is_restamped() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let instance = session.project().unwrap().components().next().unwrap().id();
    let mut params = json!({"instances":[instance],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = preview["preview"].clone();
    session.apply("project.rename", &json!({"name":"New name after preview"})).unwrap();
    let current = session.snapshot().unwrap();
    let state = AdoptionState::capture(&session);
    assert!(matches!(session.execute(APPLY_ADOPTION, &params), Err(CommandError::StaleRevision { .. })));
    state.assert_unchanged(&session);
    params["expected_revision"] = json!(session.revision());
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("project changed after review"));
    state.assert_unchanged(&session);
    assert!(Arc::ptr_eq(&current, &session.snapshot().unwrap()));
}

/// A first named save adopts a new project snapshot without advancing the edit revision.
#[test]
fn adoption_refuses_preview_after_saved_name_adoption_at_the_same_revision() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let original = session.snapshot().unwrap();
    let instance = original.components().next().unwrap().id();
    let revision = session.revision();
    let mut params = json!({"instances":[instance],"expected_revision":revision});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = preview["preview"].clone();
    let saved = Arc::new(original.renamed("Named on disk").unwrap());
    assert!(session.adopt_saved_metadata(&original, &saved));
    assert_eq!(session.revision(), revision);
    let state = AdoptionState::capture(&session);
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("project changed after review"));
    state.assert_unchanged(&session);
    assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
}

/// A new review replaces the previous confirmation even when all reviewed inputs match.
/// A successful apply consumes the latest confirmation.
#[test]
fn adoption_uses_only_the_latest_unspent_preview() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let revision = session.revision();
    let mut params = json!({"instances":[instance],"expected_revision":revision});
    let first = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    let latest = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(first["changes"], latest["changes"]);
    assert_ne!(first["preview"], latest["preview"]);
    params["preview"] = first["preview"].clone();
    let state = AdoptionState::capture(&session);
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("different or superseded"));
    state.assert_unchanged(&session);
    params["preview"] = latest["preview"].clone();
    let result = session.execute(APPLY_ADOPTION, &params).unwrap();
    assert_eq!(result["changes"], latest["changes"]);
    assert_eq!(session.revision(), revision + 1);
    let state = AdoptionState::capture(&session);
    params["expected_revision"] = json!(session.revision());
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("no review is pending"));
    state.assert_unchanged(&session);
}

/// A source change need not edit the project to invalidate its reviewed exact pins.
#[test]
fn adoption_refuses_stale_catalog_generation_without_changing_the_project() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let mut params = json!({"instances":[instance],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = preview["preview"].clone();
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    assert_eq!(session.revision(), preview["revision"].as_u64().unwrap());
    let state = AdoptionState::capture(&session);
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("library sources changed after review"));
    state.assert_unchanged(&session);
}

/// A newer review or an equal-revision save invalidates detached results before the grant.
#[test]
fn prepared_adoption_rechecks_review_and_same_revision_snapshot_before_grant() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let base = session.snapshot().unwrap();
    let id = base.components().next().unwrap().id();
    let mut params = json!({"instances":[id],"expected_revision":session.revision()});
    let reviewed = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = reviewed["preview"].clone();
    let cancel = AtomicBool::new(false);
    let stale_apply = session.prepare_library_adoption(APPLY_ADOPTION, params.clone()).unwrap().run(&cancel).ok().unwrap();
    params.as_object_mut().unwrap().remove("preview");
    session.execute(PREVIEW_ADOPTION, &params).unwrap();
    let state = AdoptionState::capture(&session);
    let grant = || -> Result<(), CommandError> { panic!("stale preparation must not request a commit grant") };
    assert!(session.commit_library_adoption(stale_apply, grant).unwrap_err().to_string().contains("review changed during preparation"));
    state.assert_unchanged(&session);
    let stale_preview = session.prepare_library_adoption(PREVIEW_ADOPTION, params).unwrap().run(&cancel).ok().unwrap();
    let saved = Arc::new(base.renamed("New save name").unwrap());
    assert!(session.adopt_saved_metadata(&base, &saved));
    let state = AdoptionState::capture(&session);
    assert!(session.commit_library_adoption(stale_preview, grant).unwrap_err().to_string().contains("project changed during preparation"));
    state.assert_unchanged(&session);
}

/// Build the maximum supported schematic directly so setup doesn't perform thousands of unrelated
/// transactions. Check both a tiny selection in that project and the command's 4096-instance bound.
#[test]
fn prepared_adoption_handles_max_selection_in_a_large_project() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let mut project = session.project().unwrap().clone();
    let part = project.components().next().unwrap().clone();
    let drawing = project.symbols()[0].clone();
    let component_count = crate::schematic::MAX_SYMBOLS;
    let selected = 4096;
    let mut placements = Vec::with_capacity(component_count);
    let mut components = BTreeMap::new();
    for index in 0..component_count {
        let number = index + 1;
        let mut part = part.clone();
        part.ordinal = 2 * u64::try_from(number).unwrap();
        part.reference_number = number;
        part.reference = format!("U{number}");
        let mut placement = drawing.clone();
        placement.component = part.ordinal;
        placement.ordinal = part.ordinal + 1;
        placement.position.x_nm = 10_000_000 + i64::try_from(index % 100).unwrap() * 1_000_000;
        placement.position.y_nm = 10_000_000 + i64::try_from(index / 100).unwrap() * 1_000_000;
        components.insert(part.ordinal, part);
        placements.push(placement);
    }
    project.components = Arc::new(components);
    project.sheet_mut().symbols = Arc::new(placements);
    session.open_snapshot(Arc::new(project));
    let state = AdoptionState::capture(&session);
    let ids: Vec<_> = state.project.components().take(selected).map(|c| c.id()).collect();
    let mut params = json!({"instances":ids,"expected_revision":session.revision()});
    let canceled = AtomicBool::new(true);
    let pending = session.prepare_library_adoption(PREVIEW_ADOPTION, params.clone()).unwrap();
    assert!(matches!(pending.run(&canceled), Err(CommandError::Unavailable(_))));
    state.assert_unchanged(&session);
    let one = json!({"instances":[ids[0]],"expected_revision":session.revision()});
    let small_review = session.execute(PREVIEW_ADOPTION, &one).unwrap();
    assert_eq!(small_review["changes"].as_array().unwrap().len(), 1);
    let timed = std::time::Instant::now();
    let review = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    eprintln!("adoption preview: {component_count} components, {selected} selected, {:?}", timed.elapsed());
    assert_eq!(review["changes"].as_array().unwrap().len(), selected);
    params["preview"] = review["preview"].clone();
    // Validate cancellation during the new pin-closure pass, not merely before work:
    // params, sorted IDs, old inventory, plans, components and placements each cost N
    // checkpoints; entry and the single sheet cost two more. Advance into the last pass.
    let state_at_apply = AdoptionState::capture(&session);
    let cancel = AtomicBool::new(false);
    let mut in_progress = session.prepare_library_adoption(APPLY_ADOPTION, params.clone()).unwrap().into_preparation();
    assert!(in_progress.step(6 * selected + 2 + 12, &cancel).is_pending());
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(matches!(in_progress.step(1, &cancel), std::task::Poll::Ready(Err(CommandError::Unavailable(_)))));
    state_at_apply.assert_unchanged(&session);
    let timed = std::time::Instant::now();
    let applied = session.execute(APPLY_ADOPTION, &params).unwrap();
    eprintln!("adoption apply: {component_count} components, {selected} selected, {:?}", timed.elapsed());
    assert_eq!(applied["changes"], review["changes"]);
    let project = session.project().unwrap();
    assert_eq!(project.components().filter(|c| c.definition.revision() == 2).count(), selected);
    assert_eq!(project.symbols().iter().filter(|p| p.definition.revision() == 2).count(), selected);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &state.project));
}

/// Compare the narrowly allowed edit with ordinary edit preparation on a wired schematic.
#[test]
fn adoption_keeps_electrical_identity_and_unchanged_board_inputs() {
    let (documents, key) = symbols(2);
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    place(&mut session, &key);
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":25_400_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let drawings = session.project().unwrap().symbols();
    let from = json!({"symbol":drawings[0].id(),"terminal":"1"});
    let to = json!({"symbol":drawings[1].id(),"terminal":"1"});
    session.apply(crate::CONNECT_PINS, &json!({"from":from,"to":to,"expected_revision":session.revision()})).unwrap();
    let before = session.snapshot().unwrap();
    let project = before.as_ref();
    let instances: Vec<_> =
        project.components().filter(|component| component.definition.library == key.library).map(|component| component.id()).collect();
    let mut params = json!({"instances":instances,"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = preview["preview"].clone();
    let report = session.execute(APPLY_ADOPTION, &params).unwrap();
    let after = session.snapshot().unwrap();
    assert!(Arc::ptr_eq(&before.board, &after.board));
    assert!(Arc::ptr_eq(&before.units, &after.units));
    assert!(Arc::ptr_eq(&before.schematic_packages, &after.schematic_packages));
    assert!(Arc::ptr_eq(&before.net_registry, &after.net_registry));
    assert!(Arc::ptr_eq(&before.part_group_memberships, &after.part_group_memberships));
    assert_eq!(before.numeric_id_high_water, after.numeric_id_high_water);
    let old_nets = before.netlist().unwrap().netlist;
    let new_nets = after.netlist().unwrap().netlist;
    assert!(!old_nets.nets.is_empty());
    assert_eq!(old_nets.nets, new_nets.nets);
    assert_eq!(old_nets.unconnected, new_nets.unconnected);
    assert_eq!(report["revision"], preview["revision"].as_u64().unwrap() + 1);
    let adopted_bytes = encode_documents(after.clone()).unwrap();
    let (general, _) = Session::prepare_change_from_snapshot(Some(&before), false, after.as_ref().clone(), crate::Project::reconcile_nets).unwrap();
    assert_eq!(encode_documents(Arc::new(general)).unwrap(), adopted_bytes);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&after, &session.snapshot().unwrap()));
}

/// Missing, unavailable and older-only sources are unknown, not evidence of being current;
/// removing a source and reopening offline cannot manufacture an update.
#[test]
fn available_revisions_reports_unknown_sources_and_older_only_content() {
    let (mut session, documents, mut key) = fixture(2);
    key.revision = 2;
    place(&mut session, &key);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    session.mark_library_unavailable("demo");
    let unknown = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(unknown["instances"][0]["items"][0]["status"], "Source unavailable");
    assert!(unknown["instances"][0]["items"][0]["latest"].is_null());
    assert_eq!(unknown["outdated_instances"], json!([]));
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    let mut older = documents;
    older.retain(|path, _| !path.contains("-r2."));
    session.execute(LOAD, &json!({"source":"older","documents":older})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["instances"][0]["items"][0]["status"], "Source unavailable");
    assert_eq!(report["instances"][0]["items"][0]["latest"]["revision"], 1);
    assert_eq!(report["outdated_instances"], json!([]));
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let report = reopened.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["instances"][0]["items"][0]["status"], "Source unavailable");
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
}

/// A newer revision remains discoverable when the exact pin is absent from loaded sources.
#[test]
fn available_revisions_finds_newer_candidates_without_the_pinned_source() {
    let (mut session, mut documents, key) = fixture(2);
    place(&mut session, &key);
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    documents.retain(|path, _| !path.contains("-r1."));
    session.execute(LOAD, &json!({"source":"newer-only","documents":documents})).unwrap();
    let missing = session.libraries().item(&key).unwrap_err();
    assert_eq!(missing, format!("Unavailable Symbol {}/{} r1.", key.library, key.id));
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let instance = session.project().unwrap().components().next().unwrap().id();
    assert_eq!(report["outdated_instances"], json!([instance]));
    let row = &report["instances"][0]["items"][0];
    assert_eq!(row["pinned"], json!(key));
    assert_eq!(row["status"], "Update available");
    assert_eq!(row["latest"]["revision"], 2);
    assert_eq!(row["latest_digest"].as_str().unwrap().len(), 64);
    assert!(row["diagnostic"].is_null());
}

/// A quarantined newest revision cannot fall back to an older valid update. Conflicting
/// pinned content likewise never advertises safe availability under an immutable address.
#[test]
fn available_revisions_preserves_conflicts_without_latest_fallback() {
    let (mut session, documents, key) = fixture(3);
    place(&mut session, &key);
    let mut middle = documents.clone();
    let path = middle.keys().find(|path| path.contains("-r3.")).unwrap().clone();
    let mut symbol: Value = serde_json::from_str(&middle.remove(&path).unwrap()).unwrap();
    symbol["revision"] = json!(2);
    middle.insert("symbols/middle-r2.json".into(), symbol.to_string());
    session.execute(LOAD, &json!({"source":"middle","documents":middle})).unwrap();
    let mut changed = documents.clone();
    let path = changed.keys().find(|path| path.contains("-r3.")).unwrap().clone();
    let mut symbol: Value = serde_json::from_str(&changed[&path]).unwrap();
    symbol["name"] = json!("Conflicting drawing");
    changed.insert(path, symbol.to_string());
    session.execute(LOAD, &json!({"source":"conflict","documents":changed})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([]));
    let row = &report["instances"][0]["items"][0];
    assert_eq!(row["status"], "Conflict");
    assert_eq!(row["latest"]["revision"], 3);
    assert!(row["latest_digest"].is_null());
    assert!(row["diagnostic"].as_str().unwrap().contains("Conflicting Symbol"));
    session.execute(REMOVE, &json!({"source":"conflict"})).unwrap();
    let mut changed = documents;
    let path = changed.keys().find(|path| path.contains("-r1.")).unwrap().clone();
    let mut symbol: Value = serde_json::from_str(&changed[&path]).unwrap();
    symbol["name"] = json!("Conflicting pin");
    changed.insert(path, symbol.to_string());
    session.execute(LOAD, &json!({"source":"pin-conflict","documents":changed})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let row = &report["instances"][0]["items"][0];
    assert_eq!(row["status"], "Conflict");
    assert_eq!(row["pinned"]["revision"], 1);
    assert_eq!(row["latest"]["revision"], 3);
    assert_eq!(row["diagnostic"], "Pinned content conflicts with its loaded immutable address.");
    assert_eq!(report["outdated_instances"], json!([]));
}

/// Pin an owning part using an exact, attributed symbol from a registered source.
fn pinned_part_fixture() -> (Session, Documents, Key, PartDefinition) {
    use crate::{library::sources::part_digest, part_instances::PLACE_PART};

    let (mut session, mut documents, key) = fixture(2);
    let part = PartDefinition::read(
        &json!({"format":"pcbcraft-part/1","library":key.library,"id":"owned-part","revision":1,
        "name":"Pinned owning part","license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Revision query test","locator":"synthetic-native-record"},
        "symbol":{"library":key.library,"id":key.id,"revision":1},"packages":{}})
        .to_string(),
    )
    .unwrap();
    documents.insert("parts/owned-r1.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let digest = part_digest(session.libraries().resolve_part(&part.reference()).unwrap());
    session
        .apply(
            PLACE_PART,
            &json!({"library":key.library,"definition":part.id,"definition_revision":1,
        "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    (session, documents, key, part)
}

/// A text-only generic update preserves its exact symbol dependency and instance values.
#[test]
fn adoption_advances_generic_part_name_with_the_exact_same_dependencies() {
    let (mut session, mut documents, _, mut part) = pinned_part_fixture();
    part.name = "New generic title".into();
    part.revision = 2;
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let before = session.snapshot().unwrap();
    let old = before.components().next().unwrap();
    let mut params = json!({"instances":[old.id()],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"][0]["fields"][0]["after"], part.name);
    params["preview"] = preview["preview"].clone();
    session.execute(APPLY_ADOPTION, &params).unwrap();
    let after = session.snapshot().unwrap();
    let new = after.components().next().unwrap();
    assert!(Arc::ptr_eq(&old.definition, &new.definition));
    assert_eq!(old.value(), new.value());
    assert_eq!(new.part.as_ref().unwrap().resolved.definition.revision, 2);
}

/// A harmless-looking revision changing only a rendered line is outside non-geometric adoption.
#[test]
fn adoption_refuses_changed_symbol_drawing_geometry() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let manifest = new_library("shape-demo", "Shape demo", "MIT OR Apache-2.0").unwrap();
    let raw = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-library/symbols/resistor.json"));
    let mut later: Value = serde_json::from_str(raw).unwrap();
    later["revision"] = json!(3);
    later["units"][0]["drawing"][0]["to_nm"][0] = json!(-3_000_000);
    let docs =
        Documents::from([("library.json".into(), manifest), ("symbols/r2.json".into(), raw.into()), ("symbols/r3.json".into(), later.to_string())]);
    session.execute(LOAD, &json!({"source":"shape-demo","documents":docs})).unwrap();
    place(&mut session, &Key { library: "shape-demo".into(), kind: Kind::Symbol, id: "resistor".into(), revision: 2 });
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let response = session.execute(PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":session.revision()}));
    assert!(response.unwrap_err().to_string().contains("changes symbol structure"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// A replacement can resolve normally in the catalog but conflict with a saved dependency.
/// Neither an equal owner nor a newer owner (with its exact old source absent) hides this.
#[test]
fn available_revisions_checks_shared_dependency_content_after_source_replacement() {
    let (mut session, mut documents, key, mut part) = pinned_part_fixture();
    let snapshot = session.snapshot().unwrap();
    let saved = encode_documents(snapshot.clone()).unwrap();
    let instance = snapshot.components().next().unwrap().id();
    let symbol_path = documents.keys().find(|path| path.starts_with("symbols/") && path.contains("-r1.")).unwrap().clone();
    let original_symbol = documents[&symbol_path].clone();
    let mut changed: Value = serde_json::from_str(&original_symbol).unwrap();
    changed["name"] = json!("Different content at the same address");
    documents.insert(symbol_path.clone(), changed.to_string());

    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    for revision in [1, 2] {
        if revision == 2 {
            session.execute(REMOVE, &json!({"source":"replacement"})).unwrap();
            documents.remove("parts/owned-r1.json");
            part.revision = 2;
            documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
        }
        session.execute(LOAD, &json!({"source":"replacement","documents":documents})).unwrap();
        assert!(!session.libraries().conflicting(&key));
        assert!(session.libraries().resolve_part(&part.reference()).is_ok());
        let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
        let row = &report["instances"][0]["items"][0];
        assert_eq!(row["status"], "Conflict");
        assert_eq!(row["pinned"]["revision"], 1);
        assert_eq!(row["latest"]["revision"], revision);
        assert!(row["latest_digest"].is_null());
        assert_eq!(row["diagnostic"], format!("Pinned Symbol {}/{} r1 conflicts with its loaded immutable address.", key.library, key.id));
        assert_eq!(report["outdated_instances"], json!([]));
    }

    session.execute(REMOVE, &json!({"source":"replacement"})).unwrap();
    documents.insert(symbol_path, original_symbol);
    session.execute(LOAD, &json!({"source":"clean-newer-only","documents":documents})).unwrap();
    let old_owner = crate::library::parts::Reference { revision: 1, ..part.reference() };
    assert_eq!(session.libraries().resolve_part(&old_owner).unwrap_err(), format!("Unavailable Part {}/{} r1.", key.library, part.id));
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let row = &report["instances"][0]["items"][0];
    assert_eq!(row["status"], "Update available");
    assert_eq!(row["latest"]["revision"], 2);
    assert_eq!(row["latest_digest"].as_str().unwrap().len(), 64);
    assert!(row["diagnostic"].is_null());
    assert_eq!(report["outdated_instances"], json!([instance]));
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(snapshot).unwrap(), saved);
}

/// A quarantined pin remains the first diagnostic even when the newest part cannot resolve.
#[test]
fn available_revisions_keeps_pin_conflict_and_latest_failure_without_fallback() {
    let (mut session, mut documents, key, mut part) = pinned_part_fixture();
    let before = session.snapshot().unwrap();
    let mut changed_pin = part.clone();
    changed_pin.name = "Conflicting owning part".into();
    documents.insert("parts/owned-r1.json".into(), changed_pin.encode().unwrap());
    part.revision = 2;
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    let middle = part.reference();
    part.revision = 3;
    part.symbol.as_mut().unwrap().revision = 99;
    documents.insert("parts/owned-r3.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"conflict","documents":documents})).unwrap();
    let pin = Key { library: key.library.clone(), kind: Kind::Part, id: part.id.clone(), revision: 1 };
    assert!(session.libraries().conflicting(&pin));
    assert!(session.libraries().resolve_part(&middle).is_ok());
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let row = &report["instances"][0]["items"][0];
    assert_eq!(row["status"], "Conflict");
    assert_eq!(row["pinned"], json!(pin));
    assert_eq!(row["latest"]["revision"], 3);
    assert!(row["latest_digest"].is_null());
    assert_eq!(
        row["diagnostic"],
        format!("Pinned content conflicts with its loaded immutable address. Unavailable Symbol {}/{} r99.", key.library, key.id)
    );
    assert_eq!(report["outdated_instances"], json!([]));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Revision comparison includes the u32 boundary and never wraps to an older address.
#[test]
fn available_revisions_handles_maximum_revision_and_identity_neighbors() {
    let (mut session, mut documents, mut key) = fixture(u32::MAX);
    place(&mut session, &key);
    key.revision = u32::MAX;
    place(&mut session, &key);
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"].as_array().unwrap().len(), 1);
    assert_eq!(report["instances"][0]["items"][0]["latest"]["revision"], u32::MAX);
    assert_eq!(report["instances"][1]["items"][0]["status"], "Matches source");
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    for text in documents.values_mut().filter(|text| text.contains("pcbcraft-symbol/")) {
        let mut symbol: Value = serde_json::from_str(text).unwrap();
        symbol["id"] = json!("neighbor");
        *text = symbol.to_string();
    }
    session.execute(LOAD, &json!({"source":"neighbors","documents":documents})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([]));
    assert!(report["instances"][0]["items"][0]["latest"].is_null());
}

/// Standalone assignments report their footprint independently of the symbol, before a
/// board exists, using the same pin and mapping accepted by the shared assignment command.
#[test]
fn available_revisions_includes_standalone_footprint_choices() {
    let (mut session, mut documents, key) = fixture(2);
    let manifest = documents["library.json"].clone();
    let first = prepare(Arc::new(Draft::new(DraftKind::Footprint).unwrap()), &manifest, 0, None, false).unwrap();
    let mut later = first.item().as_ref().clone();
    later.name = "Later package".into();
    let second = prepare(Arc::new(later), &manifest, 1, Some(1), false).unwrap();
    documents.extend(first.documents().clone());
    documents.extend(second.documents().clone());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let mut current = key;
    current.revision = 2;
    place(&mut session, &current);
    let instance = session.project().unwrap().components().next().unwrap().id();
    let footprint = first.item().footprint().unwrap();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":instance,"library":footprint.library,"definition":footprint.id,
        "definition_revision":1,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([instance]));
    let items = report["instances"][0]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["pinned"], json!(current));
    assert_eq!(items[0]["status"], "Matches source");
    assert_eq!(items[1]["pinned"], json!({"library":footprint.library,"kind":"footprint","id":footprint.id,"revision":1}));
    assert_eq!(items[1]["status"], "Update available");
}

/// Native parts update as owning records: later drawings alone are not independent updates.
/// The highest unresolved dependency graph is surfaced, never replaced by an older candidate.
#[test]
fn available_revisions_uses_owning_parts_and_surfaces_unresolved_latest() {
    use crate::{
        library::{
            parts::{PartDefinition, Reference},
            sources::part_digest,
        },
        part_instances::PLACE_PART,
    };
    let (mut session, mut documents, key) = fixture(2);
    let mut part = PartDefinition::read(
        &json!({"format":"pcbcraft-part/1","library":key.library,"id":"owned-part","revision":1,
        "name":"Owned part","license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Revision query test","locator":"synthetic-native-record"},
        "symbol":{"library":key.library,"id":key.id,"revision":1},"packages":{}})
        .to_string(),
    )
    .unwrap();
    documents.insert("parts/owned-r1.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let reference = Reference { library: key.library.clone(), id: part.id.clone(), revision: 1 };
    let digest = part_digest(session.libraries().resolve_part(&reference).unwrap());
    session
        .apply(
            PLACE_PART,
            &json!({"library":key.library,"definition":part.id,"definition_revision":1,
        "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let current = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(current["outdated_instances"], json!([]));
    assert_eq!(current["instances"][0]["items"].as_array().unwrap().len(), 1);
    assert_eq!(current["instances"][0]["items"][0]["pinned"]["kind"], "part");
    assert_eq!(current["instances"][0]["items"][0]["status"], "Matches source");
    part.revision = 2;
    part.name = "Later owning part".into();
    part.symbol.as_mut().unwrap().revision = 2;
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([before.components().next().unwrap().id()]));
    assert_eq!(report["instances"][0]["items"][0]["latest"]["revision"], 2);
    part.revision = 3;
    part.symbol.as_mut().unwrap().revision = 99;
    documents.insert("parts/owned-r3.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let unresolved = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let item = &unresolved["instances"][0]["items"][0];
    assert_eq!(item["status"], "Unresolved");
    assert_eq!(item["latest"]["revision"], 3);
    assert!(item["latest_digest"].is_null());
    assert!(item["diagnostic"].as_str().unwrap().contains("99"));
    assert_eq!(unresolved["outdated_instances"], json!([]));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An unresolved highest part stays Unresolved even when it equals or predates the pin.
#[test]
fn available_revisions_surfaces_unresolved_equal_and_older_latest() {
    use crate::{
        library::{parts::PartDefinition, sources::part_digest},
        part_instances::PLACE_PART,
    };
    for pinned_revision in [1, 2] {
        let (mut session, mut documents, key) = fixture(2);
        let mut part = PartDefinition::read(
            &json!({"format":"pcbcraft-part/1","library":key.library,"id":"owned-part","revision":pinned_revision,
            "name":"Pinned owning part","license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Revision query test","locator":"synthetic-native-record"},
            "symbol":{"library":key.library,"id":key.id,"revision":1},"packages":{}})
            .to_string(),
        )
        .unwrap();
        documents.insert(format!("parts/owned-r{pinned_revision}.json"), part.encode().unwrap());
        session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
        let digest = part_digest(session.libraries().resolve_part(&part.reference()).unwrap());
        session
            .apply(
                PLACE_PART,
                &json!({"library":key.library,"definition":part.id,"definition_revision":pinned_revision,
                "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        let before = session.snapshot().unwrap();
        part.revision = 1;
        let unresolved =
            Documents::from([("library.json".into(), documents["library.json"].clone()), ("parts/owned-r1.json".into(), part.encode().unwrap())]);
        session.execute(LOAD, &json!({"source":"demo","documents":unresolved})).unwrap();
        let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
        let row = &report["instances"][0]["items"][0];
        assert_eq!(row["pinned"]["revision"], pinned_revision);
        assert_eq!(row["latest"]["revision"], 1);
        assert_eq!(row["status"], "Unresolved");
        assert!(row["latest_digest"].is_null());
        assert_eq!(row["diagnostic"], format!("Unavailable Symbol {}/{} r1.", key.library, key.id));
        assert_eq!(report["outdated_instances"], json!([]));
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}

/// Neighboring kinds and libraries cannot match a pin with the same item ID.
#[test]
fn available_revisions_keeps_identity_namespaces_separate() {
    let (mut session, documents, key) = fixture(2);
    place(&mut session, &key);
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    let manifest = documents["library.json"].clone();
    let mut footprint = Draft::new(DraftKind::Footprint).unwrap();
    footprint.id = key.id.clone();
    let mut neighbors = prepare(Arc::new(footprint), &manifest, 100, None, true).unwrap().documents().clone();
    neighbors.insert("library.json".into(), manifest);
    session.execute(LOAD, &json!({"source":"kind-neighbor","documents":neighbors})).unwrap();
    let mut other_library = documents.clone();
    let mut manifest: Value = serde_json::from_str(&other_library["library.json"]).unwrap();
    manifest["id"] = json!("other-library");
    other_library.insert("library.json".into(), manifest.to_string());
    session.execute(LOAD, &json!({"source":"library-neighbor","documents":other_library})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert!(report["instances"][0]["items"][0]["latest"].is_null());
    assert_eq!(report["outdated_instances"], json!([]));
    // Project-only is deliberate, not inferred from absence. Exercise the existing
    // classifier with an original local record, independent of source registrations.
    let original = super::super::NativeSource::load(&documents).unwrap();
    let mut local = original.items().iter().find(|item| item.key == key).unwrap().clone();
    local.key.library = "project-query-test".into();
    let local = inspect_revision(&Inventory::default(), &local, session.libraries());
    assert_eq!(local["status"], "Project-only");
    assert!(local["latest"].is_null());
}

/// No-project and malformed command parameters fail for the named reason without edits;
/// an empty project has no invented instance or source-current claims.
#[test]
fn available_revisions_validates_command_inputs_and_empty_projects() {
    let mut session = Session::default();
    assert!(!session.available(AVAILABLE_REVISIONS));
    let error = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(_)));
    assert!(error.to_string().contains("no project is open"));
    session.apply("project.new", &json!({})).unwrap();
    assert!(session.available(AVAILABLE_REVISIONS));
    let before = session.inspect();
    for params in [json!({"unexpected":true}), json!([]), json!(1), json!("bad")] {
        let error = session.execute(AVAILABLE_REVISIONS, &params).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)));
        assert!(error.to_string().contains("parameter"), "{error}");
        assert_eq!(session.inspect(), before);
    }
    let report = session.execute(AVAILABLE_REVISIONS, &Value::Null).unwrap();
    assert_eq!(report["instances"], json!([]));
    assert_eq!(report["outdated_instances"], json!([]));
}

/// A real confirmation goes stale when a newer candidate loads at the same project revision:
/// Apply refuses it and leaves the snapshot, its saved bytes and both history directions alone.
#[test]
fn adoption_refuses_a_real_preview_after_a_newer_candidate_loads() {
    let (mut session, documents, key) = fixture(2);
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let instance = before.components().next().unwrap().id();
    let revision = session.revision();
    let mut params = json!({"instances":[instance],"expected_revision":revision});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"][0]["to"]["revision"], 2);
    // Reload the same source with a third revision: the project revision does not move.
    let mut newer = documents.clone();
    let mut third: Value = serde_json::from_str(&newer["symbols/later-r2.json"]).unwrap();
    third["revision"] = json!(3);
    third["name"] = json!("Third drawing");
    newer.insert("symbols/later-r3.json".into(), third.to_string());
    session.execute(LOAD, &json!({"source":"demo","documents":newer})).unwrap();
    assert_eq!(session.revision(), revision);
    let (undo, redo) = (session.undo.len(), session.redo.len());
    params["preview"] = preview["preview"].clone();
    let error = session.execute(APPLY_ADOPTION, &params).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)));
    assert!(error.to_string().contains("library sources changed after review"), "{error}");
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), (undo, redo));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    params.as_object_mut().unwrap().remove("preview");
    let fresh = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(fresh["changes"][0]["to"]["revision"], 3);
    assert_ne!(fresh["preview"], preview["preview"]);
}

/// Adopting one of two instances leaves the other on its original revision, also after Save,
/// reopen and a fresh query; Undo restores both.
#[test]
fn adoption_of_one_instance_keeps_the_other_on_its_original_revision() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    let ids: Vec<_> = before.components().map(|component| component.id()).collect();
    let mut params = json!({"instances":[ids[0]],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"].as_array().unwrap().len(), 1);
    params["preview"] = preview["preview"].clone();
    session.execute(APPLY_ADOPTION, &params).unwrap();
    let revisions = |project: &Project| project.components().map(|component| component.definition.revision()).collect::<Vec<_>>();
    assert_eq!(revisions(&session.snapshot().unwrap()), [2, 1]);
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([ids[1]]));
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(revisions(&reopened.snapshot().unwrap()), [2, 1]);
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
}

/// Any part change beyond its name, here a newer exact symbol dependency, is refused whole.
#[test]
fn adoption_refuses_a_generic_part_whose_dependencies_change() {
    let (mut session, mut documents, key, mut part) = pinned_part_fixture();
    part.revision = 2;
    part.symbol = Some(Reference { library: key.library.clone(), id: key.id.clone(), revision: 2 });
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([instance]));
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":session.revision()})).unwrap_err();
    assert!(error.to_string().contains("changes part semantics or exact dependencies"), "{error}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An orderable selection pins the old generic part, so even a name-only update is refused.
#[test]
fn adoption_refuses_an_instance_with_a_manufacturer_selection() {
    use crate::{
        library::sources::{manufacturer_digest, part_digest},
        part_instances::PLACE_PART,
    };
    let mut documents: Documents = [
        ("library.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/library.json"))),
        ("symbols/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/symbols/resistor.json"))),
        (
            "footprints/resistor-0603.json",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/footprints/resistor-0603.json")),
        ),
        ("categories/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/categories/resistor.json"))),
        ("parts/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/parts/resistor.json"))),
        (
            "manufacturer-parts/test-resistor-100m.json",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
        ),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect();
    let mut part: Value = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"}});
    documents.insert("parts/resistor.json".into(), part.to_string());
    part["revision"] = json!(2);
    part["name"] = json!("Renamed generic resistor");
    documents.insert("parts/resistor-r2.json".into(), part.to_string());
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = part_digest(session.libraries().resolve_part(&reference).unwrap());
    let record = session.libraries().manufacturers_for(&reference).pop().unwrap();
    session
        .apply(
            PLACE_PART,
            &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":digest,
        "manufacturer":record.reference(),"manufacturer_digest":manufacturer_digest(&record),"x_nm":0,"y_nm":0,
        "expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap();
    assert!(instance.part.as_ref().unwrap().manufacturer.is_some());
    let instance = instance.id();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([instance]));
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":session.revision()})).unwrap_err();
    assert!(error.to_string().contains("orderable selection names the old exact generic part revision"), "{error}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Preview is a read: a read-only session gets the same changes, while Apply stays out of scope.
#[test]
fn read_only_sessions_preview_adoption_but_cannot_apply() {
    let (mut session, documents, key) = fixture(2);
    place(&mut session, &key);
    let project = session.snapshot().unwrap();
    let instance = project.components().next().unwrap().id();
    let expected = session.execute(PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":session.revision()})).unwrap();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    reader.install_library_source("demo", Arc::new(crate::library::sources::NativeSource::load(&documents).unwrap())).unwrap();
    let mut params = json!({"instances":[instance],"expected_revision":reader.revision()});
    let preview = reader.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"], expected["changes"]);
    assert_eq!(reader.apply(PREVIEW_ADOPTION, &params).unwrap(), reader.revision());
    params["preview"] = preview["preview"].clone();
    let error = reader.execute(APPLY_ADOPTION, &params).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::OutOfScope, "{error}");
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
}
