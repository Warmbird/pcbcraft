//! Matched execution-path benchmarks for #100 PR G (`docs/RFC/plugin-host.md` §10).
//!
//! Compares four native execution paths on identical original command-generated workflows of
//! 10, 100 and 1,000 operations (`schematic.place_symbol`, `schematic.move_symbol`,
//! `schematic.set_symbol_fields`, `board.add_tracks`):
//! - sequential MCP `execute` calls over stdio JSON-RPC framing;
//! - ordered batches (`engine.execute_batch`, PR E; 1,000 ops split into 4 batches of 250 steps);
//! - one Rust/WASM plugin run (`plugin.run`, PR D) measured cold (fresh compile) and warm (reuse);
//! - direct `Session::execute` calls from Rust.
//!
//! The Python/WASM column is left empty until PR P lands.

use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use pcbcraft_engine::{
    ADD_TRACKS, INITIALIZE_BOARD_SETUP, MOVE_SYMBOL, PLACE_SYMBOL, Project, SET_SYMBOL_FIELDS, Session, SessionScope,
    board::setup::LayerPurpose,
    phase_timing,
    plugin_host::inspect_package_bytes,
};
use pcbcraft_mcp::{
    EXECUTE_BATCH, Headless, MAX_BATCH_STEPS, PROTOCOL_VERSION, Server, TimingSink,
    timing::{CallRecord, PhaseDetails},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::Result;

/// Workflow sizes required by `docs/RFC/plugin-host.md` §10.
pub const WORKFLOW_SIZES: [usize; 3] = [10, 100, 1_000];

/// Column names in report order (Python/WASM remains empty until PR P).
pub const COLUMNS: [&str; 5] = ["sequential_mcp", "ordered_batch", "rust_wasm_plugin", "python_wasm", "direct_engine"];

/// Canonical final-state snapshot used to prove every column produces the same project.
/// Track UUIDs are random per command invocation, so track `id` fields are cleared before equality.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CanonicalSnapshot {
    project: Value,
    symbol_count: usize,
    track_count: usize,
}

fn normalize_track_ids(board: &mut Value) -> usize {
    let Some(tracks) = board.get_mut("tracks").and_then(Value::as_array_mut) else {
        return 0;
    };
    for track in tracks.iter_mut() {
        if let Some(obj) = track.as_object_mut() {
            obj.insert("id".into(), Value::String(String::new()));
        }
    }
    tracks.len()
}

fn canonical_from_inspect(mut inspected: Value, expected_ops: usize) -> Result<CanonicalSnapshot> {
    let mut project = inspected
        .get_mut("project")
        .map(Value::take)
        .filter(|v| !v.is_null())
        .ok_or_else(|| "project.inspect reply missing `project`".to_owned())?;
    let symbol_count = project["symbols"].as_array().map_or(0, Vec::len);
    let mut track_count = 0usize;
    if let Some(board) = project.get_mut("board") {
        track_count = normalize_track_ids(board);
    }
    if let Some(boards) = project.get_mut("boards").and_then(Value::as_array_mut) {
        for board in boards {
            let count = normalize_track_ids(board);
            if track_count == 0 {
                track_count = count;
            }
        }
    }
    let expected_symbols = expected_ops.div_ceil(4);
    let expected_tracks = expected_ops / 4;
    if symbol_count != expected_symbols || track_count != expected_tracks {
        return Err(format!(
            "unexpected final counts for ops={expected_ops}: got {symbol_count} symbols / {track_count} tracks, expected {expected_symbols} / {expected_tracks}"
        ));
    }
    Ok(CanonicalSnapshot { project, symbol_count, track_count })
}

/// One measured run of a single `(column, ops)` pair.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrialSample {
    pub wall_ns: u64,
    pub ns_per_op: u64,
    pub cold_compile_ns: u64,
    pub warm_compile_ns: u64,
    pub guest_exec_ns: u64,
    pub wit_json_overhead_ns: u64,
    pub scratch_begin_ns: u64,
    pub geom_conn_ns: u64,
    pub adoption_ns: u64,
    pub response_bytes: usize,
    pub llm_round_trips: usize,
    pub peak_rss_bytes: Option<u64>,
    pub wasm_peak_memory_bytes: Option<u64>,
    pub wasm_fuel_consumed: Option<u64>,
    pub phase_dropped: usize,
}

