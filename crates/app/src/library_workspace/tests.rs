use super::*;
use crate::tests::click;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_engine::library::{parts::PartLink, sources};
use std::sync::Arc;
mod browser;
mod project;

/// Real native records exercise browsing independently of starter identities.
#[allow(clippy::unwrap_used)]
fn fixture(width: f32) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    let source = pcbcraft_storage::library::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts"))).unwrap();
    app.session.install_library_source("example-parts", Arc::new(source)).unwrap();
    app.place_library_workspace(&egui::Context::default(), Placement::Here).unwrap();
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(width, 950.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    // Keep external rows visible as the tree gains a separate Project branch.
    click(&mut h, "Built-in");
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    h
}

/// Click the real desktop ribbon action, inspect a non-empty shared check report, then close it.
/// The same capture must not change the project, Undo/Redo, library registration or source bytes.
#[test]
fn check_library_ribbon_displays_duplicate_pad_without_edits() {
    use pcbcraft_engine::authoring::{Item, Kind, publishing};
    use std::{
        fs,
        time::{Duration, Instant},
    };
    let root = tempfile::tempdir().unwrap();
    let manifest = publishing::new_library("check-workshop", "Check workshop", "MIT OR Apache-2.0").unwrap();
    fs::write(root.path().join("library.json"), &manifest).unwrap();
    fs::create_dir(root.path().join("footprints")).unwrap();
    let prepared = publishing::prepare(Arc::new(Item::new(Kind::Footprint).unwrap()), &manifest, 0, None, false).unwrap();
    let (path, text) = prepared.documents().iter().next().unwrap();
    let mut native: Value = serde_json::from_str(text).unwrap();
    let pads = native["pads"].as_array_mut().unwrap();
    let duplicate = pads[0].clone();
    pads.push(duplicate);
    let native = native.to_string();
    fs::write(root.path().join(path), &native).unwrap();

    let mut h = fixture(1800.);
    let app = h.state_mut();
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "check-workshop".into(),
        path: root.path().to_string_lossy().into_owned(),
        name: "Check workshop".into(),
        writable: false,
    });
    app.views.active.library.as_mut().unwrap().source = Some("check-workshop".into());
    let snapshot = app.session.snapshot().unwrap();
    let before = app.session.inspect();
    let registered = app.library_sources.storage_text();
    h.run();
    click(&mut h, "Check the selected native folder for duplicate pads and package-map findings");
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.query_by_label("Library findings: 1").is_none() {
        assert!(Instant::now() < deadline, "missing desktop library report");
        std::thread::sleep(Duration::from_millis(5));
        h.run();
    }
    click(&mut h, "Close library report");
    assert!(h.query_by_label("Library findings: 1").is_none());
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.inspect(), before);
    assert_eq!(h.state().library_sources.storage_text(), registered);
    assert_eq!(fs::read_to_string(root.path().join(path)).unwrap(), native);
}

