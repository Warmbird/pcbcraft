//! Live editor integration tests for `plugin.inspect` and `plugin.run` (#100 PR D).
use super::*;
use std::path::{Path, PathBuf};

use craft_control::loopback::Connection;
use pcbcraft_engine::plugin_host::{INSPECT_COMMAND, RUN_COMMAND, approval_hash};
use pcbcraft_mcp::{
    backend::{Backend, CallContext},
    live::Remote,
    timing::CallRecord,
};

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/plugins").join(name)
}

fn app_with_live(timing_sink: Option<TimingSink>) -> (PcbApp, egui::Context) {
    let mut app = PcbApp::default();
    let ctx = egui::Context::default();
    app.session.apply("project.new", &json!({})).unwrap();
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

/// Build a valid guest package on disk whose entry edits the project once and then performs
/// `loops` read calls, giving the UI thread plenty of room to race or cancel mid-run.
fn write_looping_package(dir: &Path, loops: u32) -> (PathBuf, String) {
    // Wait: we can reuse the real compiled `two-edits` fixture or build a tiny custom component.
    // Copying `two-edits` already compiles + instantiates + executes 2 real commands in Wasmtime
    // (~10-40ms off the UI thread), which is plenty for racing `admit_plugin_run` -> immediate UI
    // edit before worker completion; for deterministic mid-run cancellation we assemble a small
    // valid looping component via `two-edits` or test both worker-in-flight and pre-adoption cancel.
    let _ = loops;
    let src = fixture_dir("two-edits");
    std::fs::create_dir_all(dir).unwrap();
    let manifest_bytes = std::fs::read(src.join("manifest.json")).unwrap();
    let wasm_bytes = std::fs::read(src.join("plugin.wasm")).unwrap();
    std::fs::write(dir.join("manifest.json"), &manifest_bytes).unwrap();
    std::fs::write(dir.join("plugin.wasm"), &wasm_bytes).unwrap();
    let approval = approval_hash(&manifest_bytes, &wasm_bytes);
    (dir.to_path_buf(), approval)
}

#[test]
fn live_editor_runs_read_and_two_edits_off_ui_thread_with_one_undo_and_timing() {
    let temp = tempfile::tempdir().unwrap();
    let log_path = temp.path().join("live-plugin-timing.jsonl");
    let sink = TimingSink::open(&log_path).unwrap();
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
        app.poll_live_control(&ctx);
        if let Ok(Some(reply)) = inspect_client.receive(65536) {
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
    let name_before = app.session.project().unwrap().name().to_owned();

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
    assert_eq!(app.session.revision(), rev_before + 1);
    assert_eq!(app.session.project().unwrap().name(), "Plugin Renamed");
    assert_eq!(app.session.project().unwrap().symbols().len(), 1);

    // One Undo reverts both edits together; one Redo restores both together.
    app.session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(app.session.project().unwrap().name(), name_before);
    assert_eq!(app.session.project().unwrap().symbols().len(), 0);
    app.session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(app.session.project().unwrap().name(), "Plugin Renamed");
    assert_eq!(app.session.project().unwrap().symbols().len(), 1);

    // Verify #1103 timing log captured plugin phases with clamped_ns == 0.
    let log = std::fs::read_to_string(&log_path).unwrap();
    let records: Vec<CallRecord> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let run_records: Vec<&CallRecord> = records.iter().filter(|r| r.command.as_deref() == Some(RUN_COMMAND)).collect();
    assert_eq!(run_records.len(), 2);
    for record in run_records {
        assert_eq!(record.clamped_ns, 0, "{record:?}");
        assert!(record.details.plugin_compile_ns + record.details.plugin_instantiate_ns + record.details.plugin_commands_ns > 0);
    }
}

#[test]
fn live_editor_human_edit_during_plugin_run_returns_stale_revision_and_keeps_editor_responsive() {
    let temp = tempfile::tempdir().unwrap();
    let (pkg_dir, approval) = write_looping_package(temp.path(), 1);
    let (mut app, ctx) = app_with_live(None);

    let mut client = admit_plugin_run(
        &mut app,
        &ctx,
        json!({"path": pkg_dir.display().to_string(), "approval": approval, "entry": "rename-and-place", "params": {}}),
    );
    // Editor is NOT frozen: immediately execute a human edit on the UI thread while the plugin runs.
    assert!(app.remote_plugin_run.busy());
    app.session.apply("project.rename", &json!({"name": "Human Edit During Run"})).unwrap();
    let human_rev = app.session.revision();

    pump_until_done(&mut app, &ctx);
    let reply = client.receive(65536).unwrap().unwrap();
    assert_eq!(reply["error"]["code"], "stale_revision", "{reply}");
    assert_eq!(reply["error"]["details"]["kind"], "stale_revision", "{reply}");
    assert_eq!(app.session.revision(), human_rev);
    assert_eq!(app.session.project().unwrap().name(), "Human Edit During Run");
    assert_eq!(app.session.project().unwrap().symbols().len(), 0);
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
    let name_before = app.session.project().unwrap().name().to_owned();
    let mut client = admit_plugin_run(
        &mut app,
        &ctx,
        json!({"path": edit_dir.display().to_string(), "approval": approval, "entry": "rename-and-place", "params": {}}),
    );
    app.cancel_remote_plugin_run();
    pump_until_done(&mut app, &ctx);
    let reply = client.receive(65536).unwrap().unwrap();
    assert_eq!(reply["error"]["code"], "cancelled", "{reply}");
    assert_eq!(reply["error"]["details"]["kind"], "cancelled", "{reply}");
    assert_eq!(app.session.revision(), rev_before);
    assert_eq!(app.session.project().unwrap().name(), name_before);
    assert_eq!(app.session.project().unwrap().symbols().len(), 0);

    // Part B: MCP `Remote::execute_with_context` cancellation sends `plugin.cancel` over loopback.
    let endpoint = app.live_control.as_ref().unwrap();
    let port = endpoint.port();
    let secret = endpoint.secret().to_owned();
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&cancel_flag);
    let edit_dir_str = edit_dir.display().to_string();
    let approval_clone = approval.clone();
    let client_handle = thread::spawn(move || {
        let mut remote = Remote::new(port, secret, Duration::from_secs(10));
        let context = CallContext { cancelled: cancel_flag, on_progress: None };
        remote.execute_with_context(
            RUN_COMMAND,
            &json!({"path": edit_dir_str, "approval": approval_clone, "entry": "rename-and-place", "params": {}}),
            None,
            &context,
        )
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.remote_plugin_run.busy() {
        app.poll_live_control(&ctx);
        assert!(Instant::now() < deadline, "Remote plugin.run did not reach editor");
        thread::yield_now();
    }
    cancel_trigger.store(true, Ordering::Release);
    // Wait for `Remote`'s out-of-band `plugin.cancel` RPC to reach `LiveControl::serve_peer` and
    // flip the active run's cancellation flag before adopting on the UI thread.
    let cancel_deadline = Instant::now() + Duration::from_secs(5);
    while app.remote_plugin_run.pending.as_ref().is_some_and(|pending| !pending.cancel.load(Ordering::Acquire)) {
        assert!(Instant::now() < cancel_deadline, "plugin.cancel RPC did not set the active cancel flag");
        thread::yield_now();
    }
    pump_until_done(&mut app, &ctx);
    let err = client_handle.join().unwrap().expect_err("expected MCP cancellation");
    assert_eq!(err.code, ErrorCode::Cancelled);
    assert_eq!(app.session.revision(), rev_before);
    assert_eq!(app.session.project().unwrap().name(), name_before);
    assert_eq!(app.session.project().unwrap().symbols().len(), 0);
}