/// Aggregated median metrics for one `(column, ops)` entry across `runs` trials.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ColumnSummary {
    pub column: String,
    pub ops: usize,
    pub runs: usize,
    pub batches_used: usize,
    pub median: TrialSample,
    pub trials: Vec<TrialSample>,
}

/// RFC §10 hypothesis verdict (reported without tuning).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HypothesisCheck {
    pub name: String,
    pub threshold: String,
    pub observed: String,
    pub met: bool,
}

/// Complete matched-benchmark report.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchReport {
    pub schema: String,
    pub machine: String,
    pub os_arch: String,
    pub profile: String,
    pub runs_per_cell: usize,
    pub phase_timing_enabled: bool,
    pub live_editor_frame_times: String,
    pub python_wasm_status: String,
    pub snapshots_matched: bool,
    pub reproduce_command: String,
    pub summaries: Vec<ColumnSummary>,
    pub hypotheses: Vec<HypothesisCheck>,
}

struct BaseFixture {
    project: Arc<Project>,
    base_revision: u64,
    front_layer: Uuid,
}

fn build_base_fixture() -> Result<BaseFixture> {
    let mut session = Session::default();
    session.execute("project.new", &json!({"name": "Plugin Bench", "create_board": true})).map_err(|e| e.to_string())?;
    let rev = session.revision();
    session
        .execute(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": rev}))
        .map_err(|e| e.to_string())?;
    let snap = session.snapshot().ok_or_else(|| "base fixture missing snapshot".to_owned())?;
    let mut fresh = Session::with_scope(SessionScope::Edit);
    fresh.open_snapshot(snap);
    let project = fresh.snapshot().ok_or_else(|| "reopened fixture missing snapshot".to_owned())?;
    let front_layer = project
        .board_setup()
        .ok_or_else(|| "missing board setup".to_owned())?
        .layers()
        .iter()
        .find(|layer| layer.purpose == LayerPurpose::Copper)
        .ok_or_else(|| "missing copper layer".to_owned())?
        .id;
    Ok(BaseFixture { project, base_revision: fresh.revision(), front_layer })
}

fn step_spec(i: usize, base_revision: u64, front_layer: Uuid, include_expected_revision: bool) -> (&'static str, Value) {
    let k = (i / 4) as i64;
    let phase = i % 4;
    let col = k % 25;
    let row = k / 25;
    let rev = base_revision + i as u64;
    let sym = format!("symbol-{}", base_revision + (k as u64) * 4 + 1);
    let (cmd, mut params) = match phase {
        0 => (PLACE_SYMBOL, json!({"definition": "resistor", "x_nm": col * 20_320_000, "y_nm": row * 20_320_000})),
        1 => (MOVE_SYMBOL, json!({"symbol": sym, "x_nm": col * 20_320_000 + 2_540_000, "y_nm": row * 20_320_000})),
        2 => (SET_SYMBOL_FIELDS, json!({"symbol": sym, "reference": format!("R{}", k + 1), "value": format!("{}R", 1000 + k * 10)})),
        _ => {
            let x0 = col * 5_000_000;
            let y = row * 2_000_000;
            (
                ADD_TRACKS,
                json!({
                    "layer": front_layer,
                    "width_nm": 250_000,
                    "points": [{"x_nm": x0, "y_nm": y}, {"x_nm": x0 + 2_500_000, "y_nm": y}]
                }),
            )
        }
    };
    if include_expected_revision && let Some(map) = params.as_object_mut() {
        map.insert("expected_revision".into(), json!(rev));
    }
    (cmd, params)
}

fn read_vm_hwm_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
                return Some(kb.saturating_mul(1024));
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn sum_geom_conn_ns(phases: &[phase_timing::Phase]) -> u64 {
    let mut total: u64 = 0;
    for phase in phases {
        let leaf = phase.path.rsplit('/').next().unwrap_or(phase.path.as_str());
        let under_reconcile = phase.path.contains("/reconcile/");
        let is_geom_conn = match leaf {
            "reconcile" | "pin_bounds" | "relations" | "certify" => true,
            "connectivity" | "route" | "obstacles" | "derived_check" => !under_reconcile,
            _ => false,
        };
        if is_geom_conn {
            total = total.saturating_add(u64::try_from(phase.elapsed.as_nanos()).unwrap_or(u64::MAX));
        }
    }
    total
}

fn sum_phase_details(records: &[CallRecord]) -> PhaseDetails {
    let mut acc = PhaseDetails::default();
    for rec in records {
        acc.add_assign(rec.details);
    }
    acc
}

fn initialize_mcp_server(project: Arc<Project>) -> Result<(Server, Arc<std::sync::Mutex<Vec<CallRecord>>>)> {
    let (sink, records) = TimingSink::memory();
    let headless = Headless::with_scope(SessionScope::Edit, Some(project)).with_plugins();
    let mut server = Server::new(Box::new(headless)).with_timing(sink);
    let init = format!(
        "{}\n{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {"protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": "plugin-bench", "version": "0.1"}}
        }),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}})
    );
    let mut init_out = Vec::new();
    server.serve(Cursor::new(init.as_bytes()), &mut init_out).map_err(|e| e.to_string())?;
    records.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    Ok((server, records))
}

