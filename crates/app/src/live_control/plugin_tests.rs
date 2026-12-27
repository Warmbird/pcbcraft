//! Live editor integration tests for `plugin.inspect` and `plugin.run` (#100 PR D).
use super::*;
use std::path::{Path, PathBuf};

use craft_control::loopback::Connection;
use pcbcraft_engine::plugin_host::{INSPECT_COMMAND, RUN_COMMAND, approval_hash};
use pcbcraft_mcp::{Backend, CallContext, live::Remote, timing::CallRecord};

fn fixture_dir(name: &str) -> PathBuf {
    std::env::var_os("PCBCRAFT_RUST_PROOF")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/plugins"))
        .join(name)
}

fn app_with_live(timing_sink: Option<TimingSink>) -> (PcbApp, egui::Context) {
    let mut app = PcbApp::default();
    let ctx = egui::Context::default();
    // Start with an opened project, not an undoable project.new action.
    let mut builder = Session::default();
    builder.apply("project.new", &json!({})).unwrap();
    app.session.open_snapshot(builder.snapshot().unwrap());
    app.live_control = Some(LiveControl::start_with_timing(&ctx, timing_sink).unwrap());
    (app, ctx)
}

fn admit_plugin_run(app: &mut PcbApp, ctx: &egui::Context, params: Value) -> Connection {
    let body = json!({
        "method": "engine.execute",
        "params": {
            "command": RUN_COMMAND,
            "params": params
        }
    });
    let endpoint = app.live_control.as_ref().unwrap();
    let client = Connection::connect(endpoint.port(), &endpoint.token, body, Duration::from_secs(10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.poll_live_control(ctx);
        if app.remote_plugin_run.busy() {
            return client;
        }
        assert!(Instant::now() < deadline, "the editor did not defer plugin.run onto a worker");
        thread::yield_now();
    }
}

fn pump_until_done(app: &mut PcbApp, ctx: &egui::Context) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while app.remote_plugin_run.busy() {
        app.native_project_tick(ctx, Duration::ZERO);
        assert!(Instant::now() < deadline, "deferred plugin.run did not complete");
        thread::yield_now();
    }
}

#[test]
fn live_plugin_version_pins_guard_inspection_and_worker_admission() {
    use pcbcraft_engine::command_api::COMMAND_API_VERSION;

    let path = fixture_dir("two-edits");
    let approval = approval_hash(&std::fs::read(path.join("manifest.json")).unwrap(), &std::fs::read(path.join("plugin.wasm")).unwrap());
    for timed in [false, true] {
        let (mut app, ctx) = app_with_live(timed.then(|| TimingSink::memory().0));
        let before = app.session.snapshot().unwrap();
        let revision = app.session.revision();
        for command in [INSPECT_COMMAND, RUN_COMMAND] {
            let params =
                if command == RUN_COMMAND { json!({"path": path, "approval": approval, "entry": "rename-and-place"}) } else { json!({"path": path}) };
            for (version, error) in [
                (json!(COMMAND_API_VERSION + 1), Some("version_mismatch")),
                (json!("invalid"), Some("invalid_params")),
                (json!(COMMAND_API_VERSION), None),
            ] {
                let body = json!({"method": "engine.execute_versioned", "params": {"command": command, "version": version, "params": params}});
                let endpoint = app.live_control.as_ref().unwrap();
                let mut client = Connection::connect(endpoint.port(), &endpoint.token, body, Duration::from_secs(20)).unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    if let Some(request) = app.next_live_request() {
                        app.run_live_request(&ctx, request);
                        break;
                    }
                    assert!(Instant::now() < deadline, "missing {command} request");
                    thread::yield_now();
                }
                assert_eq!(app.remote_plugin_run.busy(), command == RUN_COMMAND && error.is_none());
                pump_until_done(&mut app, &ctx);
                let reply = client.receive(65536).unwrap().unwrap();
                if let Some(code) = error {
                    assert_eq!(reply["code"], code, "{reply}");
                } else if command == INSPECT_COMMAND {
                    assert_eq!(reply["result"]["approval"], approval, "{reply}");
                } else {
                    assert_eq!(reply["result"]["changed"], true, "{reply}");
                    assert_eq!(app.session.inspect()["can_undo"], true);
                    continue;
                }
                assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
                assert_eq!(app.session.revision(), revision);
                assert_eq!(app.session.inspect()["can_undo"], false);
                assert_eq!(app.session.inspect()["can_redo"], false);
            }
        }
    }
}

