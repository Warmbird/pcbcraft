//! MCP headless integration tests for `plugin.inspect` and `plugin.run` (#100 PR D).

use std::{
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

use pcbcraft_engine::{SessionScope, plugin_host::approval_hash};
use serde_json::{Value, json};

use crate::{Backend, Headless, Server, TimingSink, timing::CallRecord};

fn fixture_dir(name: &str) -> PathBuf {
    std::env::var_os("PCBCRAFT_RUST_PROOF")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/plugins"))
        .join(name)
}

fn new_headless_with_project(scope: SessionScope) -> Headless {
    let mut builder = Headless::default();
    let _ = builder.call("engine.execute", json!({"command": "project.new", "params": {}})).unwrap();
    let project = builder.project().unwrap();
    Headless::with_scope(scope, Some(project)).with_plugins()
}

fn tool_call(server: &mut Server, id: u64, name: &str, args: Value) -> Value {
    let reply = server
        .handle(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {"name": name, "arguments": args}
        }))
        .unwrap();
    reply["result"].clone()
}

fn parse_text_result(result: &Value) -> Value {
    assert_ne!(result.get("isError").and_then(Value::as_bool), Some(true), "unexpected tool error: {result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("pcbcraft-mcp-{prefix}-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn headless_mcp_discovers_inspects_runs_and_records_plugin_timing_phases() {
    let temp = TempDir::new("timing");
    let log_path = temp.path().join("timing.jsonl");
    let sink = TimingSink::to_file(&log_path).unwrap();
    let mut server = Server::new(Box::new(new_headless_with_project(SessionScope::Edit))).with_timing(sink);

    // Discovery exposes both plugin.inspect and plugin.run.
    let described = parse_text_result(&tool_call(&mut server, 1, "describe_command", json!({"command": "plugin.inspect"})));
    assert_eq!(described["id"], "plugin.inspect");
    let described_run = parse_text_result(&tool_call(&mut server, 2, "describe_command", json!({"command": "plugin.run"})));
    assert_eq!(described_run["id"], "plugin.run");

    // 1. Read fixture: returns result + run_usage, adds no history.
    let read_path = fixture_dir("read-sheet");
    let read_info = parse_text_result(&tool_call(
        &mut server,
        3,
        "execute",
        json!({"command": "plugin.inspect", "params": {"path": read_path.display().to_string()}}),
    ));
    assert_eq!(read_info["manifest"]["id"], "read-sheet");
    let read_approval = read_info["approval"].as_str().unwrap().to_owned();
    let before = parse_text_result(&tool_call(&mut server, 4, "inspect_project", json!({})));

    let read_out = parse_text_result(&tool_call(
        &mut server,
        5,
        "execute",
        json!({
            "command": "plugin.run",
            "params": {
                "path": read_path.display().to_string(),
                "approval": read_approval,
                "entry": "inspect-sheet",
                "params": {}
            }
        }),
    ));
    assert_eq!(read_out["changed"], false);
    assert!(read_out["run_usage"]["fuel_consumed"].as_u64().unwrap() > 0);
    let after_read = parse_text_result(&tool_call(&mut server, 6, "inspect_project", json!({})));
    assert_eq!(after_read["revision"], before["revision"]);

    // 2. Two-edit fixture: adds ONE Undo step and ONE Redo step.
    let edit_path = fixture_dir("two-edits");
    let edit_info = parse_text_result(&tool_call(
        &mut server,
        7,
        "execute",
        json!({"command": "plugin.inspect", "params": {"path": edit_path.display().to_string()}}),
    ));
    let edit_approval = edit_info["approval"].as_str().unwrap().to_owned();
    let edit_out = parse_text_result(&tool_call(
        &mut server,
        8,
        "execute",
        json!({
            "command": "plugin.run",
            "params": {
                "path": edit_path.display().to_string(),
                "approval": edit_approval,
                "entry": "rename-and-place",
                "params": {}
            }
        }),
    ));
    assert_eq!(edit_out["changed"], true);
    assert_eq!(edit_out["result"], json!({"renamed": "Plugin Renamed", "placed": "resistor"}));

    let after_edit = parse_text_result(&tool_call(&mut server, 9, "inspect_project", json!({})));
    assert_eq!(after_edit["project"]["name"], "Plugin Renamed");
    assert_eq!(after_edit["project"]["schematic"]["symbols"].as_array().unwrap().len(), 1);

    // One edit.undo reverts both edits together.
    let _ = parse_text_result(&tool_call(&mut server, 10, "execute", json!({"command": "edit.undo", "params": {}})));
    let after_undo = parse_text_result(&tool_call(&mut server, 11, "inspect_project", json!({})));
    assert_eq!(after_undo["project"]["name"], before["project"]["name"]);
    assert_eq!(after_undo["project"]["schematic"]["symbols"].as_array().unwrap().len(), 0);

    // One edit.redo restores both edits together.
    let _ = parse_text_result(&tool_call(&mut server, 12, "execute", json!({"command": "edit.redo", "params": {}})));
    let after_redo = parse_text_result(&tool_call(&mut server, 13, "inspect_project", json!({})));
    assert_eq!(after_redo["project"]["name"], "Plugin Renamed");
    assert_eq!(after_redo["project"]["schematic"]["symbols"].as_array().unwrap().len(), 1);

    // Verify #1103 timing log recorded the plugin phases with clamped_ns == 0.
    let log = std::fs::read_to_string(&log_path).unwrap();
    let records: Vec<CallRecord> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let run_records: Vec<&CallRecord> =
        records.iter().filter(|r| r.tool.as_deref() == Some("execute") && r.command.as_deref() == Some("plugin.run")).collect();
    assert_eq!(run_records.len(), 2);
    for record in run_records {
        assert_eq!(record.clamped_ns, 0);
        assert!(record.details.plugin_compile_ns + record.details.plugin_execution_ns + record.details.plugin_commands_ns > 0);
        assert!(record.phases.command_execution_ns >= record.details.plugin_compile_ns);
    }
}

#[test]
fn headless_mcp_rejects_stale_approval_and_read_only_edits() {
    let temp = TempDir::new("stale");
    let pkg_dir = temp.path().join("two-edits");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::copy(fixture_dir("two-edits").join("manifest.json"), pkg_dir.join("manifest.json")).unwrap();
    std::fs::copy(fixture_dir("two-edits").join("plugin.wasm"), pkg_dir.join("plugin.wasm")).unwrap();

    let mut server = Server::new(Box::new(new_headless_with_project(SessionScope::Edit)));
    let info = parse_text_result(&tool_call(
        &mut server,
        1,
        "execute",
        json!({"command": "plugin.inspect", "params": {"path": pkg_dir.display().to_string()}}),
    ));
    let approval = info["approval"].as_str().unwrap().to_owned();
    let before = parse_text_result(&tool_call(&mut server, 2, "inspect_project", json!({})));

    // Mutate plugin.wasm after inspect -> stale approval hash refused.
    let mut bytes = std::fs::read(pkg_dir.join("plugin.wasm")).unwrap();
    bytes.push(0x00);
    std::fs::write(pkg_dir.join("plugin.wasm"), &bytes).unwrap();
    let failed = tool_call(
        &mut server,
        3,
        "execute",
        json!({
            "command": "plugin.run",
            "params": {"path": pkg_dir.display().to_string(), "approval": approval, "entry": "rename-and-place"}
        }),
    );
    assert_eq!(failed["isError"], true);
    assert_eq!(failed["structuredContent"]["error"]["details"]["kind"], "invalid_input");
    assert_eq!(parse_text_result(&tool_call(&mut server, 4, "inspect_project", json!({})))["revision"], before["revision"]);

    // Read-only scope allows read-sheet and refuses two-edits.
    let mut ro = Server::new(Box::new(new_headless_with_project(SessionScope::ReadOnly)));
    let edit_dir = fixture_dir("two-edits");
    let edit_info = parse_text_result(&tool_call(
        &mut ro,
        1,
        "execute",
        json!({"command": "plugin.inspect", "params": {"path": edit_dir.display().to_string()}}),
    ));
    let ro_fail = tool_call(
        &mut ro,
        2,
        "execute",
        json!({
            "command": "plugin.run",
            "params": {
                "path": edit_dir.display().to_string(),
                "approval": edit_info["approval"],
                "entry": "rename-and-place"
            }
        }),
    );
    assert_eq!(ro_fail["isError"], true);
    assert_eq!(ro_fail["structuredContent"]["error"]["details"]["kind"], "command_failed");
}

struct ChannelReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = (self.buf.len() - self.pos).min(out.len());
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[derive(Clone)]
struct SharedVecWriter(Arc<Mutex<Vec<u8>>>);

impl Write for SharedVecWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// Rendezvous with the reader while the guest is blocked in its first progress callback.
// A second send returns only after the preceding line has been handled by the reader.
struct CancelOnProgress {
    input: Option<mpsc::SyncSender<Vec<u8>>>,
    output: SharedVecWriter,
    frames: Vec<Vec<u8>>,
    overload: bool,
}

impl Write for CancelOnProgress {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.output.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(tx) = self.input.take() {
            for frame in self.frames.drain(..) {
                tx.send(frame).unwrap();
            }
            assert_eq!(tx.send(Vec::new()).is_err(), self.overload);
        }
        Ok(())
    }
}

#[test]
fn batched_run_honors_cancellation_behind_a_full_queue_and_fails_closed_on_overflow() {
    let dir = fixture_dir("two-edits");
    let approval = approval_hash(&std::fs::read(dir.join("manifest.json")).unwrap(), &std::fs::read(dir.join("plugin.wasm")).unwrap());
    let batch = json!([{"jsonrpc":"2.0", "id":17, "method":"tools/call", "params":{
        "_meta":{"progressToken":"batch"}, "name":"execute", "arguments":{
            "command":"plugin.run", "params":{"path":dir,"approval":approval,"entry":"rename-and-place"}
        }
    }}, {"jsonrpc":"2.0","id":18,"method":"ping"}]);
    let cancel = r#"{"method":"notifications\/cancelled","params":{"requestId":17}}"#;
    let mixed = format!(r#"[{cancel},{{"id":19,"method":"ping"}}]"#);
    for (timed, notification) in [(false, cancel), (true, cancel), (false, mixed.as_str()), (true, mixed.as_str()), (false, "{}")] {
        let overload = notification == "{}";
        let is_batch = notification.starts_with('[');
        let temp = TempDir::new("batch");
        let mut server = Server::new(Box::new(new_headless_with_project(SessionScope::Edit)));
        if timed {
            server = server.with_timing(TimingSink::to_file(&temp.path().join("timing.jsonl")).unwrap());
        }
        let before = parse_text_result(&tool_call(&mut server, 1, "inspect_project", json!({})));
        let (tx, rx) = mpsc::sync_channel(0);
        let input = ChannelReader { rx, buf: format!("{batch}\n").into_bytes(), pos: 0 };
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let mut frames = vec![b"{\"method\":\"notifications/initialized\"}\n".to_vec(); if is_batch { 63 } else { 64 }];
        frames.push(format!("{notification}\n").into_bytes());
        let writer = CancelOnProgress { input: Some(tx), output: SharedVecWriter(Arc::clone(&bytes)), frames, overload };
        let result = server.serve_cancellable(BufReader::new(input), writer, || {});
        if overload {
            assert!(result.unwrap_err().to_string().contains("queue full"));
        } else {
            result.unwrap();
        }
        let text = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
        let frames: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(frames[0]["params"]["progressToken"], "batch");
        if is_batch {
            assert_eq!(frames.last().unwrap()[0]["id"], 19);
        }
        let replies = frames.iter().find(|frame| frame.is_array()).unwrap();
        assert_eq!(replies[0]["result"]["structuredContent"]["error"]["details"]["kind"], "cancelled", "{text}");
        assert_eq!(replies[1]["id"], 18);
        let after = parse_text_result(&tool_call(&mut server, 2, "inspect_project", json!({})));
        assert_eq!(after["revision"], before["revision"]);
        assert_eq!(after["project"], before["project"]);
        if is_batch {
            // The original mixed batch must not leave a second cancellation behind.
            parse_text_result(&server.handle(batch[0].clone()).unwrap()["result"]);
        }
    }
}

#[test]
fn queued_batch_of_257_requests_honors_cancellation_of_last_edit() {
    let dir = fixture_dir("two-edits");
    let approval = approval_hash(&std::fs::read(dir.join("manifest.json")).unwrap(), &std::fs::read(dir.join("plugin.wasm")).unwrap());
    let edit = json!({"id":357,"method":"tools/call","params":{"name":"execute","arguments":{
        "command":"plugin.run","params":{"path":dir,"approval":approval,"entry":"rename-and-place"}
    }}});
    let mut busy = edit.clone();
    busy["id"] = json!(17);
    busy["params"]["_meta"] = json!({"progressToken":"busy"});
    let mut queued: Vec<_> = (101..357).map(|id| json!({"id":id,"method":"ping"})).collect();
    queued.push(edit.clone());
    let cancels: Vec<_> = (101..=357).map(|id| json!({"method":"notifications/cancelled","params":{"requestId":id}})).collect();
    for timed in [false, true] {
        let temp = TempDir::new("pending");
        let mut server = Server::new(Box::new(new_headless_with_project(SessionScope::Edit)));
        if timed {
            server = server.with_timing(TimingSink::to_file(&temp.path().join("timing.jsonl")).unwrap());
        }
        let before = parse_text_result(&tool_call(&mut server, 1, "inspect_project", json!({})));
        let (tx, rx) = mpsc::sync_channel(0);
        let input = ChannelReader { rx, buf: format!("{busy}\n").into_bytes(), pos: 0 };
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let frames = vec![
            format!("{}\n", json!(queued)).into_bytes(),
            format!("{}\n", json!(cancels)).into_bytes(),
            b"{\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":17}}\n".to_vec(),
        ];
        let writer = CancelOnProgress { input: Some(tx), output: SharedVecWriter(Arc::clone(&bytes)), frames, overload: false };
        server.serve_cancellable(BufReader::new(input), writer, || {}).unwrap();
        let text = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
        let responses: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        let reply = responses[256].clone();
        assert_eq!(reply["id"], 357);
        assert_eq!(reply["result"]["structuredContent"]["error"]["details"]["kind"], "cancelled", "{reply}");
        let after = parse_text_result(&tool_call(&mut server, 2, "inspect_project", json!({})));
        assert_eq!(after["revision"], before["revision"]);
        assert_eq!(after["project"], before["project"]);
    }
}