fn parse_mcp_replies(raw: &[u8]) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for line in std::str::from_utf8(raw).map_err(|e| e.to_string())?.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let val: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
        if val.get("error").is_some() {
            return Err(format!("MCP JSON-RPC error: {val}"));
        }
        if val["result"].get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(format!("MCP tool error: {val}"));
        }
        out.push(val);
    }
    Ok(out)
}

fn run_sequential_mcp(base: &BaseFixture, ops: usize) -> Result<(TrialSample, CanonicalSnapshot)> {
    let (mut server, records) = initialize_mcp_server(Arc::clone(&base.project))?;
    let mut input = String::with_capacity(ops * 192);
    for i in 0..ops {
        let (cmd, params) = step_spec(i, base.base_revision, base.front_layer, true);
        let req = json!({
            "jsonrpc": "2.0",
            "id": i + 1,
            "method": "tools/call",
            "params": {"name": "execute", "arguments": {"command": cmd, "params": params}}
        });
        input.push_str(&req.to_string());
        input.push('\n');
    }
    let mut output = Vec::with_capacity(ops * 256);
    phase_timing::take();
    let start = Instant::now();
    server.serve(Cursor::new(input.as_bytes()), &mut output).map_err(|e| e.to_string())?;
    let wall_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let (phases, dropped) = phase_timing::take();
    let replies = parse_mcp_replies(&output)?;
    if replies.len() != ops {
        return Err(format!("sequential_mcp expected {ops} replies, got {}", replies.len()));
    }
    let details = sum_phase_details(&records.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    let totals = details.totals();
    let sample = TrialSample {
        wall_ns,
        ns_per_op: wall_ns / (ops.max(1) as u64),
        wit_json_overhead_ns: totals.transport_ns.saturating_add(totals.dispatch_ns).saturating_add(totals.response_preparation_ns),
        geom_conn_ns: sum_geom_conn_ns(&phases),
        response_bytes: output.len(),
        llm_round_trips: ops,
        peak_rss_bytes: read_vm_hwm_bytes(),
        phase_dropped: dropped,
        ..TrialSample::default()
    };
    let snap = snapshot_from_backend(server.backend(), ops)?;
    Ok((sample, snap))
}

fn snapshot_from_backend(backend: &mut dyn pcbcraft_mcp::Backend, expected_ops: usize) -> Result<CanonicalSnapshot> {
    let inspected = backend.call("project.inspect", json!({})).map_err(|e| e.message().to_owned())?;
    canonical_from_inspect(inspected, expected_ops)
}

fn run_ordered_batch(base: &BaseFixture, ops: usize) -> Result<(TrialSample, usize, CanonicalSnapshot)> {
    let (mut server, records) = initialize_mcp_server(Arc::clone(&base.project))?;
    let chunk_size = if ops > MAX_BATCH_STEPS { 250 } else { ops };
    let mut input = String::new();
    let mut batches = 0usize;
    let mut offset = 0usize;
    while offset < ops {
        let end = (offset + chunk_size).min(ops);
        let steps: Vec<Value> = (offset..end)
            .map(|i| {
                let (cmd, params) = step_spec(i, base.base_revision, base.front_layer, false);
                json!({"command": cmd, "args": params})
            })
            .collect();
        batches += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": batches,
            "method": "tools/call",
            "params": {
                "name": EXECUTE_BATCH,
                "arguments": {"expected_revision": base.base_revision + offset as u64, "steps": steps}
            }
        });
        input.push_str(&req.to_string());
        input.push('\n');
        offset = end;
    }
    let mut output = Vec::new();
    phase_timing::take();
    let start = Instant::now();
    server.serve(Cursor::new(input.as_bytes()), &mut output).map_err(|e| e.to_string())?;
    let wall_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let (phases, dropped) = phase_timing::take();
    let replies = parse_mcp_replies(&output)?;
    if replies.len() != batches {
        return Err(format!("ordered_batch expected {batches} replies, got {}", replies.len()));
    }
    let details = sum_phase_details(&records.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    let totals = details.totals();
    let sample = TrialSample {
        wall_ns,
        ns_per_op: wall_ns / (ops.max(1) as u64),
        wit_json_overhead_ns: totals.transport_ns.saturating_add(totals.dispatch_ns).saturating_add(totals.response_preparation_ns),
        scratch_begin_ns: details.batch_begin_ns,
        geom_conn_ns: sum_geom_conn_ns(&phases),
        adoption_ns: details.batch_commit_ns,
        response_bytes: output.len(),
        llm_round_trips: batches,
        peak_rss_bytes: read_vm_hwm_bytes(),
        phase_dropped: dropped,
        ..TrialSample::default()
    };
    let snap = snapshot_from_backend(server.backend(), ops)?;
    Ok((sample, batches, snap))
}