#[test]
fn live_editor_runs_read_and_two_edits_off_ui_thread_with_one_undo_and_timing() {
    let (sink, captured) = TimingSink::memory();
    let (mut app, ctx) = app_with_live(Some(sink));

    // 1. Inspect + run read-sheet through the live control channel.
    let read_dir = fixture_dir("read-sheet");
    let endpoint = app.live_control.as_ref().unwrap();
    let mut inspect_client = Connection::connect(
        endpoint.port(),
        &endpoint.token,
        json!({"method": "engine.execute", "params": {"command": INSPECT_COMMAND, "params": {"path": read_dir.display().to_string()}}}),
        Duration::from_secs(5),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(request) = app.next_live_request() {
            app.run_live_request(&ctx, request);
            let reply = inspect_client.receive(65536).unwrap().unwrap();
            assert_eq!(reply["result"]["manifest"]["id"], "read-sheet");
            let approval = reply["result"]["approval"].as_str().unwrap().to_owned();
            let rev_before = app.session.revision();
            let mut run_client = admit_plugin_run(
                &mut app,
                &ctx,
                json!({"path": read_dir.display().to_string(), "approval": approval, "entry": "inspect-sheet", "params": {}}),
            );
            pump_until_done(&mut app, &ctx);
            let run_reply = run_client.receive(65536).unwrap().unwrap();
            assert_eq!(run_reply["result"]["changed"], false, "{run_reply}");
            assert!(run_reply["result"]["run_usage"]["fuel_consumed"].as_u64().unwrap() > 0);
            assert_eq!(app.session.revision(), rev_before);
            break;
        }
        assert!(Instant::now() < deadline, "plugin.inspect did not answer");
        thread::yield_now();
    }

    // 2. Two-edits fixture runs off UI thread, adopts ONCE, and reverts in ONE Undo / restores in ONE Redo.
    let edit_dir = fixture_dir("two-edits");
    let manifest_bytes = std::fs::read(edit_dir.join("manifest.json")).unwrap();
    let wasm_bytes = std::fs::read(edit_dir.join("plugin.wasm")).unwrap();
    let approval = approval_hash(&manifest_bytes, &wasm_bytes);
    let rev_before = app.session.revision();
    let name_before = app.session.project().unwrap().name.clone();

    let mut run_client = admit_plugin_run(
        &mut app,
        &ctx,
        json!({"path": edit_dir.display().to_string(), "approval": approval, "entry": "rename-and-place", "params": {}}),
    );
    assert!(app.remote_plugin_run.progress_text().is_some());
    pump_until_done(&mut app, &ctx);
    let reply = run_client.receive(65536).unwrap().unwrap();
    assert_eq!(reply["result"]["changed"], true, "{reply}");
    assert_eq!(reply["result"]["result"], json!({"renamed": "Plugin Renamed", "placed": "resistor"}));
    assert!(app.session.revision() >= rev_before + 2);
    assert_eq!(app.session.project().unwrap().name, "Plugin Renamed");
    assert_eq!(app.session.project().unwrap().symbols().len(), 1);

    // One Undo reverts both edits together; one Redo restores both together.
    app.session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(app.session.project().unwrap().name, name_before);
    assert_eq!(app.session.project().unwrap().symbols().len(), 0);
    assert_eq!(app.session.inspect()["can_undo"], false);
    app.session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(app.session.project().unwrap().name, "Plugin Renamed");
    assert_eq!(app.session.project().unwrap().symbols().len(), 1);

    assert_eq!(app.session.inspect()["can_redo"], false);

    // The listener records after sending its reply; wait for it to finish before reading.
    let deadline = Instant::now() + Duration::from_secs(5);
    while captured.lock().unwrap().len() < 3 {
        assert!(Instant::now() < deadline, "missing live timing record");
        thread::yield_now();
    }
    let records = captured.lock().unwrap();
    let run_records: Vec<&CallRecord> = records.iter().filter(|r| r.command.as_deref() == Some(RUN_COMMAND)).collect();
    assert_eq!(run_records.len(), 2);
    for record in run_records {
        assert_eq!(record.clamped_ns, 0, "{record:?}");
        assert!(record.details.plugin_compile_ns + record.details.plugin_execution_ns + record.details.plugin_commands_ns > 0);
    }
}