/// Install a source with a renamed second revision (or only the first) and place its first
/// revision; returns the placed instance's checkbox label and its original name.
#[allow(clippy::unwrap_used)]
pub(crate) fn place_reviewable_symbol(app: &mut PcbApp, renamed: bool) -> (String, String) {
    use pcbcraft_engine::{
        authoring::{
            Item as Draft, Kind as DraftKind,
            publishing::{new_library, prepare},
        },
        library::revision_change::{Change, Reason},
    };
    let manifest = new_library("review-demo", "Review demo", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Draft::new(DraftKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut documents = first.documents().clone();
    if renamed {
        let mut next = first.item().as_ref().clone();
        next.name = "GUI renamed symbol".into();
        let later = prepare(Arc::new(next), &manifest, 1, Some(1), false).unwrap();
        let (path, native) = later.documents().iter().next().unwrap();
        let change = Change { reason: Reason::ErrorFix, note: "Correct the shared symbol title".into() };
        documents.insert(format!("{}.pcrelease.json", path.strip_suffix(".json").unwrap()), change.encode_record(native).unwrap());
    }
    documents.insert("library.json".into(), manifest);
    app.session.install_library_source("review-demo", Arc::new(sources::NativeSource::load(&documents).unwrap())).unwrap();
    let item = first.item();
    let symbol = app.session.libraries().symbol(&item.library, &item.id, item.revision).unwrap();
    app.session
        .apply(
            pcbcraft_engine::PLACE_SYMBOL,
            &json!({"library":symbol.library,"definition":symbol.id,
        "definition_revision":symbol.revision(),"definition_digest":sources::symbol_digest(&symbol).unwrap(),
        "x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
        )
        .unwrap();
    let project = app.session.snapshot().unwrap();
    let instance = project.components().next().unwrap();
    (format!("{} ({})", instance.reference(), instance.id()), instance.definition.name.clone())
}

/// Open the actual desktop pane's list of available revisions without selecting anything.
#[allow(clippy::unwrap_used)]
fn adoption_review(renamed: bool) -> (Harness<'static, PcbApp>, String, String) {
    let mut h = fixture(1800.);
    let (label, name) = place_reviewable_symbol(h.state_mut(), renamed);
    h.run();
    click(&mut h, "Review library updates");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    (h, label, name)
}

fn wait_for_adoption_ui(h: &mut Harness<'static, PcbApp>, label: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while h.query_by_label(label).is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(2));
        h.run();
    }
    h.get_by_label(label);
}

/// Open the actual desktop pane and complete a preview for one placed revision.
#[allow(clippy::unwrap_used)]
fn adoption_fixture() -> Harness<'static, PcbApp> {
    let (mut h, label, _) = adoption_review(true);
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, &label);
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");
    h.get_by_label("Change reason: Error fix");
    h.get_by_label("Correct the shared symbol title");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h
}

/// The list state: one supported instance, nothing selected, and Preview unavailable.
#[test]
fn adoption_review_lists_instances_with_preview_disabled_until_selection() {
    let (mut h, label, _) = adoption_review(true);
    let before = h.state().session.snapshot().unwrap();
    assert_eq!(h.get_by_label(&label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    assert!(h.get_by_label("Preview selected updates").accesskit_node().is_disabled());
    assert!(h.query_by_label("Review selected updates").is_none());
    click(&mut h, &label);
    assert!(!h.get_by_label("Preview selected updates").accesskit_node().is_disabled());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// The filled preview names the exact pin change and each changed field before Apply.
#[test]
fn adoption_preview_shows_the_exact_changes_before_apply() {
    let (mut h, label, name) = adoption_review(true);
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, &label);
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");
    h.get_by_label(&format!("name: {name} → GUI renamed symbol"));
    assert!(!h.get_by_label("Apply reviewed updates").accesskit_node().is_disabled());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A source with no newer revision gives an explicit empty state and no reviewable rows.
#[test]
fn adoption_review_states_when_no_supported_update_is_loaded() {
    let (h, label, _) = adoption_review(false);
    h.get_by_label("No supported updates from loaded sources.");
    assert!(h.query_by_label(&label).is_none());
    assert!(h.get_by_label("Preview selected updates").accesskit_node().is_disabled());
}

/// A folder operation replaces the review button with its refusal; nothing can be opened.
/// The test ends in that state; release and recovery are covered by the interlock test.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn adoption_review_is_refused_during_a_folder_operation() {
    let mut h = fixture(1800.);
    place_reviewable_symbol(h.state_mut(), true);
    let before = h.state().session.snapshot().unwrap();
    let generation = h.state().session.libraries().generation();
    let _held = h.state_mut().library_sources.hold_refresh_for_test("review-demo", generation);
    h.run();
    h.get_by_label("Finish the current library folder operation before reviewing or adopting revisions");
    assert!(h.query_by_label("Review library updates").is_none());
    assert!(h.query_by_label("Available library revisions").is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A remembered writable folder that no longer loads (here it was moved away) cannot be
/// deleted, while Relocate and Remove stay available to find it again or forget it (#728).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn delete_library_is_disabled_when_a_writable_folder_fails_to_load() {
    /// Copy the example library so the test can move it away.
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to.join(entry.file_name()));
            } else {
                std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
            }
        }
    }
    /// Run frames until the folder worker has reported.
    fn settle(h: &mut Harness<'static, PcbApp>) {
        let start = std::time::Instant::now();
        while h.state().library_sources.busy() {
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.run();
        }
        h.run();
    }
    let mut h = fixture(1800.);
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("library");
    copy(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts")), &folder);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let generation = app.session.libraries().generation();
    app.library_sources.load_path("remembered".into(), folder.to_str().unwrap().into(), &ctx, generation).unwrap();
    settle(&mut h);
    let writable = |h: &Harness<'static, PcbApp>| h.state().library_sources.registered.iter().any(|r| r.source == "remembered" && r.writable);
    assert!(writable(&h));
    h.state_mut().views.active.library.as_mut().unwrap().source = Some("remembered".into());
    h.run();
    assert!(!h.get_by_label("Delete library folder").accesskit_node().is_disabled());
    std::fs::rename(&folder, root.path().join("moved")).unwrap();
    click(&mut h, "Refresh library");
    settle(&mut h);
    assert!(writable(&h), "the saved registration still says writable");
    let reason = "Delete library: This folder did not load as a library. Use Relocate to choose its new folder, or Remove to take it off the list; no files are changed.";
    assert!(h.get_by_label(reason).accesskit_node().is_disabled());
    assert!(!h.get_by_label("Relocate library").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Remove library registration").accesskit_node().is_disabled());
}

/// A disabled Sources tool names why, after its own name, in its tooltip and accessible
/// name (#728): a folder
/// that did not load can only be removed, a library loaded without a folder has nothing to
/// relocate or delete, a read-only folder cannot be deleted, and built-in libraries have
/// no folder actions. Hovering the disabled Delete library shows the same text.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn disabled_source_actions_name_their_reason() {
    let mut h = fixture(1800.);
    let empty = tempfile::tempdir().unwrap();
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let generation = app.session.libraries().generation();
    app.library_sources.load_path("empty-folder".into(), empty.path().to_str().unwrap().into(), &ctx, generation).unwrap();
    let start = std::time::Instant::now();
    while h.state().library_sources.busy() {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run();
    }
    click(&mut h, "empty-folder");
    let failed = "Delete library: This folder did not load as a library. Use Remove to take it off the list; no files are changed.";
    assert!(h.get_by_label(failed).accesskit_node().is_disabled());
    assert!(!h.get_by_label("Remove library registration").accesskit_node().is_disabled());
    h.get_by_label(failed).hover();
    h.run();
    assert_eq!(h.query_all_by_label(failed).count(), 2, "the disabled tool shows its reason as a tooltip");
    click(&mut h, "Native Parts Demo");
    assert!(h.get_by_label("Delete library: Only libraries added from a folder can be deleted").accesskit_node().is_disabled());
    assert!(h.get_by_label("Relocate: Only libraries added from a folder can be relocated").accesskit_node().is_disabled());
    h.state_mut().library_sources.registered.push(crate::native_sources::Registration {
        source: "example-parts".into(),
        path: empty.path().to_str().unwrap().into(),
        name: String::new(),
        writable: false,
    });
    h.run();
    assert!(h.get_by_label("Delete library: This library folder is read-only").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Relocate library").accesskit_node().is_disabled());
    click(&mut h, "Built-in");
    click(&mut h, "Basic components");
    for tool in ["Refresh", "Relocate", "Remove", "Delete library"] {
        assert!(h.get_by_label(&format!("{tool}: Built-in libraries are read-only")).accesskit_node().is_disabled());
    }
    click(&mut h, "Native Parts Demo");
    let generation = h.state().session.libraries().generation();
    let _held = h.state_mut().library_sources.hold_refresh_for_test("example-parts", generation);
    h.run();
    for tool in ["Refresh", "Relocate", "Remove", "Delete library"] {
        assert!(h.get_by_label(&format!("{tool}: Wait for the current library operation to finish")).accesskit_node().is_disabled());
    }
}

/// Check library names why it is disabled, and remains enabled for read-only or failed registered folders.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn check_library_disabled_reasons_match_folder_availability() {
    let mut h = fixture(1800.);
    let empty = tempfile::tempdir().unwrap();
    let ctx = h.ctx.clone();
    let generation = h.state().session.libraries().generation();
    h.state_mut().library_sources.load_path("empty-folder".into(), empty.path().to_str().unwrap().into(), &ctx, generation).unwrap();
    let start = std::time::Instant::now();
    while h.state().library_sources.busy() {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run();
    }
    let folder_only = "Check library: Only libraries added from a folder can be checked";
    let enabled = "Check the selected native folder for duplicate pads and package-map findings";
    click(&mut h, "empty-folder");
    assert!(h.get_by_label(folder_only).accesskit_node().is_disabled());
    h.state_mut().library_sources.registered.push(crate::native_sources::Registration {
        source: "empty-folder".into(),
        path: empty.path().to_str().unwrap().into(),
        name: String::new(),
        writable: false,
    });
    h.run();
    assert!(!h.get_by_label(enabled).accesskit_node().is_disabled(), "failed registered folders stay checkable");

    click(&mut h, "Native Parts Demo");
    assert!(h.get_by_label(folder_only).accesskit_node().is_disabled());
    h.state_mut().library_sources.registered.push(crate::native_sources::Registration {
        source: "example-parts".into(),
        path: empty.path().to_str().unwrap().into(),
        name: String::new(),
        writable: false,
    });
    h.run();
    assert!(!h.get_by_label(enabled).accesskit_node().is_disabled(), "read-only registered folders stay checkable");

    click(&mut h, "Built-in");
    click(&mut h, "Basic components");
    assert!(h.get_by_label(folder_only).accesskit_node().is_disabled());

    click(&mut h, "Native Parts Demo");
    let generation = h.state().session.libraries().generation();
    let _held = h.state_mut().library_sources.hold_refresh_for_test("example-parts", generation);
    h.run();
    assert!(h.get_by_label("Check library: Wait for the current library operation to finish").accesskit_node().is_disabled());
}

/// The review is keyboard operable: Space selects, Tab moves to Preview and Apply, Enter acts.
#[test]
fn adoption_review_is_keyboard_operable() {
    let (mut h, label, _) = adoption_review(true);
    h.get_by_label(&label).focus();
    h.run();
    h.key_press(egui::Key::Space);
    h.run();
    assert_eq!(h.get_by_label(&label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    h.key_press(egui::Key::Tab);
    h.run();
    assert!(h.get_by_label("Preview selected updates").is_focused());
    h.key_press(egui::Key::Enter);
    h.run();
    wait_for_adoption_ui(&mut h, "Review selected updates");
    // The interim preparation view removes the controls from the focus chain.
    h.get_by_label("Preview selected updates").focus();
    h.run();
    h.key_press(egui::Key::Tab);
    h.run();
    assert!(h.get_by_label("Apply reviewed updates").is_focused());
    h.key_press(egui::Key::Enter);
    h.run();
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 2);
}

/// The ribbon's Libraries → Updates opens the same review from a schematic.
#[test]
fn ribbon_updates_opens_the_adoption_review() {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1800., 900.));
    h.state_mut().run("project.new", &json!({}));
    let (label, _) = place_reviewable_symbol(h.state_mut(), true);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Libraries");
    click(&mut h, "Review newer library revisions of placed parts");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    h.get_by_label(&label);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// The desktop panel commits one edit and exposes the real project Undo action.
#[test]
fn review_library_updates_through_the_desktop_panel() {
    let mut h = adoption_fixture();
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Apply reviewed updates");
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 2);
    click(&mut h, "Undo adoption");
    h.get_by_label("Review library updates");
    assert!(h.query_by_label("Library revisions adopted").is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A later local edit keeps the revision, so Undo adoption waits until that edit is undone
/// and then undoes the adoption rather than the newer edit.
#[test]
fn undo_adoption_never_undoes_a_later_local_edit() {
    let mut h = adoption_fixture();
    click(&mut h, "Apply reviewed updates");
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    let adopted = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    // A personal color change records this kind of entry without changing the revision.
    h.state_mut().session.record_local_edit("later local edit");
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    h.get_by_label("Library revisions adopted");
    assert!(h.query_by_label("Undo adoption").is_none());
    h.get_by_label("Undo the later edits first to undo this adoption.");
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(Arc::ptr_eq(&adopted, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 2);
    click(&mut h, "Undo adoption");
    h.get_by_label("Review library updates");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 1);
}

/// A pending refresh hides GUI Apply and rejects an otherwise valid live Apply without edits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pending_refresh_interlocks_desktop_and_live_adoption() {
    let mut h = adoption_fixture();
    let before = h.state().session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let session = &mut h.state_mut().session;
    let revision = session.revision();
    let preview = session.execute(sources::PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":revision})).unwrap();
    let generation = session.libraries().generation();
    let finish = h.state_mut().library_sources.hold_refresh_for_test("review-demo", generation);
    h.run();
    h.get_by_label("Finish the current library folder operation before reviewing or adopting revisions");
    assert!(h.query_by_label("Apply reviewed updates").is_none());
    let ctx = h.ctx.clone();
    let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
    let request = json!({"method":"engine.execute","params":{"command":sources::APPLY_ADOPTION,
        "params":{"instances":[instance],"expected_revision":revision,"preview":preview["preview"]},"inspect":false}});
    let error = pcbcraft_mcp::live::call_editor(&mut editor, &request).unwrap_err();
    assert!(error.message().contains("current library folder operation"));
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    finish();
    h.run();
    // The generation did not change on cancellation; obtain fresh confirmation then apply.
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");
    click(&mut h, "Apply reviewed updates");
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
}

/// The browser uses the actual frame adapter: a second pass cannot resume a large job.
#[test]
fn browser_adoption_yields_between_frames_at_the_selection_limit() {
    let mut session = pcbcraft_engine::Session::default();
    let initial = session.inspect();
    let instances: Vec<_> = (1..=4096).map(|id| format!("component-{id}")).collect();
    let params = json!({"instances":instances,"expected_revision":session.revision()});
    let job = session.prepare_library_adoption(sources::PREVIEW_ADOPTION, params.clone()).unwrap();
    let mut pending = crate::adoption_work::BrowserPreparation::start(0, job);
    assert!(pending.poll(0).is_none());
    let frames = (4096 / sources::WORK_BUDGET) as u64;
    for frame in 1..=frames {
        for _ in 0..3 {
            assert!(pending.poll(frame).is_none(), "unexpected result in frame {frame}");
        }
    }
    assert!(matches!(pending.poll(frames + 1), Some(Err(pcbcraft_engine::CommandError::Unavailable(_)))));
    assert!(matches!(session.execute(sources::PREVIEW_ADOPTION, &params), Err(pcbcraft_engine::CommandError::Unavailable(_))));
    assert_eq!(session.inspect(), initial);
}

/// A worker reaches a barrier while the editor remains free to hide and restore the pane.
/// The two history markers detect a publication or loss of undo/redo across Home and Back.
#[test]
fn home_drops_pending_library_apply_without_publishing_on_back() {
    use std::{
        sync::{atomic::Ordering, mpsc},
        time::Duration,
    };
    let mut h = adoption_fixture();
    let editor_thread = std::thread::current().id();
    let (entered, worker) = mpsc::sync_channel(1);
    let (resume, released) = mpsc::sync_channel(1);
    let (observed, canceled) = mpsc::sync_channel(1);
    crate::adoption_work::on_next_start(Box::new(move |signal| {
        entered.send(std::thread::current().id()).unwrap();
        released.recv_timeout(Duration::from_secs(5)).unwrap();
        observed.send(signal.load(Ordering::Relaxed)).unwrap();
    }));
    let session = &mut h.state_mut().session;
    let before = session.snapshot().unwrap();
    session.record_local_edit("before Home undo");
    session.record_local_edit("before Home redo");
    session.apply("edit.undo", &Value::Null).unwrap();
    let _ = session.take_local_history_step();
    let state = session.inspect();
    click(&mut h, "Apply reviewed updates");
    assert_ne!(worker.recv_timeout(Duration::from_secs(5)).unwrap(), editor_thread);
    assert_eq!(h.state().session.inspect(), state);
    click(&mut h, "Home");
    assert!(h.state().home);
    resume.send(()).unwrap();
    assert!(canceled.recv_timeout(Duration::from_secs(5)).unwrap());
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(!h.state().home);
    h.get_by_label("Apply reviewed updates");
    assert!(h.query_by_label("Preparing library adoption…").is_none());
    assert!(h.query_by_label("Library revisions adopted").is_none());
    let session = &mut h.state_mut().session;
    assert_eq!(session.inspect(), state);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    for (command, marker) in [("edit.redo", "before Home redo"), ("edit.undo", "before Home redo"), ("edit.undo", "before Home undo")] {
        session.apply(command, &Value::Null).unwrap();
        assert_eq!(session.take_local_history_step().unwrap().edit.downcast_ref::<&str>(), Some(&marker));
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An Undo through live control invalidates the originating pane's now-historical result.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn external_undo_clears_the_desktop_adoption_result() {
    let mut h = adoption_fixture();
    click(&mut h, "Apply reviewed updates");
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    let ctx = h.ctx.clone();
    let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
    let request = json!({"method":"engine.execute","params":{"command":"edit.undo","params":{},"inspect":false}});
    pcbcraft_mcp::live::call_editor(&mut editor, &request).unwrap();
    h.run();
    assert!(h.query_by_label("Library revisions adopted").is_none());
    assert!(h.query_by_label("Undo adoption").is_none());
    h.get_by_label("Review library updates");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 1);
}

/// Expansion and selection are independent; nested and flat views address identical records.
#[test]
fn browse_select_expand_and_flat_view_preserve_project_state() {
    for width in [1800., 620.] {
        let mut h = fixture(width);
        h.state_mut().views.active.library.as_mut().unwrap().opened.insert("example-parts".into());
        h.run();
        let before = h.state().session.inspect();
        let project = h.state().session.snapshot().unwrap();
        click(&mut h, "Native Parts Demo");
        if width < 1050. {
            click(&mut h, "Browser");
        }
        click(&mut h, "Generic parts in Native Parts Demo");
        click(&mut h, "Generic part parts-demo/resistor r1");
        assert!(h.state().views.active.library.as_ref().unwrap().expanded.is_empty());
        click(&mut h, "Expand Generic resistor");
        click(&mut h, "Orderable part parts-demo/test-resistor-100m r1");
        let selected = h.state().views.active.library.as_ref().unwrap().selected.clone();
        if width < 1050. {
            click(&mut h, "Browser");
        }
        click(&mut h, "Orderable parts in Native Parts Demo");
        click(&mut h, "Orderable part parts-demo/test-resistor-100m r1");
        assert_eq!(h.state().views.active.library.as_ref().unwrap().selected, selected, "width={width}, state={:?}", h.state().views.active.library);
        assert_eq!(h.state().session.inspect(), before);
        assert!(Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
        if width < 1050. {
            click(&mut h, "Preview");
        }
        assert!(h.query_all_by_label("Illustrative Manufacturer").next().is_some());
        h.get_by_label("Specifications");
        h.get_by_label("Depends on");
    }
}

/// MCP layout operations support Library beside a definition editor without an open project.
#[test]
fn mcp_mixed_views_detach_and_source_protection() {
    let mut app = PcbApp::default();
    let ctx = egui::Context::default();
    app.run_window_command(&ctx, "app.set_workspace", &json!({"workspace":"library"})).unwrap();
    assert_eq!(app.workspace_key(), "library");
    assert!(app.views.active.target().is_none());
    assert!(app.views.active.input(&app.session).is_none());
    let root = app.views.active.id();
    app.run_window_command(&ctx, "view.open_beside", &json!({"view":root.0})).unwrap();
    assert!(app.views.is_split());
    let other = app.views.hosts[&app.views.main].layout.views().into_iter().find(|id| *id != root).unwrap();
    assert!(app.views.view(other).unwrap().library.is_some());
    app.run_window_command(&ctx, "app.set_workspace", &json!({"view":other.0,"workspace":"symbol_editor"})).unwrap();
    assert!(app.views.view(other).unwrap().definition.is_some());
    assert!(app.views.view(root).unwrap().library.is_some());
    app.run_window_command(&ctx, "view.detach", &json!({"view":root.0})).unwrap();
    assert_ne!(app.views.owner(root).unwrap(), app.views.main);
    app.run_window_command(&ctx, "view.dock", &json!({"view":root.0})).unwrap();
    assert_eq!(app.views.owner(root), Some(app.views.main));
    let source =
        app.session.libraries().inspect().as_array().unwrap().iter().find(|s| s["builtin"] == true).unwrap()["source"].as_str().unwrap().to_owned();
    for action in ["remove", "delete", "refresh", "relocate"] {
        assert!(app.run_window_command(&ctx, "app.library_source", &json!({"view":root.0,"source":source,"action":action})).is_err());
    }
    let inspect = crate::window_commands::inspect_editor(&app);
    assert!(inspect["views"].as_array().unwrap().iter().any(|v| v["workspace"] == "library"));
    assert!(app.session.project().is_none());
    app.run_window_command(&ctx, "view.set_panel_position", &json!({"view":root.0,"panel":"preview","position":"floating","width":640,"height":600}))
        .unwrap();
    assert_eq!(app.views.view(root).unwrap().panels[crate::workspace_panels::PROPERTIES].saved_state().size, Some([640., 600.]));
    assert!(app.run_window_command(&ctx, "view.set_panel_position", &json!({"view":root.0,"panel":"selection_filters","position":"left"})).is_err());
}

/// Failed browsing validates before changing pane state, and sibling views retain independent queries.
#[test]
fn mcp_browse_is_pane_local_and_rejects_missing_items_atomically() {
    let mut h = fixture(1800.);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let root = app.views.active.id();
    let other = app.views.open_beside(root).unwrap();
    let before = app.session.inspect();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":root.0,"source":"example-parts","type":3,"item":"resistor","query":"res"}))
        .unwrap();
    let state = app.views.view(root).unwrap().library.as_ref().unwrap().inspect();
    assert_ne!(app.views.view(other).unwrap().library.as_ref().unwrap().inspect(), state);
    assert!(
        app.run_window_command(&ctx, "app.library_browse", &json!({"view":root.0,"source":"example-parts","type":3,"item":"missing","query":"bad"}))
            .is_err()
    );
    assert_eq!(app.views.view(root).unwrap().library.as_ref().unwrap().inspect(), state);
    assert_eq!(app.session.inspect(), before);
}

/// All resolves actual items with or without an explicit Type, while a specific
/// incompatible Type still refuses without changing the pane or project.
#[test]
fn review_all_type_resolves_items() {
    let mut h = fixture(1800.);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let before = app.session.inspect();
    let view = app.views.active.id().0;
    for request in [
        json!({"view":view,"source":"example-parts","item":"resistor-0603"}),
        json!({"view":view,"source":"example-parts","type":0,"item":"test-resistor-100m"}),
    ] {
        app.run_window_command(&ctx, "app.library_browse", &request).unwrap();
        assert_eq!(app.views.active.library.as_ref().unwrap().selected.as_ref().unwrap().id, request["item"]);
    }
    let state = app.views.active.library.as_ref().unwrap().inspect();
    assert!(app.run_window_command(&ctx, "app.library_browse", &json!({"view":view,"type":1,"item":"resistor-0603"})).is_err());
    assert_eq!(app.views.active.library.as_ref().unwrap().inspect(), state);
    assert_eq!(app.session.inspect(), before);
}

/// An orderable record previews its chosen package even when another sorts first;
/// generic browsing keeps its first-package default and missing choices stay explicit.
#[test]
fn review_orderable_preview_uses_selected_package() {
    let mut documents = sources::Documents::from([
        ("library.json".into(), include_str!("../../../../examples/native-parts/library.json").into()),
        ("symbols/resistor.json".into(), include_str!("../../../../examples/native-parts/symbols/resistor.json").into()),
        ("categories/resistor.json".into(), include_str!("../../../../examples/native-parts/categories/resistor.json").into()),
        ("footprints/resistor.json".into(), include_str!("../../../../examples/native-parts/footprints/resistor-0603.json").into()),
    ]);
    let mut part: Value = serde_json::from_str(include_str!("../../../../examples/native-parts/parts/resistor.json")).unwrap();
    let mut package = part["packages"]["0603"].clone();
    package["name"] = json!("Chosen package");
    part["packages"]["zz-selected"] = package;
    documents.insert("parts/resistor.json".into(), part.to_string());
    let mut record: Value =
        serde_json::from_str(include_str!("../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")).unwrap();
    record["package"] = json!("zz-selected");
    documents.insert("manufacturer-parts/resistor.json".into(), record.to_string());
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.session.install_library_source("packages", Arc::new(sources::NativeSource::load(&documents).unwrap())).unwrap();
    app.place_library_workspace(&egui::Context::default(), Placement::Here).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1800., 950.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let before = h.state().session.inspect();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut()
        .run_window_command(&ctx, "app.library_browse", &json!({"view":view,"source":"packages","type":4,"item":"test-resistor-100m"}))
        .unwrap();
    h.run();
    // One label is package metadata; the second is the footprint preview caption.
    assert_eq!(h.query_all_by_label("Chosen package").count(), 2);
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":view,"type":3,"item":"resistor"})).unwrap();
    h.run();
    assert_eq!(h.query_all_by_label("Chosen package").count(), 1);
    let part = h.state().session.libraries().source_items("packages").iter().find_map(|item| item.part()).unwrap();
    let mut state = State::default();
    let mut missing = Harness::builder().with_size(egui::vec2(1000., 900.)).build_ui(|ui| {
        h.state().generic_preview(ui, &part, Some("missing"), &mut Vec::new(), &mut state);
    });
    missing.run();
    missing.get_by_label("Package missing is unavailable");
    assert_eq!(h.state().session.inspect(), before);
}

/// Reuse the native-parts example with engine-encoded format-5 metadata instead of editing
/// JSON text by hand, so browser and preview see a real validated part record.
#[allow(clippy::unwrap_used, clippy::expect_used)]
fn metadata_documents() -> sources::Documents {
    let mut documents = sources::Documents::from([
        ("library.json".into(), include_str!("../../../../examples/native-parts/library.json").into()),
        ("symbols/resistor.json".into(), include_str!("../../../../examples/native-parts/symbols/resistor.json").into()),
        ("categories/resistor.json".into(), include_str!("../../../../examples/native-parts/categories/resistor.json").into()),
        ("footprints/resistor.json".into(), include_str!("../../../../examples/native-parts/footprints/resistor-0603.json").into()),
    ]);
    let mut part: PartDefinition =
        serde_json::from_str(include_str!("../../../../examples/native-parts/parts/resistor.json")).expect("example part fixture");
    part.format = pcbcraft_engine::library::parts::METADATA_PART_FORMAT.into();
    part.description = Some("Low ESR ceramic resistor".into());
    part.keywords = vec!["low-esr".into(), "ceramic".into()];
    part.links = vec![PartLink { label: "Datasheet".into(), url: "https://example.com/resistor.pdf".into() }];
    documents.insert("parts/resistor.json".into(), part.encode().expect("valid metadata part"));
    documents
}

/// The preview shows authored metadata with labeled links, and the browse filter uses the
/// engine's search text while deliberately ignoring link labels and URLs.
#[test]
fn part_metadata_preview_and_browse_filter_use_engine_search_text() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    let source = Arc::new(sources::NativeSource::load(&metadata_documents()).unwrap());
    assert!(source.problems().is_empty(), "{:?}", source.problems());
    app.session.install_library_source("metadata-parts", source).unwrap();
    app.place_library_workspace(&egui::Context::default(), Placement::Here).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1800., 950.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":view,"source":"metadata-parts","type":3,"item":"resistor"})).unwrap();
    h.run();
    h.get_by_label("Low ESR ceramic resistor");
    h.get_by_label("low-esr, ceramic");
    h.get_by_label("https://example.com/resistor.pdf");

    let row = "Generic part parts-demo/resistor r1";
    let state = h.state_mut().views.active.library.as_mut().unwrap();
    state.query = "low-esr".into();
    h.run();
    assert!(h.query_all_by_label(row).next().is_some());
    let state = h.state_mut().views.active.library.as_mut().unwrap();
    state.query = "ceramic resistor".into();
    h.run();
    assert!(h.query_all_by_label(row).next().is_some());
    let state = h.state_mut().views.active.library.as_mut().unwrap();
    state.query = "example.com".into();
    h.run();
    assert!(h.query_all_by_label(row).next().is_none());
}

/// Invalid native files and quarantined revisions remain visible beside the selected source.
#[test]
fn source_diagnostics_and_browser_collapse_use_real_source_state() {
    let mut h = fixture(1800.);
    let documents = sources::Documents::from([
        (
            "library.json".into(),
            json!({"format":"pcbcraft-library/1","id":"test-diag","name":"Diagnostic fixture","license":"MIT OR Apache-2.0"}).to_string(),
        ),
        ("symbols/resistor.json".into(), include_str!("../../../../libraries/basic-components/symbols/resistor.json").into()),
        ("symbols/bad.json".into(), "invalid native fixture".into()),
    ]);
    let source = Arc::new(sources::NativeSource::load(&documents).unwrap());
    h.state_mut().session.install_library_source("diag", source).unwrap();
    let mut other = documents.clone();
    let mut symbol: Value = serde_json::from_str(&other["symbols/resistor.json"]).unwrap();
    symbol["name"] = json!("Conflicting resistor");
    other.insert("symbols/resistor.json".into(), symbol.to_string());
    other.insert(
        "library.json".into(),
        json!({"format":"pcbcraft-library/1","id":"test-diag","name":"Conflicting fixture","license":"MIT OR Apache-2.0"}).to_string(),
    );
    h.state_mut().session.install_library_source("conflict", Arc::new(sources::NativeSource::load(&other).unwrap())).unwrap();
    h.run();
    click(&mut h, "Diagnostic fixture");
    let data = h.state().session.libraries().inspect();
    let problems = data.as_array().unwrap().iter().find(|s| s["source"] == "diag").unwrap()["problems"].as_array().unwrap();
    assert!(problems.iter().any(|p| p.as_str().unwrap().contains("bad.json")));
    assert!(problems.iter().any(|p| p.as_str().unwrap().contains("conflicting")));
    for problem in problems {
        h.get_by_label(problem.as_str().unwrap());
    }
    click(&mut h, "Collapse Browser");
    assert!(h.state().views.active.library.as_ref().unwrap().browser.collapsed);
    click(&mut h, "Expand Browser");
    assert!(!h.state().views.active.library.as_ref().unwrap().browser.collapsed);
}

/// A short empty preview still owns a full-height column, and a live header drag
/// survives frames, cancellation, floating movement and both docking targets.
#[test]
fn preview_reserves_space_and_preserves_live_drag() {
    use crate::workspace_panels::PROPERTIES;
    use pcbcraft_chrome::workspace::panels::Position;
    let mut h = fixture(1800.);
    let before = h.state().session.inspect();
    let header = h.get_by_label("Move Preview").rect();
    let table_end = h.get_by_label("Rev").rect();
    assert!(table_end.right() < header.left(), "docked Preview must not cover the table");
    let mut pending: Vec<_> = h.output().shapes.iter().map(|s| &s.shape).collect();
    let mut frames = Vec::new();
    while let Some(shape) = pending.pop() {
        match shape {
            egui::Shape::Vec(shapes) => pending.extend(shapes),
            egui::Shape::Rect(r) if r.rect.height() > 600. && r.rect.width() < 500. => frames.push(r.rect),
            _ => {}
        }
    }
    let preview_frame = *frames.iter().find(|r| r.contains_rect(header)).expect("empty Preview must retain its full dock height");
    let browser_frame = frames.iter().find(|r| r.width() > 220. && r.width() < 240.).unwrap();
    assert!((preview_frame.top() - browser_frame.top()).abs() < 1.0, "{preview_frame:?}, {browser_frame:?}");
    assert!((preview_frame.bottom() - browser_frame.bottom()).abs() < 1.0, "{preview_frame:?}, {browser_frame:?}");
    let center = egui::pos2(900., 420.);
    h.drag_at(header.center());
    h.run();
    h.hover_at(center);
    h.run();
    assert_eq!(h.state().views.active.panels[PROPERTIES].position(), Position::Floating);
    let first = h.get_by_label("Move Preview").rect();
    h.hover_at(center + egui::vec2(60., 40.));
    h.run();
    let moved = h.get_by_label("Move Preview").rect();
    assert!((moved.min - first.min - egui::vec2(60., 40.)).length() < 1.0, "drag must continue across frames");
    h.key_press(egui::Key::Escape);
    h.run();
    h.drop_at(center);
    h.run();
    assert_eq!(h.state().views.active.panels[PROPERTIES].position(), Position::Right);
    for (at, position) in [(center, Position::Floating), (egui::pos2(20., 420.), Position::Left), (egui::pos2(1780., 420.), Position::Right)] {
        let from = h.get_by_label("Move Preview").rect().center();
        h.drag_at(from);
        h.run();
        h.hover_at(at);
        h.run();
        h.drop_at(at);
        h.run();
        assert_eq!(h.state().views.active.panels[PROPERTIES].position(), position);
        if position == Position::Right {
            assert!(h.get_by_label("Rev").rect().right() < h.get_by_label("Move Preview").rect().left());
        }
    }
    assert_eq!(h.state().session.inspect(), before);
}

/// Library content cannot paint over the shared pane tab, even though its background
/// fills the pane. Closing uses the same host action as schematic/PCB panes.
#[test]
fn split_library_keeps_shared_headers_visible_and_usable() {
    let mut h = fixture(1800.);
    let id = h.state().views.active.id();
    h.state_mut().views.open_beside(id).unwrap();
    h.run();
    let headers: Vec<_> = h.query_all_by_label("Close view Parts Library").map(|n| n.rect()).collect();
    assert_eq!(headers.len(), 2);
    for header in headers {
        for s in &h.output().shapes {
            if let egui::Shape::Rect(r) = &s.shape {
                assert!(
                    !(r.fill == pcbcraft_chrome::Tokens::get().canvas
                        && r.rect.width() < 1000.
                        && r.rect.intersect(s.clip_rect).contains(header.center())),
                    "workspace fill covers tab"
                );
            }
        }
    }
    h.get_all_by_label("Close view Parts Library").next().unwrap().click();
    h.run();
    assert!(!h.state().views.is_split());
}

/// Source acquisition is an anchored Craft menu with full-width rows; dismissing
/// or clicking future connections never opens a file picker or project modal.
#[test]
fn add_library_uses_standard_menu_rows_and_dismissal() {
    let mut h = fixture(1800.);
    let trigger = h.get_by_label("Add library").rect();
    click(&mut h, "Add library");
    assert!(matches!(h.state().dialog, Dialog::None));
    let folder = h.get_by_label("Choose folder…").rect();
    let bundle = h.get_by_label("Choose bundle…").rect();
    assert!(folder.width() > 200. && (folder.width() - bundle.width()).abs() < 1., "folder={folder:?}, bundle={bundle:?}");
    assert!(folder.top() >= trigger.bottom() - 1.);
    assert!((folder.left() - bundle.left()).abs() < 1.);
    assert!(h.get_by_label("Connect Git…").accesskit_node().is_disabled());
    assert!(h.get_by_label("Connect remote catalog…").accesskit_node().is_disabled());
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.query_by_label("Choose folder…").is_none());
    assert!(!h.state().library_sources.busy());
    // The caption and command fallback follow the same row style and Escape behavior.
    // This path is the `add_library` dialog that inspection reports. It is an action menu, so
    // it names no dismiss target: Escape closes it and leaves the project as it was (#797).
    let (revision, project) = (h.state().session.revision(), h.state().session.inspect());
    click(&mut h, "Sources menu");
    h.get_all_by_label("Add library").last().unwrap().click();
    h.run();
    h.get_by_label("Choose folder…");
    let report = h.state().dialog_report().expect("the menu is reported while open");
    assert_eq!((report.kind, report.dismiss.clone()), ("add_library", None));
    let refusal = crate::dialog_report::Blocker::Dialog(report).message("view.fit");
    assert!(refusal.contains("Press Escape to close the Add Library menu"), "{refusal}");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().dialog_report().is_none());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), project);
}