fn fixture_dir() -> PathBuf {
    std::env::var_os("PCBCRAFT_RUST_PROOF")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/plugins"))
        .join("bench-workflow")
}

/// Append a valid WebAssembly custom section (id 0) carrying a unique tag so `craft-plugin-wasm`
/// sees distinct component bytes and performs a true cold compile on each cold trial.
fn append_unique_custom_section(wasm: &[u8], tag: &str) -> Vec<u8> {
    let name = b"pcbcraft-bench-cold";
    let payload_len = 1 + name.len() + tag.len();
    let mut out = Vec::with_capacity(wasm.len() + 4 + payload_len);
    out.extend_from_slice(wasm);
    out.push(0x00); // custom section id
    let mut n = payload_len;
    loop {
        let mut byte = (n & 0x7F) as u8;
        n >>= 7;
        if n != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if n == 0 {
            break;
        }
    }
    out.push(name.len() as u8);
    out.extend_from_slice(name);
    out.extend_from_slice(tag.as_bytes());
    out
}

fn write_temp_plugin_package(manifest_bytes: &[u8], component_bytes: &[u8], label: &str) -> Result<(PathBuf, String)> {
    let dir = std::env::temp_dir().join(format!("pcbcraft-plugin-bench-{label}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("manifest.json"), manifest_bytes).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("plugin.wasm"), component_bytes).map_err(|e| e.to_string())?;
    let inspected = inspect_package_bytes("bench-workflow", manifest_bytes, component_bytes).map_err(|e| e.to_string())?;
    Ok((dir, inspected.approval))
}

fn run_plugin_once(base: &BaseFixture, ops: usize, pkg_dir: &Path, approval: &str) -> Result<(TrialSample, CanonicalSnapshot)> {
    let (mut server, records) = initialize_mcp_server(Arc::clone(&base.project))?;
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "execute",
            "arguments": {
                "command": "plugin.run",
                "params": {
                    "path": pkg_dir.to_string_lossy(),
                    "approval": approval,
                    "entry": "run-workflow",
                    "params": {
                        "ops": ops,
                        "base_revision": base.base_revision,
                        "layer": base.front_layer.to_string()
                    }
                }
            }
        }
    });
    let line = format!("{req}\n");
    let mut output = Vec::new();
    phase_timing::take();
    let start = Instant::now();
    server.serve(Cursor::new(line.as_bytes()), &mut output).map_err(|e| e.to_string())?;
    let wall_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let (phases, dropped) = phase_timing::take();
    let replies = parse_mcp_replies(&output)?;
    let body_text = replies.first().and_then(|v| v["result"]["content"][0]["text"].as_str()).unwrap_or("{}");
    let body: Value = serde_json::from_str(body_text).unwrap_or(Value::Null);
    let wasm_peak = body["run_usage"]["peak_memory_bytes"].as_u64();
    let wasm_fuel = body["run_usage"]["fuel_consumed"].as_u64();
    let details = sum_phase_details(&records.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    let totals = details.totals();
    let sample = TrialSample {
        wall_ns,
        ns_per_op: wall_ns / (ops.max(1) as u64),
        warm_compile_ns: details.plugin_compile_ns,
        guest_exec_ns: details.plugin_execution_ns,
        wit_json_overhead_ns: details
            .plugin_execution_ns
            .saturating_add(totals.transport_ns)
            .saturating_add(totals.dispatch_ns)
            .saturating_add(totals.response_preparation_ns),
        scratch_begin_ns: details.plugin_begin_ns,
        geom_conn_ns: sum_geom_conn_ns(&phases),
        adoption_ns: details.plugin_adoption_ns,
        response_bytes: output.len(),
        llm_round_trips: 1,
        peak_rss_bytes: read_vm_hwm_bytes(),
        wasm_peak_memory_bytes: wasm_peak,
        wasm_fuel_consumed: wasm_fuel,
        phase_dropped: dropped,
        ..TrialSample::default()
    };
    let snap = snapshot_from_backend(server.backend(), ops)?;
    Ok((sample, snap))
}