struct NotifyOnFlush {
    output: SharedVecWriter,
    flushed: mpsc::Sender<()>,
}

impl Write for NotifyOnFlush {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.output.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.output.flush()?;
        let _ = self.flushed.send(());
        Ok(())
    }
}

#[test]
fn late_cancellations_after_completed_requests_do_not_cancel_later_plugin_or_batch_runs() {
    let dir = fixture_dir("read-sheet");
    let approval = approval_hash(&std::fs::read(dir.join("manifest.json")).unwrap(), &std::fs::read(dir.join("plugin.wasm")).unwrap());
    let plugin_req = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 401,
            "method": "tools/call",
            "params": {
                "name": "execute",
                "arguments": {
                    "command": "plugin.run",
                    "params": {"path": dir, "approval": approval, "entry": "inspect-sheet", "params": {}}
                }
            }
        })
    );
    let batch_req = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 402,
            "method": "tools/call",
            "params": {
                "name": crate::EXECUTE_BATCH,
                "arguments": {
                    "steps": [{"command": "schematic.inspect_sheet", "args": {}}]
                }
            }
        })
    );

    for timed in [false, true] {
        let mut server = Server::new(Box::new(new_headless_with_project(SessionScope::Edit)));
        if timed {
            server = server.with_timing(TimingSink::memory().0);
        }
        let (input_tx, input_rx) = mpsc::channel();
        let (flush_tx, flush_rx) = mpsc::channel();
        let out_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let writer = NotifyOnFlush { output: SharedVecWriter(Arc::clone(&out_buf)), flushed: flush_tx };
        let plugin_line = plugin_req.clone();
        let batch_line = batch_req.clone();
        let feeder = std::thread::spawn(move || {
            for id in 1..=300 {
                let ping = format!("{}\n", json!({"jsonrpc": "2.0", "id": id, "method": "ping"}));
                if input_tx.send(ping.into_bytes()).is_err() || flush_rx.recv().is_err() {
                    return;
                }
                let cancel = format!("{}\n", json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}}));
                if input_tx.send(cancel.into_bytes()).is_err() {
                    return;
                }
            }
            let _ = input_tx.send(plugin_line.into_bytes());
            let _ = input_tx.send(batch_line.into_bytes());
        });
        server.serve_cancellable(BufReader::new(ChannelReader { rx: input_rx, buf: Vec::new(), pos: 0 }), writer, || {}).unwrap();
        feeder.join().unwrap();
        let text = String::from_utf8(out_buf.lock().unwrap().clone()).unwrap();
        let frames: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let plugin_reply = frames.iter().find(|f| f["id"] == 401).expect("plugin.run reply");
        assert_ne!(plugin_reply["result"]["isError"], true, "late cancels must not cancel fresh plugin.run: {plugin_reply}");
        let batch_reply = frames.iter().find(|f| f["id"] == 402).expect("execute_batch reply");
        assert_ne!(batch_reply["result"]["isError"], true, "late cancels must not cancel fresh execute_batch: {batch_reply}");
    }
}