/// Read-only cameras own wheel and drag only over their canvas, remain independent,
/// and reset for another revision/item without touching the project or source records.
#[test]
fn geometry_navigation_is_independent_and_resets_on_selection() {
    let mut h = fixture(1800.);
    let ctx = h.ctx.clone();
    let id = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":id.0,"source":"example-parts","type":3,"item":"resistor"})).unwrap();
    h.run();
    let before = h.state().session.inspect();
    for (label, symbol) in [("Symbol preview", true), ("Footprint preview", false)] {
        let initial = if symbol {
            h.state().views.active.library.as_ref().unwrap().symbol_camera.clone()
        } else {
            h.state().views.active.library.as_ref().unwrap().footprint_camera.clone()
        };
        click(&mut h, &format!("Zoom in {label}"));
        let zoomed = if symbol {
            h.state().views.active.library.as_ref().unwrap().symbol_camera.clone()
        } else {
            h.state().views.active.library.as_ref().unwrap().footprint_camera.clone()
        };
        assert_ne!(zoomed, initial);
        let canvas = h.get_by_label(label).rect();
        h.hover_at(canvas.center() + egui::vec2(15., 10.));
        h.run();
        h.event(egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            phase: egui::TouchPhase::Move,
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 80.),
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
        assert_eq!(h.get_by_label(label).rect(), canvas, "wheel over geometry must not scroll the inspector");
        let wheeled = if symbol {
            h.state().views.active.library.as_ref().unwrap().symbol_camera.clone()
        } else {
            h.state().views.active.library.as_ref().unwrap().footprint_camera.clone()
        };
        assert_ne!(wheeled, zoomed);
        h.drag_at(canvas.center());
        h.run();
        h.hover_at(canvas.center() + egui::vec2(35., 20.));
        h.run();
        h.drop_at(canvas.center() + egui::vec2(35., 20.));
        h.run();
        let panned = if symbol {
            h.state().views.active.library.as_ref().unwrap().symbol_camera.clone()
        } else {
            h.state().views.active.library.as_ref().unwrap().footprint_camera.clone()
        };
        assert_ne!(panned, wheeled);
        let state = h.state().views.active.library.as_ref().unwrap();
        assert_eq!(if symbol { &state.footprint_camera } else { &state.symbol_camera }, &crate::library_preview::Camera::default());
        click(&mut h, &format!("Fit {label}"));
        let state = h.state().views.active.library.as_ref().unwrap();
        assert_eq!(state.symbol_camera, crate::library_preview::Camera::default());
        assert_eq!(state.footprint_camera, crate::library_preview::Camera::default());
    }
    click(&mut h, "Zoom in Symbol preview");
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":id.0,"source":"example-parts","type":3,"item":"connector"})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.library.as_ref().unwrap().symbol_camera, crate::library_preview::Camera::default());
    assert_eq!(h.state().session.inspect(), before);
}