fn run_direct_engine(base: &BaseFixture, ops: usize) -> Result<(TrialSample, CanonicalSnapshot)> {
    let mut session = Session::with_scope(SessionScope::Edit);
    session.open_snapshot(Arc::clone(&base.project));
    let mut response_bytes = 0usize;
    phase_timing::take();
    let start = Instant::now();
    for i in 0..ops {
        let (cmd, params) = step_spec(i, base.base_revision, base.front_layer, true);
        let reply = session.execute(cmd, &params).map_err(|e| e.to_string())?;
        response_bytes += reply.to_string().len();
    }
    let wall_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let (phases, dropped) = phase_timing::take();
    let snap = canonical_from_inspect(session.inspect(), ops)?;
    let sample = TrialSample {
        wall_ns,
        ns_per_op: wall_ns / (ops.max(1) as u64),
        geom_conn_ns: sum_geom_conn_ns(&phases),
        response_bytes,
        llm_round_trips: 0,
        peak_rss_bytes: read_vm_hwm_bytes(),
        phase_dropped: dropped,
        ..TrialSample::default()
    };
    Ok((sample, snap))
}

fn median_u64(mut vals: Vec<u64>) -> u64 {
    if vals.is_empty() {
        return 0;
    }
    vals.sort_unstable();
    vals[vals.len() / 2]
}