#[test]
fn failed_plugin_compilation_records_worker_time_without_adoption() {
    let (sink, captured) = TimingSink::memory();
    let (mut app, ctx) = app_with_live(Some(sink));
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("two-edits");
    std::fs::create_dir(&dir).unwrap();
    let manifest = std::fs::read(fixture_dir("two-edits").join("manifest.json")).unwrap();
    let bytes = b"invalid component";
    std::fs::write(dir.join("manifest.json"), &manifest).unwrap();
    std::fs::write(dir.join("plugin.wasm"), bytes).unwrap();
    let before = app.session.revision();
    let mut client = admit_plugin_run(&mut app, &ctx, json!({"path": dir, "approval": approval_hash(&manifest, bytes), "entry": "rename-and-place"}));
    pump_until_done(&mut app, &ctx);
    let reply = client.receive(65536).unwrap().unwrap();
    assert!(reply.get("error").is_some(), "{reply}");
    assert_eq!(app.session.revision(), before);
    let deadline = Instant::now() + Duration::from_secs(5);
    while captured.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "missing failure timing record");
        thread::yield_now();
    }
    let records = captured.lock().unwrap();
    assert!(records[0].details.plugin_compile_ns > 0);
    assert_eq!(records[0].details.plugin_adoption_ns, 0);
}

#[test]
fn live_editor_human_edit_during_plugin_run_returns_stale_revision_and_keeps_editor_responsive() {
    for (package, entry) in [("read-sheet", "inspect-sheet"), ("two-edits", "rename-and-place")] {
        let pkg_dir = fixture_dir(package);
        let approval = approval_hash(&std::fs::read(pkg_dir.join("manifest.json")).unwrap(), &std::fs::read(pkg_dir.join("plugin.wasm")).unwrap());
        let (mut app, ctx) = app_with_live(None);

        let mut client =
            admit_plugin_run(&mut app, &ctx, json!({"path": pkg_dir.display().to_string(), "approval": approval, "entry": entry, "params": {}}));
        // Editor is NOT frozen: immediately execute a human edit on the UI thread while the plugin runs.
        assert!(app.remote_plugin_run.busy());
        app.session.apply("project.rename", &json!({"name": "Human Edit During Run"})).unwrap();
        let human_rev = app.session.revision();

        pump_until_done(&mut app, &ctx);
        let reply = client.receive(65536).unwrap().unwrap();
        assert_eq!(reply["code"], "stale_revision", "{reply}");
        assert_eq!(reply["details"]["kind"], "stale_revision", "{reply}");
        assert_eq!(app.session.revision(), human_rev);
        assert_eq!(app.session.project().unwrap().name, "Human Edit During Run");
        assert_eq!(app.session.project().unwrap().symbols().len(), 0);
    }
}

#[test]
fn live_editor_stop_button_and_mcp_cancel_abort_plugin_without_changing_project() {
    let edit_dir = fixture_dir("two-edits");
    let manifest_bytes = std::fs::read(edit_dir.join("manifest.json")).unwrap();
    let wasm_bytes = std::fs::read(edit_dir.join("plugin.wasm")).unwrap();
    let approval = approval_hash(&manifest_bytes, &wasm_bytes);

    // Part A: Editor Stop button (`cancel_remote_plugin_run`) cancels active run cleanly.
    let (mut app, ctx) = app_with_live(None);
    let rev_before = app.session.revision();
    let name_before = app.session.project().unwrap().name.clone();
    let mut client = admit_plugin_run(
        &mut app,
        &ctx,
        json!({"path": edit_dir.display().to_string(), "approval": approval, "entry": "rename-and-place", "params": {}}),
    );
    app.cancel_remote_plugin_run();
    pump_until_done(&mut app, &ctx);
    let reply = client.receive(65536).unwrap().unwrap();
    assert_eq!(reply["code"], "cancelled", "{reply}");
    assert_eq!(reply["details"]["kind"], "cancelled", "{reply}");
    assert_eq!(app.session.revision(), rev_before);
    assert_eq!(app.session.project().unwrap().name, name_before);
    assert_eq!(app.session.project().unwrap().symbols().len(), 0);

    assert_remote_cancel(false);
}