/// Floating resizing uses shared edge sashes, supports keyboard adjustment and
/// Escape, and retains sizes through docking and local layout serialization.
#[test]
fn floating_preview_resizes_expands_and_restores() {
    use crate::workspace_panels::PROPERTIES;
    let mut h = fixture(1800.);
    let before = h.state().session.inspect();
    click(&mut h, "Preview position");
    click(&mut h, "Float");
    let left = h.get_by_label("Resize Preview width from left").rect();
    let old_right = h.get_by_label("Resize Preview width").rect().right();
    h.drag_at(left.center());
    h.run();
    h.hover_at(left.center() - egui::vec2(60., 0.));
    h.run();
    h.drop_at(left.center() - egui::vec2(60., 0.));
    h.run();
    assert!(h.state().views.active.panels[PROPERTIES].saved_state().size.unwrap()[0] > 480.);
    assert!((h.get_by_label("Resize Preview width").rect().right() - old_right).abs() < 1.0);
    let width = h.get_by_label("Resize Preview width").rect();
    h.drag_at(width.center());
    h.run();
    h.hover_at(width.center() - egui::vec2(140., 0.));
    h.run();
    h.drop_at(width.center() - egui::vec2(140., 0.));
    h.run();
    let size = h.state().views.active.panels[PROPERTIES].saved_state().size.unwrap();
    assert!(size[0] > 300. && size[0] < 400.);
    let height = h.get_by_label("Resize Preview height").rect();
    h.drag_at(height.center());
    h.run();
    h.hover_at(height.center() + egui::vec2(0., 90.));
    h.run();
    h.drop_at(height.center() + egui::vec2(0., 90.));
    h.run();
    let state = h.state().views.active.panels[PROPERTIES].saved_state();
    assert!(state.size.unwrap()[1] > 500.);
    let height = h.get_by_label("Resize Preview height").rect();
    h.drag_at(height.center());
    h.run();
    h.hover_at(height.center() + egui::vec2(0., 40.));
    h.run();
    h.key_press(egui::Key::Escape);
    h.run();
    h.drop_at(height.center());
    h.run();
    assert_eq!(h.state().views.active.panels[PROPERTIES].saved_state(), state);
    h.get_by_label("Resize Preview width").click();
    h.run();
    h.key_press(egui::Key::ArrowRight);
    h.run();
    assert!(h.state().views.active.panels[PROPERTIES].saved_state().size.unwrap()[0] > state.size.unwrap()[0]);
    let saved = h.state().views.active.panels[PROPERTIES].saved_state();
    let decoded: pcbcraft_chrome::workspace::panels::PanelState = serde_json::from_value(serde_json::to_value(saved).unwrap()).unwrap();
    assert!(decoded.valid());
    assert_eq!(decoded, saved);
    click(&mut h, "Preview position");
    click(&mut h, "Dock right");
    click(&mut h, "Preview position");
    click(&mut h, "Float");
    assert_eq!(h.state().views.active.panels[PROPERTIES].saved_state().size, saved.size);
    click(&mut h, "Preview position");
    click(&mut h, "Expand Preview");
    let expanded = h.state().views.active.panels[PROPERTIES].saved_state().size.unwrap();
    assert!(expanded[0] > 1700. && expanded[1] > 650.);
    assert!(h.get_by_label("Resize Preview width").rect().right() < 1800.);
    click(&mut h, "Preview position");
    click(&mut h, "Reset Preview size");
    assert!(h.state().views.active.panels[PROPERTIES].saved_state().size.is_none());
    assert_eq!(h.state().session.inspect(), before);
}