fn median_sample(trials: &[TrialSample]) -> TrialSample {
    let first = trials.first().cloned().unwrap_or_default();
    TrialSample {
        wall_ns: median_u64(trials.iter().map(|t| t.wall_ns).collect()),
        ns_per_op: median_u64(trials.iter().map(|t| t.ns_per_op).collect()),
        cold_compile_ns: median_u64(trials.iter().map(|t| t.cold_compile_ns).collect()),
        warm_compile_ns: median_u64(trials.iter().map(|t| t.warm_compile_ns).collect()),
        guest_exec_ns: median_u64(trials.iter().map(|t| t.guest_exec_ns).collect()),
        wit_json_overhead_ns: median_u64(trials.iter().map(|t| t.wit_json_overhead_ns).collect()),
        scratch_begin_ns: median_u64(trials.iter().map(|t| t.scratch_begin_ns).collect()),
        geom_conn_ns: median_u64(trials.iter().map(|t| t.geom_conn_ns).collect()),
        adoption_ns: median_u64(trials.iter().map(|t| t.adoption_ns).collect()),
        response_bytes: median_u64(trials.iter().map(|t| t.response_bytes as u64).collect()) as usize,
        llm_round_trips: first.llm_round_trips,
        peak_rss_bytes: trials.iter().filter_map(|t| t.peak_rss_bytes).max(),
        wasm_peak_memory_bytes: trials.iter().filter_map(|t| t.wasm_peak_memory_bytes).max(),
        wasm_fuel_consumed: trials.iter().filter_map(|t| t.wasm_fuel_consumed).next(),
        phase_dropped: trials.iter().map(|t| t.phase_dropped).max().unwrap_or(0),
    }
}

/// Run the full matched benchmark matrix across `sizes` with `runs` trials per cell (median reported).
pub fn run_suite(sizes: &[usize], runs: usize, machine: &str) -> Result<BenchReport> {
    let runs = runs.max(1);
    let base = build_base_fixture()?;
    let pkg_root = fixture_dir();
    let manifest_bytes = std::fs::read(pkg_root.join("manifest.json")).map_err(|e| format!("read manifest: {e}"))?;
    let component_bytes = std::fs::read(pkg_root.join("plugin.wasm")).map_err(|e| format!("read plugin.wasm: {e}"))?;
    let warm_pkg = inspect_package_bytes("bench-workflow", &manifest_bytes, &component_bytes).map_err(|e| e.to_string())?;
    let mut summaries = Vec::new();

    for &ops in sizes {
        let mut seq_trials = Vec::with_capacity(runs);
        let mut batch_trials = Vec::with_capacity(runs);
        let mut plugin_trials = Vec::with_capacity(runs);
        let mut direct_trials = Vec::with_capacity(runs);
        let mut batches_used = 1usize;

        // Prime the in-memory compiled-component cache once so warm trials measure component reuse.
        let (_, expected) = run_plugin_once(&base, ops, &pkg_root, &warm_pkg.approval)?;

        for trial_idx in 0..runs {
            let (s_sample, s_snap) = run_sequential_mcp(&base, ops)?;
            let (b_sample, b_count, b_snap) = run_ordered_batch(&base, ops)?;
            batches_used = b_count;

            // Measure a true cold compile+instantiate on unique component bytes, then a warm reused run.
            let cold_bytes = append_unique_custom_section(&component_bytes, &format!("cold-{ops}-{trial_idx}"));
            let (cold_dir, cold_approval) = write_temp_plugin_package(&manifest_bytes, &cold_bytes, &format!("cold-{ops}-{trial_idx}"))?;
            let cold_res = run_plugin_once(&base, ops, &cold_dir, &cold_approval);
            let _ = std::fs::remove_dir_all(&cold_dir);
            let (cold_sample, cold_snap) = cold_res?;

            let (mut warm_sample, w_snap) = run_plugin_once(&base, ops, &pkg_root, &warm_pkg.approval)?;
            warm_sample.cold_compile_ns = cold_sample.warm_compile_ns;

            let (d_sample, d_snap) = run_direct_engine(&base, ops)?;

            if s_snap != expected || b_snap != expected || cold_snap != expected || w_snap != expected || d_snap != expected {
                return Err(format!("snapshot mismatch at ops={ops}, trial={trial_idx}"));
            }

            seq_trials.push(s_sample);
            batch_trials.push(b_sample);
            plugin_trials.push(warm_sample);
            direct_trials.push(d_sample);
        }

        summaries.push(ColumnSummary { column: "sequential_mcp".into(), ops, runs, batches_used: ops, median: median_sample(&seq_trials), trials: seq_trials });
        summaries.push(ColumnSummary { column: "ordered_batch".into(), ops, runs, batches_used, median: median_sample(&batch_trials), trials: batch_trials });
        summaries.push(ColumnSummary { column: "rust_wasm_plugin".into(), ops, runs, batches_used: 1, median: median_sample(&plugin_trials), trials: plugin_trials });
        summaries.push(ColumnSummary { column: "direct_engine".into(), ops, runs, batches_used: 0, median: median_sample(&direct_trials), trials: direct_trials });
    }

    let find = |col: &str, ops: usize| summaries.iter().find(|s| s.column == col && s.ops == ops);
    let mut hypotheses = Vec::new();
    if let Some(p10) = find("rust_wasm_plugin", 10) {
        let simple_ms = p10.median.ns_per_op as f64 / 1_000_000.0;
        hypotheses.push(HypothesisCheck {
            name: "Simple edit in 1-10 ms (Rust/WASM per-op at 10 ops)".into(),
            threshold: "<= 10.0 ms".into(),
            observed: format!("{simple_ms:.3} ms/op"),
            met: simple_ms <= 10.0,
        });
        let warm_start_ms = (p10.median.warm_compile_ns + p10.median.guest_exec_ns) as f64 / 1_000_000.0;
        hypotheses.push(HypothesisCheck {
            name: "Warm start under 100 ms (compile cache + instantiate/guest)".into(),
            threshold: "< 100.0 ms".into(),
            observed: format!("{warm_start_ms:.3} ms"),
            met: warm_start_ms < 100.0,
        });
    }
    if let Some(p100) = find("rust_wasm_plugin", 100) {
        let wall_ms = p100.median.wall_ns as f64 / 1_000_000.0;
        hypotheses.push(HypothesisCheck {
            name: "100 edits under 1 s (Rust/WASM plugin)".into(),
            threshold: "< 1000.0 ms".into(),
            observed: format!("{wall_ms:.2} ms"),
            met: wall_ms < 1000.0,
        });
    }

    let profile = if cfg!(debug_assertions) { "ci/dev (debug_assertions=true)" } else { "release (debug_assertions=false)" };
    Ok(BenchReport {
        schema: "pcbcraft.plugin_bench.v1".into(),
        machine: machine.to_owned(),
        os_arch: format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
        profile: profile.into(),
        runs_per_cell: runs,
        phase_timing_enabled: phase_timing::ENABLED,
        live_editor_frame_times: "not measured (headless harness)".into(),
        python_wasm_status: "empty until PR P (plugin-host-05-p1)".into(),
        snapshots_matched: true,
        reproduce_command: "cargo run --release -p pcbcraft-app --features performance-harness --example board_perf -- plugin_bench \"$(uname -m)\" 3 report.md".into(),
        summaries,
        hypotheses,
    })
}