#[test]
fn failed_stdout_does_not_wait_for_stdin_eof() {
    let (tx, rx) = mpsc::channel();
    let (done, result) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let mut server = Server::new(Box::new(new_headless_with_project(SessionScope::Edit)));
        let input = BufReader::new(ChannelReader { rx, buf: Vec::new(), pos: 0 });
        // An empty fixed-size destination fails the first write_all with WriteZero.
        let output = std::io::Cursor::new([0_u8; 0]);
        let _ = done.send(server.serve_cancellable_inner(input, output, None::<fn()>));
    });
    tx.send(b"not-json\n".to_vec()).unwrap();
    let response = result.recv_timeout(std::time::Duration::from_secs(5));
    drop(tx);
    server.join().unwrap();
    assert_eq!(response.unwrap().unwrap_err().kind(), std::io::ErrorKind::WriteZero);
}

#[test]
fn serve_cancellable_emits_progress_notifications_and_honors_cancelled_notification() {
    // 1. Progress notifications on two-edits fixture (request 10).
    let edit_dir = fixture_dir("two-edits");
    let manifest_bytes = std::fs::read(edit_dir.join("manifest.json")).unwrap();
    let wasm_bytes = std::fs::read(edit_dir.join("plugin.wasm")).unwrap();
    let approval = approval_hash(&manifest_bytes, &wasm_bytes);

    let req_10 = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "_meta": {"progressToken": "tok-1"},
                "name": "execute",
                "arguments": {
                    "command": "plugin.run",
                    "params": {
                        "path": edit_dir.display().to_string(),
                        "approval": approval,
                        "entry": "rename-and-place",
                        "params": {}
                    }
                }
            }
        })
    );
    // 2. Queued request 11 followed by notifications/cancelled while request 10 is in flight.
    let req_11 = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "execute",
                "arguments": {
                    "command": "plugin.run",
                    "params": {
                        "path": edit_dir.display().to_string(),
                        "approval": approval,
                        "entry": "rename-and-place",
                        "params": {}
                    }
                }
            }
        })
    );
    let cancel_11 = format!("{}\n", json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 11}}));

    let (tx, rx) = mpsc::sync_channel(0);
    let out_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let writer = CancelOnProgress {
        input: Some(tx),
        output: SharedVecWriter(Arc::clone(&out_buf)),
        frames: vec![req_11.into_bytes(), cancel_11.into_bytes()],
        overload: false,
    };

    let mut server = Server::new(Box::new(new_headless_with_project(SessionScope::Edit)));
    server.serve_cancellable(BufReader::new(ChannelReader { rx, buf: req_10.into_bytes(), pos: 0 }), writer, || {}).unwrap();

    let text = String::from_utf8(out_buf.lock().unwrap().clone()).unwrap();
    let frames: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();

    let progress_msgs: Vec<String> = frames
        .iter()
        .filter(|f| f["method"] == "notifications/progress" && f["params"]["progressToken"] == "tok-1")
        .map(|f| f["params"]["message"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(progress_msgs, vec!["Renaming project".to_owned(), "Placing symbol".to_owned()]);

    let reply_10 = frames.iter().find(|f| f["id"] == 10).unwrap();
    assert_ne!(reply_10["result"]["isError"], true);

    let reply_11 = frames.iter().find(|f| f["id"] == 11).unwrap();
    assert_eq!(reply_11["result"]["isError"], true);
    assert_eq!(reply_11["result"]["structuredContent"]["error"]["details"]["kind"], "cancelled");

    // Request 11 must not have applied a second edit (only request 10's single resistor exists).
    let after = parse_text_result(&tool_call(&mut server, 12, "inspect_project", json!({})));
    assert_eq!(after["project"]["name"], "Plugin Renamed");
    assert_eq!(after["project"]["schematic"]["symbols"].as_array().unwrap().len(), 1);
}