#[test]
fn assistant_mcp_cancel_targets_the_chat_listener_without_adopting_edits() {
    assert_remote_cancel(true);
}

fn assert_remote_cancel(chat: bool) {
    let (mut app, ctx) = app_with_live(None);
    if chat {
        app.assistant.open_plugin_turn(LiveControl::start_with_timing(&ctx, None).unwrap());
    }
    let before = app.session.snapshot().unwrap();
    let rev_before = app.session.revision();
    let edit_dir = fixture_dir("two-edits");
    let approval = approval_hash(&std::fs::read(edit_dir.join("manifest.json")).unwrap(), &std::fs::read(edit_dir.join("plugin.wasm")).unwrap());
    let endpoint = app.plugin_control(chat).unwrap();
    let port = endpoint.port();
    let secret = endpoint.token.secret().to_owned();
    let mut remote = Remote::new(port, &secret).unwrap();
    let pre_cancelled = CallContext { cancelled: Arc::new(AtomicBool::new(true)), on_progress: None };
    let failure = remote.execute_with_context(json!({"command": RUN_COMMAND}), &pre_cancelled).unwrap_err();
    assert_eq!(failure.code(), ErrorCode::Cancelled.as_str());
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&cancel_flag);
    let edit_dir_str = edit_dir.display().to_string();
    let client_handle = thread::spawn(move || {
        let mut remote = Remote::new(port, &secret).unwrap();
        let context = CallContext { cancelled: cancel_flag, on_progress: None };
        remote.execute_with_context(
            json!({
                "command": RUN_COMMAND,
                "params": {"path": edit_dir_str, "approval": approval, "entry": "rename-and-place", "params": {}}
            }),
            &context,
        )
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let request = loop {
        let next = if chat { app.assistant.take_request() } else { app.next_live_request() };
        if let Some(request) = next {
            break request;
        }
        assert!(Instant::now() < deadline, "Remote plugin.run did not reach editor");
        thread::yield_now();
    };
    if chat {
        // Dispatch as an approved Assistant tool call, then cancel while the turn remains open.
        app.run_chat_request(&ctx, request);
        assert!(app.live_control.as_ref().unwrap().plugin_cancel.lock().unwrap().is_none());
        cancel_trigger.store(true, Ordering::Release);
    } else {
        // Cancel while queued, before the UI has registered the worker's flag.
        cancel_trigger.store(true, Ordering::Release);
        app.run_live_request(&ctx, request);
    }
    assert!(app.remote_plugin_run.busy());
    // Wait for `Remote`'s out-of-band `plugin.cancel` RPC to reach `LiveControl::serve_peer` and
    // flip the active run's cancellation flag before adopting on the UI thread.
    let cancel_deadline = Instant::now() + Duration::from_secs(5);
    while app.remote_plugin_run.pending.as_ref().is_some_and(|pending| !pending.cancel.load(Ordering::Acquire)) {
        assert!(Instant::now() < cancel_deadline, "plugin.cancel RPC did not set the active cancel flag");
        thread::yield_now();
    }
    pump_until_done(&mut app, &ctx);
    let err = client_handle.join().unwrap().expect_err("expected MCP cancellation");
    assert_eq!(err.code(), ErrorCode::Cancelled.as_str());
    assert!(app.plugin_control(chat).unwrap().plugin_cancel.lock().unwrap().is_none());
    assert_eq!(app.session.revision(), rev_before);
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    assert_eq!(app.session.inspect()["can_undo"], false);
    assert_eq!(app.session.inspect()["can_redo"], false);
}