/// Left-sash arrows move that edge in the named direction while anchoring the right edge.
#[test]
fn review_left_sash_keyboard_direction() {
    let mut h = fixture(1800.);
    click(&mut h, "Preview position");
    click(&mut h, "Float");
    h.get_by_label("Resize Preview width from left").click();
    h.run();
    let left = h.get_by_label("Resize Preview width from left").rect().left();
    let right = h.get_by_label("Resize Preview width").rect().right();
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    assert!(h.get_by_label("Resize Preview width from left").rect().left() < left);
    assert!((h.get_by_label("Resize Preview width").rect().right() - right).abs() < 1.);
    h.key_press(egui::Key::ArrowRight);
    h.run();
    assert!((h.get_by_label("Resize Preview width from left").rect().left() - left).abs() < 1.);
    assert!((h.get_by_label("Resize Preview width").rect().right() - right).abs() < 1.);
}

/// Existing local arrangements omit size; invalid dimensions must not grant a
/// floating card an unbounded or non-finite layout rectangle.
#[test]
fn panel_sizes_accept_old_layouts_and_reject_invalid_dimensions() {
    use pcbcraft_chrome::workspace::panels::PanelState;
    let old: PanelState = serde_json::from_value(json!({"position":"floating","at":[12,24]})).unwrap();
    assert!(old.valid());
    assert!(old.size.is_none());
    for size in [[-1., 100.], [100., 0.], [f32::INFINITY, 100.], [100., f32::NAN], [100_001., 100.]] {
        assert!(!PanelState { size: Some(size), ..old }.valid());
    }
}

/// Live clients address the same independent cameras and floating card state as GUI
/// controls. Invalid compound requests publish neither navigation nor browsing changes.
#[test]
fn preview_commands_share_state_and_reject_partial_updates() {
    let mut h = fixture(1800.);
    let ctx = h.ctx.clone();
    let id = h.state().views.active.id();
    let before = h.state().session.inspect();
    h.state_mut()
        .run_window_command(
            &ctx,
            "app.library_browse",
            &json!({"view":id.0,"source":"example-parts","type":3,"item":"resistor","preview":"symbol","zoom_percent":125}),
        )
        .unwrap();
    h.run();
    let state = h.state().views.active.library.as_ref().unwrap();
    assert_eq!(state.inspect()["previews"]["symbol"]["zoom_percent"], json!(125.0));
    assert_eq!(state.footprint_camera, crate::library_preview::Camera::default());
    let saved = state.inspect();
    for extra in [json!({"zoom_percent":0}), json!({"pan_x":10}), json!({"fit":true,"zoom_percent":125}), json!({"pan_x":100001,"pan_y":0})] {
        let mut request = json!({"view":id.0,"source":"example-parts","type":3,"item":"connector","query":"should not commit","preview":"symbol"});
        request.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert!(h.state_mut().run_window_command(&ctx, "app.library_browse", &request).is_err());
        assert_eq!(h.state().views.active.library.as_ref().unwrap().inspect(), saved);
    }
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":id.0,"preview":"symbol","pan_x":25,"pan_y":-10})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.library.as_ref().unwrap().inspect()["previews"]["symbol"]["pan"], json!([25.0, -10.0]));
    click(&mut h, "Fit Symbol preview");
    assert_eq!(h.state().views.active.library.as_ref().unwrap().symbol_camera, crate::library_preview::Camera::default());
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.set_panel_position",
            &json!({"view":id.0,"panel":"preview","position":"floating","x":100,"y":50,"width":620,"height":600}),
        )
        .unwrap();
    h.run();
    use crate::workspace_panels::PROPERTIES;
    let panel = h.state().views.active.panels[PROPERTIES].saved_state();
    assert_eq!(panel.size, Some([620., 600.]));
    assert!(
        h.state_mut()
            .run_window_command(
                &ctx,
                "view.set_panel_position",
                &json!({"view":id.0,"panel":"preview","position":"floating","width":-1,"height":500})
            )
            .is_err()
    );
    assert_eq!(h.state().views.active.panels[PROPERTIES].saved_state(), panel);
    assert_eq!(h.state().session.inspect(), before);
}

/// Workspace titles and picker order follow the host catalogue. Floating cards share a
/// width while adapting their heights to the ribbon; narrow chooser buttons share both dimensions.
#[test]
fn workspace_names_order_and_consistent_tile_widths() {
    let order: Vec<_> = crate::WORKSPACES.entries.iter().map(|e| (e.id, e.title)).collect();
    assert_eq!(&order[..3], &[("schematic", "Schematic"), ("board", "PCB Layout"), ("library", "Parts Library")]);
    for width in [1800., 620., 520.] {
        let mut h = fixture(width);
        let ctx = h.ctx.clone();
        let mut expected: Option<egui::Vec2> = None;
        for key in ["schematic", "board", "library", "symbol_editor", "footprint_editor", "manufacturing"] {
            h.state_mut().enter_workspace(&ctx, key, Placement::Here).unwrap();
            h.run();
            let tile = h.get_by_label("Choose workspace").rect();
            let size = tile.size();
            if key == "manufacturing" {
                let title = h
                    .output()
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.job.text == "Manufacturing" && tile.contains(text.pos) => Some(text),
                        _ => None,
                    })
                    .expect("the workspace tile paints its Manufacturing label");
                assert_eq!(title.galley.rows.len(), 1, "width={width}");
            }
            if let Some(expected) = expected {
                assert_eq!(size.x, expected.x, "{key}, width={width}");
                if width < 600. {
                    assert_eq!(size.y, expected.y, "compact {key}, width={width}");
                }
            } else {
                expected = Some(size);
            }
        }
        click(&mut h, "Choose workspace");
        assert!(h.get_by_label("PCB Layout").rect().top() < h.get_by_label("Parts Library").rect().top());
        assert!(h.get_by_label("Parts Library").rect().top() < h.get_by_label("Symbol Editor").rect().top());
    }
}