fn ms(ns: u64) -> String {
    format!("{:.3}", ns as f64 / 1_000_000.0)
}

/// Format a [`BenchReport`] as a reviewable Markdown table covering every RFC §10 measure.
pub fn format_markdown(report: &BenchReport) -> String {
    let mut out = String::new();
    out.push_str("# Plugin Host Matched Benchmarks (#100 PR G)\n\n");
    out.push_str(&format!("- **Machine:** {} ({})\n", report.machine, report.os_arch));
    out.push_str(&format!("- **Build profile:** {}\n", report.profile));
    out.push_str(&format!("- **Runs per cell:** {} (medians reported)\n", report.runs_per_cell));
    out.push_str(&format!("- **Engine phase timing (`command-phase-timing`):** {}\n", report.phase_timing_enabled));
    out.push_str(&format!("- **Snapshot equivalence across all columns:** {}\n", report.snapshots_matched));
    out.push_str(&format!("- **Live-editor frame times:** {}\n", report.live_editor_frame_times));
    out.push_str(&format!("- **Python/WASM column:** {}\n", report.python_wasm_status));
    out.push_str(&format!("- **Reproduce:** `{}`\n\n", report.reproduce_command));
    out.push_str("Note: For the 1,000-op workflow, `ordered_batch` (`engine.execute_batch`) runs as 4 batches of 250 steps (<= 256 step cap).\n\n");

    out.push_str("| Ops | Column | Wall (ms) | Per-op (ms) | Cold start (ms) | Warm start / reuse (ms) | WIT/JSON overhead (ms) | Scratch begin (ms) | Geom+Conn (ms) | Adoption (ms) | Reply (B) | LLM RTs | Peak RSS (MiB) | WASM peak (KiB) |\n");
    out.push_str("|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n");

    for s in &report.summaries {
        let m = &s.median;
        let cold = if s.column == "rust_wasm_plugin" { ms(m.cold_compile_ns) } else { "—".into() };
        let warm = if s.column == "rust_wasm_plugin" { ms(m.warm_compile_ns) } else { "—".into() };
        let rss = m.peak_rss_bytes.map_or_else(|| "—".into(), |b| format!("{:.1}", b as f64 / (1024.0 * 1024.0)));
        let wmem = m.wasm_peak_memory_bytes.map_or_else(|| "—".into(), |b| format!("{:.1}", b as f64 / 1024.0));
        out.push_str(&format!(
            "| {} | `{}` | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            s.ops,
            s.column,
            ms(m.wall_ns),
            ms(m.ns_per_op),
            cold,
            warm,
            ms(m.wit_json_overhead_ns),
            ms(m.scratch_begin_ns),
            ms(m.geom_conn_ns),
            ms(m.adoption_ns),
            m.response_bytes,
            m.llm_round_trips,
            rss,
            wmem,
        ));
    }
    for &ops in &WORKFLOW_SIZES {
        if report.summaries.iter().any(|s| s.ops == ops) {
            out.push_str(&format!(
                "| {ops} | `python_wasm` | — | — | — | — | — | — | — | — | — | — | — | — |\n"
            ));
        }
    }

    out.push_str("\n## RFC §10 Hypotheses (reported without tuning)\n\n");
    out.push_str("| Hypothesis | Threshold | Observed | Status |\n|---|---|---|---|\n");
    for h in &report.hypotheses {
        out.push_str(&format!("| {} | {} | {} | {} |\n", h.name, h.threshold, h.observed, if h.met { "MET" } else { "NOT MET" }));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// CI-sized smoke test: runs the 10-op workflow across all four active columns, verifies
    /// identical final snapshots, non-zero #1103 timing records, and Markdown report generation.
    #[test]
    fn smoke_10_ops_all_columns_match_snapshot() {
        let report = run_suite(&[10], 1, "ci-smoke").unwrap();
        assert!(report.snapshots_matched);
        assert_eq!(report.summaries.len(), 4);
        assert!(report.phase_timing_enabled);
        let plugin = report.summaries.iter().find(|s| s.column == "rust_wasm_plugin").unwrap();
        assert!(plugin.median.wall_ns > 0);
        assert!(plugin.median.cold_compile_ns > 0);
        assert!(plugin.median.wasm_fuel_consumed.unwrap_or(0) > 0);
        assert_eq!(plugin.median.llm_round_trips, 1);
        let seq = report.summaries.iter().find(|s| s.column == "sequential_mcp").unwrap();
        assert_eq!(seq.median.llm_round_trips, 10);
        let batch = report.summaries.iter().find(|s| s.column == "ordered_batch").unwrap();
        assert_eq!(batch.median.llm_round_trips, 1);
        let md = format_markdown(&report);
        assert!(md.contains("python_wasm"));
        assert!(md.contains("not measured (headless harness)"));
    }

    /// Full 10/100/1,000-op benchmark sweep (3 runs each, medians reported) for capturing
    /// committed results on a dedicated runner (`-- --ignored --nocapture`).
    #[test]
    #[ignore = "full 10/100/1000-op benchmark run; invoke explicitly to capture results table"]
    fn full_matched_benchmark_suite() {
        let host = std::env::var("BENCH_MACHINE").unwrap_or_else(|_| format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH));
        let report = run_suite(&WORKFLOW_SIZES, 3, &host).unwrap();
        assert!(report.snapshots_matched);
        println!("\n{}", format_markdown(&report));
    }
}