/// Compact panel style joins the library's Browser, Items and Preview columns to the window
/// edges and each other; Floating restores PCBcraft's card insets without changing the source.
#[test]
fn compact_panel_style_joins_library_columns() {
    use pcbcraft_chrome::workspace::PanelStyle;
    let mut h = fixture(1800.);
    let before = h.state().session.inspect();
    let rects = |h: &Harness<'_, PcbApp>| ["Built-in", "Collapse Browser", "Move Preview"].map(|label| h.get_by_label(label).rect());
    let [row, browser, preview] = rects(&h);
    h.state_mut().preferences.panel_style = PanelStyle::Compact;
    h.run();
    let [compact_row, compact_browser, compact_preview] = rects(&h);
    assert!(compact_row.left() < row.left() - 8.0, "the Browser meets the window edge: {row:?} {compact_row:?}");
    assert!(compact_browser.top() < browser.top() - 8.0, "the Browser meets the ribbon: {browser:?} {compact_browser:?}");
    assert!(compact_preview.top() < preview.top() - 4.0, "Preview meets the ribbon: {preview:?} {compact_preview:?}");
    assert!(compact_preview.right() > preview.right() + 4.0, "Preview meets the window edge: {preview:?} {compact_preview:?}");
    h.state_mut().preferences.panel_style = PanelStyle::Floating;
    h.run();
    assert_eq!(rects(&h), [row, browser, preview]);
    assert_eq!(h.state().session.inspect(), before);
}

/// Parts Library uses the shared project file lifecycle, including when no project is open.
#[test]
fn parts_library_file_menu_matches_the_project_state() {
    for project_open in [false, true] {
        let mut app = PcbApp::default();
        app.preferences.theme = if project_open { crate::ThemeChoice::Dark } else { crate::ThemeChoice::Light };
        if project_open {
            app.run("project.new", &json!({"name":"Catalog project"}));
        }
        app.place_library_workspace(&egui::Context::default(), Placement::Here).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app| app.frame(ui), app);
        h.run();
        h.get_by_label(if project_open { "Catalog project" } else { "Parts Library" });
        click(&mut h, "File");
        h.get_by_label("Open…");
        h.get_by_label("Preferences…");
        for label in ["Save As…", "Close Project"] {
            assert_eq!(h.get_by_label(label).accesskit_node().is_disabled(), !project_open, "{label}");
        }
        h.key_press(egui::Key::Escape);
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT), egui::Key::S);
        h.run();
        assert_eq!(matches!(h.state().dialog, Dialog::SaveEncoding), project_open);
    }
}

/// Collapsing a split layout that hides a library pane cancels its pending adoption immediately
/// and never publishes on restore, preserving snapshot, revision and Undo/Redo history.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn collapsing_split_pane_cancels_pending_library_apply_without_publishing_on_restore() {
    use std::{
        sync::{atomic::Ordering, mpsc},
        time::Duration,
    };

    let mut h = adoption_fixture();
    let ctx = h.ctx.clone();
    let lib_view = h.state().views.active.id();
    h.state_mut().split_editors(&ctx, true);
    let other = h.state().views.hosts[&h.state().views.main].layout.views().into_iter().find(|id| *id != lib_view).unwrap();
    h.state_mut().activate_editor(&ctx, other);
    h.state_mut().enter_workspace(&ctx, "schematic", Placement::Here).unwrap();
    h.state_mut().finish_view_actions(&ctx);
    h.state_mut().activate_editor(&ctx, lib_view);
    h.run();

    let editor_thread = std::thread::current().id();
    let (entered, worker) = mpsc::sync_channel(1);
    let (resume, released) = mpsc::sync_channel(1);
    let (observed, canceled) = mpsc::sync_channel(1);
    crate::adoption_work::on_next_start(Box::new(move |signal| {
        entered.send(std::thread::current().id()).unwrap();
        released.recv_timeout(Duration::from_secs(5)).unwrap();
        observed.send(signal.load(Ordering::Relaxed)).unwrap();
    }));

    let session = &mut h.state_mut().session;
    let before = session.snapshot().unwrap();
    session.record_local_edit("before split collapse undo");
    session.record_local_edit("before split collapse redo");
    session.apply("edit.undo", &Value::Null).unwrap();
    let _ = session.take_local_history_step();
    let state = session.inspect();

    click(&mut h, "Apply reviewed updates");
    assert_ne!(worker.recv_timeout(Duration::from_secs(5)).unwrap(), editor_thread);
    assert_eq!(h.state().session.inspect(), state);

    // Focus the sibling pane and collapse the split so the library pane is hidden.
    h.state_mut().activate_editor(&ctx, other);
    h.state_mut().split_editors(&ctx, false);
    h.run();
    resume.send(()).unwrap();
    assert!(canceled.recv_timeout(Duration::from_secs(5)).unwrap());

    // Restore the split layout: the canceled Apply must stay canceled and never publish.
    h.state_mut().split_editors(&ctx, true);
    h.run();
    h.get_by_label("Apply reviewed updates");
    assert!(h.query_by_label("Preparing library adoption…").is_none());
    assert!(h.query_by_label("Library revisions adopted").is_none());

    let session = &mut h.state_mut().session;
    assert_eq!(session.inspect(), state);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    for (command, marker) in
        [("edit.redo", "before split collapse redo"), ("edit.undo", "before split collapse redo"), ("edit.undo", "before split collapse undo")]
    {
        session.apply(command, &Value::Null).unwrap();
        assert_eq!(session.take_local_history_step().unwrap().edit.downcast_ref::<&str>(), Some(&marker));
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    // A fresh Apply from the restored pane still commits cleanly.
    click(&mut h, "Apply reviewed updates");
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 2);
}

/// Reloading available revisions runs asynchronously off the UI thread and canceling mid-flight
/// preserves the already-loaded list, selection and filled preview without editing the project.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn reload_available_revisions_runs_asynchronously_and_can_be_canceled() {
    use std::{
        sync::{atomic::Ordering, mpsc},
        time::Duration,
    };

    let mut h = adoption_fixture();
    let editor_thread = std::thread::current().id();
    let (entered, worker) = mpsc::sync_channel(1);
    let (resume, released) = mpsc::sync_channel(1);
    let (observed, canceled) = mpsc::sync_channel(1);
    crate::adoption_work::on_next_start(Box::new(move |signal| {
        entered.send(std::thread::current().id()).unwrap();
        released.recv_timeout(Duration::from_secs(5)).unwrap();
        observed.send(signal.load(Ordering::Relaxed)).unwrap();
    }));

    let before = h.state().session.snapshot().unwrap();
    let state = h.state().session.inspect();
    h.get_by_label("Reload available revisions").click();
    h.step();
    assert_ne!(worker.recv_timeout(Duration::from_secs(5)).unwrap(), editor_thread);
    h.step();
    h.get_by_label("Loading available revisions…");
    h.get_by_label("Cancel preparation").click();
    h.step();
    resume.send(()).unwrap();
    assert!(canceled.recv_timeout(Duration::from_secs(5)).unwrap());
    h.run();

    // Canceling reload preserves the loaded list and previously confirmed preview.
    h.get_by_label("Available library revisions");
    h.get_by_label("Review selected updates");
    h.get_by_label("Apply reviewed updates");
    assert_eq!(h.state().session.inspect(), state);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    // A subsequent reload finishes cleanly.
    click(&mut h, "Reload available revisions");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// The real desktop harness in browser-preparation mode drives cooperative Discovery (plus
/// mid-flight Cancel), Preview and Apply across multiple frames on a real open project.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn browser_editor_discovery_preview_and_apply_yield_across_frames_on_open_project() {
    use pcbcraft_engine::{authoring::publishing::new_library, library::parts::Reference, part_instances::PLACE_PART};

    let _browser = crate::adoption_work::force_browser_mode();
    let mut h = fixture(1800.);

    // Install a compact multi-package generic part whose cold validation and save check span
    // multiple WORK_BUDGET slices.
    let manifest = new_library("browser-coop", "Browser coop", "MIT OR Apache-2.0").unwrap();
    let terminals: Vec<Value> = (1..=64).map(|i| json!({"id": i.to_string(), "name": format!("P{i}"), "electrical_type": "passive"})).collect();
    let pins: Vec<Value> =
        (1..=64).map(|i| json!({"terminal": i.to_string(), "at_nm": [((i as i64) % 16) * 2_540_000, ((i as i64) / 16) * 2_540_000]})).collect();
    let points: Vec<Value> = (0..64).map(|i| json!([(i as i64) * 100_000, ((i % 7) as i64) * 100_000])).collect();
    let drawing: Vec<Value> = (0..64).map(|_| json!({"type":"polyline","points_nm":points})).collect();
    let symbol = json!({
        "format": pcbcraft_engine::library::SYMBOL_FORMAT_V6,
        "id": "wide-sym",
        "revision": 1,
        "name": "Wide symbol",
        "reference_prefix": "U",
        "default_value": "IC",
        "terminals": terminals,
        "units": [{"id": "a", "drawing": drawing, "pins": pins}]
    });
    let pads: Vec<Value> = (1..=64)
        .map(|i| {
            json!({
                "number": i.to_string(),
                "center": {"x_nm": (i as i64) * 1_000_000, "y_nm": 0},
                "width_nm": 400_000,
                "height_nm": 400_000,
                "rotation": 0,
                "shape": "circle",
                "copper": "component_side"
            })
        })
        .collect();
    let footprint = json!({
        "format": "pcbcraft-footprint/1",
        "library": "browser-coop",
        "id": "wide-fp",
        "revision": 1,
        "name": "Wide footprint",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "Browser cooperative test", "locator": "synthetic"},
        "pads": pads,
        "graphics": [{"purpose": "courtyard", "center": {"x_nm": 32_000_000, "y_nm": 0}, "width_nm": 66_000_000, "height_nm": 2_000_000, "rotation": 0}]
    });
    let mapping: serde_json::Map<String, Value> = (1..=64).map(|i| (i.to_string(), json!([i.to_string()]))).collect();
    let packages: serde_json::Map<String, Value> = (0..64)
        .map(|pkg| {
            (
                format!("pkg-{pkg:03}"),
                json!({
                    "name": format!("Package {pkg}"),
                    "footprint": {"library": "browser-coop", "id": "wide-fp", "revision": 1},
                    "mapping": mapping
                }),
            )
        })
        .collect();
    let part_r1 = json!({
        "format": "pcbcraft-part/1",
        "library": "browser-coop",
        "id": "wide-part",
        "revision": 1,
        "name": "Wide generic part",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "Browser cooperative test", "locator": "synthetic"},
        "symbol": {"library": "browser-coop", "id": "wide-sym", "revision": 1},
        "packages": packages
    });
    let mut part_r2 = part_r1.clone();
    part_r2["revision"] = json!(2);
    part_r2["name"] = json!("Wide generic part renamed");
    let mut docs = sources::Documents::from([
        ("library.json".into(), manifest),
        ("symbols/wide-sym.json".into(), symbol.to_string()),
        ("footprints/wide-fp.json".into(), footprint.to_string()),
        ("parts/wide-part-r1.json".into(), part_r1.to_string()),
    ]);
    h.state_mut().session.install_library_source("browser-coop", Arc::new(sources::NativeSource::load(&docs).unwrap())).unwrap();
    let r1_ref = Reference { library: "browser-coop".into(), id: "wide-part".into(), revision: 1 };
    let digest = sources::part_digest(h.state().session.libraries().resolve_part(&r1_ref).unwrap());
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            PLACE_PART,
            &json!({"library":"browser-coop","definition":"wide-part","definition_revision":1,"definition_digest":digest,
                "x_nm":0,"y_nm":0,"expected_revision":revision}),
        )
        .unwrap();
    docs.insert("parts/wide-part-r2.json".into(), part_r2.to_string());
    h.state_mut().session.install_library_source("browser-coop", Arc::new(sources::NativeSource::load(&docs).unwrap())).unwrap();
    h.run();

    let before = h.state().session.snapshot().unwrap();
    let instance = before.components().next().unwrap();
    let label = format!("{} ({})", instance.reference(), instance.id());

    // 1. Start Discovery in browser mode -> yields mid-flight -> Cancel returns cleanly to browser.
    h.get_by_label("Review library updates").click();
    h.step();
    h.step();
    h.get_by_label("Loading available revisions…");
    h.get_by_label("Cancel preparation").click();
    h.run();
    h.get_by_label("Review library updates");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    // 2. Fresh Discovery completes across multiple browser frames.
    h.get_by_label("Review library updates").click();
    h.step();
    let mut discover_frames = 0usize;
    while h.query_by_label("Available library revisions").is_none() {
        discover_frames += 1;
        assert!(discover_frames <= 64, "browser discovery did not complete");
        h.step();
    }
    assert!(discover_frames > 1, "expected multi-frame browser discovery, got {discover_frames}");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    // 3. Preview completes across multiple browser frames without mutating the project.
    click(&mut h, &label);
    h.get_by_label("Preview selected updates").click();
    h.step();
    let mut preview_frames = 0usize;
    while h.query_by_label("Review selected updates").is_none() {
        preview_frames += 1;
        assert!(preview_frames <= 64, "browser preview did not complete");
        h.step();
    }
    assert!(preview_frames > 1, "expected multi-frame browser preview, got {preview_frames}");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    // 4. Apply completes across multiple browser frames and publishes revision 2.
    h.get_by_label("Apply reviewed updates").click();
    h.step();
    let mut apply_frames = 0usize;
    while h.query_by_label("Library revisions adopted").is_none() {
        apply_frames += 1;
        assert!(apply_frames <= 64, "browser apply did not complete");
        h.step();
    }
    assert!(apply_frames > 1, "expected multi-frame browser apply, got {apply_frames}");
    let part = h.state().session.project().unwrap().components().next().unwrap().part.as_ref().unwrap();
    assert_eq!(part.resolved.definition.revision, 2);
}

/// Large adoption candidate and change lists use bounded row virtualization instead of laying out
/// every row on every frame.
#[test]
fn adoption_review_virtualizes_large_candidate_and_change_lists() {
    use egui::accesskit::Role;
    use pcbcraft_engine::persistence::{ENTRY_POINT, decode_documents, encode_documents};

    let mut h = fixture(1800.);
    place_reviewable_symbol(h.state_mut(), true);
    let mut saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let mut project: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    let sheet_path = project["sheets"][0]["file"].as_str().unwrap().to_owned();
    let mut sheet: Value = serde_json::from_slice(&saved[&sheet_path]).unwrap();

    let template_component = project["components"][0].clone();
    let template_symbol = sheet["symbols"][0].clone();
    let prefix = template_component["reference"].as_str().unwrap().trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
    let mut next_id = project["numeric_id_high_water"].as_u64().unwrap_or(100).max(100);
    let components = project["components"].as_array_mut().unwrap();
    let symbols = sheet["symbols"].as_array_mut().unwrap();
    for ordinal in 2..=4096u64 {
        let comp_id = next_id;
        let sym_id = next_id + 1;
        next_id += 2;
        let mut comp = template_component.clone();
        comp["id"] = json!(comp_id);
        comp["reference_number"] = json!(ordinal);
        comp["reference"] = json!(format!("{prefix}{ordinal}"));
        components.push(comp);
        let mut sym = template_symbol.clone();
        sym["id"] = json!(sym_id);
        sym["component"] = json!(comp_id);
        sym["x_nm"] = json!(((ordinal % 64) as i64) * 10_000_000);
        sym["y_nm"] = json!(((ordinal / 64) as i64) * 10_000_000);
        symbols.push(sym);
    }
    project["numeric_id_high_water"] = json!(next_id);
    saved.insert(ENTRY_POINT.into(), serde_json::to_vec(&project).unwrap());
    saved.insert(sheet_path, serde_json::to_vec(&sheet).unwrap());
    let large = decode_documents(&saved).unwrap();
    assert_eq!(large.components().count(), 4096);
    h.state_mut().session.open_snapshot(large);
    h.run();

    click(&mut h, "Review library updates");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    let visible_checkboxes = h.query_all_by_role(Role::CheckBox).count();
    assert!(visible_checkboxes > 0 && visible_checkboxes < 64, "expected virtualized candidate checkboxes (< 64), rendered {visible_checkboxes}");

    // Select all 4,096 candidates and preview: the resulting 4,096-row change list must stay
    // virtualized as well.
    h.state_mut().views.active.library.as_mut().unwrap().adoption.as_mut().unwrap().select_all_for_test();
    h.run();
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");
    let visible_labels = h.query_all_by_role(Role::Label).count();
    assert!(visible_labels > 0 && visible_labels < 256, "expected virtualized change rows (< 256 labels), rendered {visible_labels}");
    assert!(crate::tests::fully_visible(&h, "Apply reviewed updates"), "Apply reviewed updates must remain inside the viewport");
}

/// Paginated change rows with long wrapped notes scroll inside a bounded viewport on a standard
/// desktop window so Apply reviewed updates and Undo adoption stay inside the pane clip rect and
/// remain directly clickable by pointer.
#[test]
fn adoption_review_scrolls_long_notes_without_clipping_action_buttons() {
    use pcbcraft_engine::{
        authoring::{
            Item as Draft, Kind as DraftKind,
            publishing::{new_library, prepare},
        },
        library::revision_change::{Change, Reason},
    };

    let mut h = fixture(1280.);
    h.set_size(egui::vec2(1280., 900.));
    let manifest = new_library("review-scroll", "Review scroll", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Draft::new(DraftKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut documents = first.documents().clone();
    let mut next = first.item().as_ref().clone();
    next.name = "GUI renamed symbol".into();
    let later = prepare(Arc::new(next), &manifest, 1, Some(1), false).unwrap();
    let (path, native) = later.documents().iter().next().unwrap();
    let long_note = format!("Release detail {}", "wrapped change note ".repeat(45).trim_end());
    let change = Change { reason: Reason::ErrorFix, note: long_note };
    documents.insert(format!("{}.pcrelease.json", path.strip_suffix(".json").unwrap()), change.encode_record(native).unwrap());
    documents.insert("library.json".into(), manifest);
    {
        let app = h.state_mut();
        app.session.install_library_source("review-scroll", Arc::new(sources::NativeSource::load(&documents).unwrap())).unwrap();
        let item = first.item();
        let symbol = app.session.libraries().symbol(&item.library, &item.id, item.revision).unwrap();
        let digest = sources::symbol_digest(&symbol).unwrap();
        for i in 0..10_i64 {
            app.session
                .apply(
                    pcbcraft_engine::PLACE_SYMBOL,
                    &json!({"library":symbol.library,"definition":symbol.id,
                        "definition_revision":symbol.revision(),"definition_digest":digest,
                        "x_nm":i * 10_000_000,"y_nm":0,"expected_revision":app.session.revision()}),
                )
                .unwrap();
        }
    }
    h.run();

    let pane_clip = |h: &Harness<'_, PcbApp>| {
        let anchor = h.get_by_label("Back to Parts Library").rect().center();
        let clip = h
            .output()
            .shapes
            .iter()
            .rev()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if r.fill == pcbcraft_chrome::Tokens::get().canvas && r.rect.contains(anchor) && s.clip_rect.contains(anchor) =>
                {
                    Some(s.clip_rect)
                }
                _ => None,
            })
            .expect("adoption pane background paints with the pane clip rect");
        assert!(clip.bottom() < 900.0, "expected pane clip rect above the status bar, got {clip:?}");
        clip
    };
    let top_reason_rect = |h: &Harness<'_, PcbApp>| {
        h.query_all_by_label("Change reason: Error fix")
            .map(|n| n.rect())
            .min_by(|a, b| a.top().total_cmp(&b.top()))
            .expect("at least one change reason label is rendered")
    };

    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Review library updates");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    h.state_mut().views.active.library.as_mut().unwrap().adoption.as_mut().unwrap().select_all_for_test();
    h.run();
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.get_by_label("Change page 1 of 2");

    let preview_clip = pane_clip(&h);
    let apply = h.get_by_label("Apply reviewed updates").rect();
    assert!(preview_clip.contains_rect(apply), "Apply reviewed updates clipped outside pane: apply={apply:?}, clip={preview_clip:?}");
    assert!(crate::tests::fully_visible(&h, "Apply reviewed updates"));

    let preview_row_before = top_reason_rect(&h);
    assert!(preview_clip.contains_rect(preview_row_before), "first preview change row should start inside pane clip");
    h.hover_at(preview_row_before.center());
    h.run();
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        phase: egui::TouchPhase::Move,
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -160.0),
        modifiers: egui::Modifiers::NONE,
    });
    h.run();
    let preview_row_after = top_reason_rect(&h);
    assert!(
        preview_row_after.top() < preview_row_before.top() - 20.0,
        "preview change rows should scroll inside bounded viewport: before={preview_row_before:?}, after={preview_row_after:?}"
    );
    assert_eq!(h.get_by_label("Apply reviewed updates").rect(), apply, "scrolling preview changes must not shift Apply button");

    crate::tests::same_frame_click(&mut h, apply.center());
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    assert_eq!(h.state().session.project().unwrap().components().count(), 10);
    assert!(h.state().session.project().unwrap().components().all(|c| c.definition.revision() == 2));
    h.get_by_label("Change page 1 of 2");

    let result_clip = pane_clip(&h);
    let undo = h.get_by_label("Undo adoption").rect();
    assert!(result_clip.contains_rect(undo), "Undo adoption clipped outside pane: undo={undo:?}, clip={result_clip:?}");
    assert!(crate::tests::fully_visible(&h, "Undo adoption"));

    let result_row_before = top_reason_rect(&h);
    assert!(result_clip.contains_rect(result_row_before), "first result change row should start inside pane clip");
    h.hover_at(result_row_before.center());
    h.run();
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        phase: egui::TouchPhase::Move,
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -160.0),
        modifiers: egui::Modifiers::NONE,
    });
    h.run();
    let result_row_after = top_reason_rect(&h);
    assert!(
        result_row_after.top() < result_row_before.top() - 20.0,
        "result change rows should scroll inside bounded viewport: before={result_row_before:?}, after={result_row_after:?}"
    );
    assert_eq!(h.get_by_label("Undo adoption").rect(), undo, "scrolling result changes must not shift Undo button");

    crate::tests::same_frame_click(&mut h, undo.center());
    h.get_by_label("Review library updates");
    assert!(h.query_by_label("Library revisions adopted").is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Library notices sit in the painted status bar at the bottom of the window, not in the
/// unpainted band under the ribbon, and the next Parts Library action replaces an old one
/// so it no longer looks current (#614).
#[test]
fn library_notice_is_in_the_status_bar_and_replaced_by_the_next_action() {
    let mut h = fixture(1400.);
    h.state_mut().library_editors.notice = Some("Old library error".into());
    h.run();
    let notice = h.get_by_label("Old library error").rect();
    assert!(notice.top() > 950. - 48., "notice drawn at {notice:?}, not in the bottom status bar");
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Refresh library");
    assert_eq!(h.state().library_editors.notice(), None);
    assert!(h.query_by_label("Old library error").is_none());
}

/// Switching from the Symbol Editor to Parts Library is a successful action, so an older
/// library error from the editor does not follow into Parts Library and look current there
/// (#729). A refused switch keeps the notice and shows its own error.
#[test]
fn successful_workspace_switch_replaces_an_old_library_notice() {
    let mut h = fixture(1400.);
    let ctx = h.ctx.clone();
    h.state_mut().enter_workspace(&ctx, "symbol_editor", pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.state_mut().library_editors.notice = Some("Old library error".into());
    h.run();
    assert!(h.query_by_label("Old library error").is_some());

    let index = |key: &str| crate::WORKSPACES.entries.iter().position(|entry| entry.id == key).unwrap();
    // A refused switch: an open dialog blocks workspace navigation.
    h.state_mut().dialog = crate::Dialog::LibraryClose(None);
    h.state_mut().pick_workspace(
        &ctx,
        pcbcraft_chrome::workspace::WorkspacePick { index: index("schematic"), placement: pcbcraft_chrome::workspace::Placement::Here },
    );
    h.run();
    assert_eq!(h.state().library_editors.notice(), Some("Old library error"));
    assert!(h.state().message.is_some());
    h.state_mut().dialog = crate::Dialog::None;

    h.state_mut().pick_workspace(
        &ctx,
        pcbcraft_chrome::workspace::WorkspacePick { index: index("library"), placement: pcbcraft_chrome::workspace::Placement::Here },
    );
    h.run();
    assert!(h.state().views.active.library.is_some(), "Parts Library is active");
    assert_eq!(h.state().library_editors.notice(), None);
    assert_eq!(h.state().message, None);
    assert!(h.query_by_label("Old library error").is_none());
}

/// Delete part names why it is unavailable in its tooltip and enables only for an idle,
/// writable, non-conflicting part selection in Browse with no open authoring tab (#707).
#[cfg(any(unix, windows))]
#[test]
#[allow(clippy::unwrap_used)]
fn delete_part_tooltip_names_the_refusal() {
    let (_temp, mut app, key) = crate::native_sources::items::tests::fixture();
    assert_eq!(app.delete_item_refusal(DeleteTool::Part, true, true), None);
    assert!(app.delete_item_refusal(DeleteTool::Part, false, true).unwrap().contains("Wait"));
    assert!(app.delete_item_refusal(DeleteTool::Part, true, false).unwrap().contains("writable folder library"));
    let record = app.session.libraries().item(&key).unwrap().part().unwrap();
    let id =
        app.library_editors.open_part(pcbcraft_engine::part_authoring::Record::Part((*record).clone()), true, Some("deletable-item".into())).unwrap();
    assert!(app.delete_item_refusal(DeleteTool::Part, true, true).unwrap().contains("authoring tab"));
    app.library_editors.close_part(id, false).unwrap();
    assert_eq!(app.delete_item_refusal(DeleteTool::Part, true, true), None);
    // Browse keeps its selection while an unrelated draft is shown in the pane.
    app.views.active.library.as_mut().unwrap().part_document = Some(u64::MAX);
    assert!(app.delete_item_refusal(DeleteTool::Part, true, true).unwrap().contains("in Browse"));
    app.views.active.library.as_mut().unwrap().part_document = None;
    assert_eq!(app.delete_item_refusal(DeleteTool::Part, true, true), None);
    app.views.active.library.as_mut().unwrap().selected = None;
    assert!(app.delete_item_refusal(DeleteTool::Part, true, true).unwrap().contains("symbols and footprints are kept"));
}

/// Delete symbol enables only for an idle, writable symbol selection in Browse with no open
/// document or part draft using it, and its tooltips never repeat a Delete part tooltip (#707).
#[cfg(any(unix, windows))]
#[test]
#[allow(clippy::unwrap_used)]
fn delete_symbol_tooltip_names_the_refusal() {
    let (_temp, mut app, key) = crate::native_sources::items::tests::symbol_fixture();
    assert_eq!(app.delete_item_refusal(DeleteTool::Symbol, true, true), None);
    assert!(app.delete_item_refusal(DeleteTool::Part, true, true).unwrap().contains("generic or orderable part"));
    for (idle, editable) in [(false, true), (true, false)] {
        let symbol = app.delete_item_refusal(DeleteTool::Symbol, idle, editable).unwrap();
        assert!(symbol.starts_with("Delete symbol"), "{symbol}");
        assert_ne!(Some(symbol), app.delete_item_refusal(DeleteTool::Part, idle, editable));
    }
    let reference = pcbcraft_engine::library::parts::Reference { library: key.library.clone(), id: key.id.clone(), revision: 1 };
    let draft = app.library_editors.open_part(pcbcraft_engine::part_authoring::Record::new_part(Some(reference)).unwrap(), false, None).unwrap();
    assert!(app.delete_item_refusal(DeleteTool::Symbol, true, true).unwrap().contains("part drafts"));
    app.library_editors.close_part(draft, true).unwrap();
    app.views.active.library.as_mut().unwrap().selected = None;
    assert!(app.delete_item_refusal(DeleteTool::Symbol, true, true).unwrap().contains("Select a symbol"));
}

/// The New and Item ribbon tools still open what they did before the tools were addressed by
/// group and index (#707). Library and Export open native file dialogs and are left out.
#[cfg(any(unix, windows))]
#[test]
#[allow(clippy::unwrap_used)]
fn ribbon_new_and_item_tools_open_their_documents() {
    let opened = |label: &str| {
        let (_temp, app, _) = crate::native_sources::items::tests::symbol_fixture();
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1000.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        h.get_by_label(label).click();
        h.run();
        let app = h.state();
        let active = app.library_editors.active;
        (
            app.message.clone(),
            active.and_then(|_| app.library_editors.active_kind()),
            active.and_then(|id| app.library_editors.published_drawing(id)),
            app.library_editors.parts.len(),
        )
    };
    let (message, kind, _, _) = opened("New symbol");
    assert_eq!((message, kind), (None, Some(pcbcraft_engine::authoring::Kind::Symbol)));
    let (message, kind, _, _) = opened("New footprint");
    assert_eq!((message, kind), (None, Some(pcbcraft_engine::authoring::Kind::Footprint)));
    let (message, _, _, parts) = opened("New generic part");
    assert_eq!((message, parts), (None, 1));
    let (message, kind, published, _) = opened("Edit published item");
    assert_eq!((message, kind), (None, Some(pcbcraft_engine::authoring::Kind::Symbol)));
    assert!(published.is_some(), "Edit keeps the published identity");
    let (message, kind, published, _) = opened("Edit a copy under a new identity");
    assert_eq!((message, kind), (None, Some(pcbcraft_engine::authoring::Kind::Symbol)));
    assert!(published.is_none(), "Edit copy starts a new identity");
}

/// Sources and catalog shortcuts use the same successful navigation boundary as the
/// workspace picker, so an older notice from the editor does not follow them.
#[test]
fn direct_library_navigation_replaces_an_old_library_notice() {
    let mut h = fixture(1400.);
    let ctx = h.ctx.clone();
    h.state_mut().enter_workspace(&ctx, "symbol_editor", pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.state_mut().library_editors.notice = Some("Old library notice".into());
    h.run();
    assert!(h.query_by_label("Old library notice").is_some());

    h.state_mut().open_library_workspace(&ctx);
    h.run();
    assert!(h.state().views.active.library.is_some());
    assert_eq!(h.state().library_editors.notice(), None);
    assert!(h.query_by_label("Old library notice").is_none());
}
