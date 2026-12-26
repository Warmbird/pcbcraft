//! Matched, headless command paths (plugin-host RFC §10). The fixture is generated here;
//! only the original Rust guest is compiled separately, before any measurements.

use std::{fs, path::Path, process::Command, sync::Arc, time::Instant};

use pcbcraft_engine::{
    ADD_TRACKS, INITIALIZE_BOARD_SETUP, MOVE_SYMBOL, PLACE_SYMBOL, Project, SET_SYMBOL_FIELDS, Session, SessionScope,
    board::setup::LayerPurpose,
    phase_timing,
    plugin_host::{inspect_package_bytes, with_benchmark_commands},
};
use pcbcraft_mcp::{EXECUTE_BATCH, Headless, MAX_BATCH_STEPS, PROTOCOL_VERSION, Server, TimingSink, timing::PhaseDetails};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::Result;

pub const WORKFLOW_SIZES: [usize; 3] = [10, 100, 1_000];
const PATHS: [&str; 5] = ["sequential MCP", "ordered batch", "Rust/WASM cold", "Rust/WASM warm", "direct Rust"];

struct Fixture {
    project: Arc<Project>,
    revision: u64,
    layer: Uuid,
}

impl Fixture {
    fn new() -> Result<Self> {
        let mut session = Session::default();
        session.execute("project.new", &json!({"name":"Plugin Bench", "create_board":true})).map_err(|e| e.to_string())?;
        let args = json!({"copper_layers":2, "expected_revision":session.revision()});
        session.execute(INITIALIZE_BOARD_SETUP, &args).map_err(|e| e.to_string())?;
        let project = session.snapshot().ok_or("missing project")?;
        let layer =
            project.board_setup().ok_or("missing setup")?.layers().iter().find(|l| l.purpose == LayerPurpose::Copper).ok_or("missing copper")?.id;
        let mut reopened = Session::with_scope(SessionScope::Edit);
        reopened.open_snapshot(Arc::clone(&project));
        Ok(Self { project, revision: reopened.revision(), layer })
    }

    // Keep this generator independent of the Rust guest: the snapshot check catches drift.
    fn steps(&self, ops: usize) -> Vec<(&'static str, Value)> {
        (0..ops)
            .map(|i| {
                let k = i / 4;
                let (col, row) = (k % 25, k / 25);
                let symbol = format!("symbol-{}", self.revision + (k * 4) as u64 + 1);
                let (command, mut args) = match i % 4 {
                    0 => (PLACE_SYMBOL, json!({"definition":"resistor", "x_nm":col*20_320_000, "y_nm":row*20_320_000})),
                    1 => (MOVE_SYMBOL, json!({"symbol":symbol, "x_nm":col*20_320_000+2_540_000, "y_nm":row*20_320_000})),
                    2 => (SET_SYMBOL_FIELDS, json!({"symbol":symbol, "reference":format!("R{}",k+1), "value":format!("{}R",1000+k*10)})),
                    _ => {
                        let (x, y) = (col * 5_000_000, row * 2_000_000);
                        (ADD_TRACKS, json!({"layer":self.layer, "width_nm":250_000, "points":[{"x_nm":x,"y_nm":y},{"x_nm":x+2_500_000,"y_nm":y}]}))
                    }
                };
                args["expected_revision"] = json!(self.revision + i as u64);
                (command, args)
            })
            .collect()
    }
}

// The commands create random UUIDs for unconnected tracks. They have no references
// in this fixture. Compare everything else, including both board projections.
fn snapshot(mut inspection: Value, ops: usize) -> Result<Value> {
    let mut project = inspection["project"].take();
    let count = |v: &Value| v.as_array().map(Vec::len);
    if count(&project["schematic"]["symbols"]) != Some(ops.div_ceil(4)) || count(&project["boards"][0]["tracks"]) != Some(ops / 4) {
        return Err(format!("unexpected symbol or track count for {ops} edits"));
    }
    for key in ["/board/tracks", "/boards/0/tracks"] {
        if let Some(tracks) = project.pointer_mut(key).and_then(Value::as_array_mut) {
            for track in tracks.iter_mut() {
                track["id"] = Value::Null;
            }
            // The engine stores tracks sorted by their random IDs. Compare the multiset
            // of full records instead, preserving multiplicity and all routed properties.
            tracks.sort_by_cached_key(Value::to_string);
        }
    }
    Ok(project)
}

#[derive(Clone, Debug, Default, Serialize)]
struct Sample {
    wall_ns: u64,
    per_op_ns: u64,
    compile_ns: u64,
    instantiate_to_first_command_ns: u64,
    start_ns: u64,
    json_ns: u64,
    wit_guest_ns: u64,
    scratch_ns: u64,
    geometry_ns: u64,
    connectivity_ns: u64,
    adoption_ns: u64,
    response_bytes: u64,
    turns: u64,
    wasm_peak_bytes: u64,
    process_hwm_kib: Option<u64>,
}

impl Sample {
    fn finish(&mut self, ops: usize) -> Result<()> {
        self.per_op_ns = self.wall_ns / ops as u64;
        let (phases, dropped) = phase_timing::take();
        if dropped != 0 || phases.is_empty() {
            return Err(format!("incomplete command phase timing ({dropped} dropped)"));
        }
        for phase in phases {
            let ns = phase.elapsed.as_nanos() as u64;
            match phase.path.rsplit('/').next() {
                Some("pin_bounds" | "relations" | "certify") => self.geometry_ns += ns,
                Some("reconcile" | "connectivity") => self.connectivity_ns += ns,
                _ => (),
            }
        }
        self.process_hwm_kib = fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|text| text.lines().find_map(|line| line.strip_prefix("VmHWM:")?.split_whitespace().next()?.parse().ok()));
        Ok(())
    }
}

fn direct(base: &Fixture, steps: &[(&str, Value)]) -> Result<(Sample, Value)> {
    let mut session = Session::with_scope(SessionScope::Edit);
    session.open_snapshot(Arc::clone(&base.project));
    let mut sample = Sample::default();
    phase_timing::take();
    let start = Instant::now();
    for (command, args) in steps {
        let reply = session.execute(command, args).map_err(|e| format!("{command}: {e}"))?;
        let encode = Instant::now();
        sample.response_bytes += reply.to_string().len() as u64;
        sample.json_ns += encode.elapsed().as_nanos() as u64;
    }
    sample.wall_ns = start.elapsed().as_nanos() as u64;
    sample.finish(steps.len())?;
    Ok((sample, snapshot(session.inspect(), steps.len())?))
}

fn request(id: usize, tool: &str, arguments: Value) -> String {
    let frame = json!({"jsonrpc":"2.0", "id":id, "method":"tools/call", "params":{"name":tool,"arguments":arguments}});
    format!("{frame}\n")
}

fn mcp(base: &Fixture, ops: usize, frames: &[String]) -> Result<(Sample, Value)> {
    let (sink, records) = TimingSink::memory();
    let backend = Headless::with_scope(SessionScope::Edit, Some(Arc::clone(&base.project))).with_plugins();
    let mut server = Server::new(Box::new(backend)).with_timing(sink);
    server.handle(json!({"jsonrpc":"2.0", "id":0,"method":"initialize","params":{
        "protocolVersion":PROTOCOL_VERSION,"capabilities":{},"clientInfo":{"name":"plugin-bench","version":"1"}
    }}));
    server.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    records.lock().map_err(|e| e.to_string())?.clear();
    let mut sample = Sample { turns: frames.len() as u64, ..Sample::default() };
    let mut out = Vec::new();
    phase_timing::take();
    let start = Instant::now();
    for frame in frames {
        out.clear();
        server.serve(frame.as_bytes(), &mut out).map_err(|e| e.to_string())?;
        sample.response_bytes += out.len() as u64;
        let reply: Value = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
        if reply.get("error").is_some() || reply["result"]["isError"] == true || reply["result"].is_null() {
            return Err(format!("MCP failed at {}: {reply}", reply["id"]));
        }
    }
    sample.wall_ns = start.elapsed().as_nanos() as u64;
    sample.finish(ops)?;
    let mut timing = PhaseDetails::default();
    for record in records.lock().map_err(|e| e.to_string())?.iter() {
        timing.add_assign(record.details);
    }
    sample.compile_ns = timing.plugin_compile_ns;
    sample.instantiate_to_first_command_ns = timing.plugin_to_first_command_ns;
    sample.start_ns = sample.compile_ns + sample.instantiate_to_first_command_ns;
    sample.wit_guest_ns = timing.plugin_execution_ns.saturating_sub(timing.plugin_to_first_command_ns);
    sample.json_ns = timing.parse_ns + timing.serialize_ns;
    sample.scratch_ns = timing.batch_begin_ns + timing.plugin_begin_ns;
    sample.adoption_ns = timing.batch_commit_ns + timing.plugin_adoption_ns;
    if timing.plugin_compile_ns != 0 {
        let reply: Value = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
        let text = reply["result"]["content"][0]["text"].as_str().ok_or("missing plugin response")?;
        let body: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if body["result"]["ops"] != ops || body["run_usage"]["host_calls"] != ops {
            return Err(format!("guest did not execute {ops} commands: {body}"));
        }
        sample.wasm_peak_bytes = body["run_usage"]["memory_peak_bytes"].as_u64().ok_or("missing WASM memory peak")?;
    }
    let inspected = server.backend().call("project.inspect", json!({})).map_err(|e| e.message().to_owned())?;
    Ok((sample, snapshot(inspected, ops)?))
}

#[derive(Serialize)]
struct Row {
    ops: usize,
    path: &'static str,
    median: Sample,
    trials: Vec<Sample>,
}

fn median(samples: &[Sample]) -> Sample {
    // Require an odd run count so the median of each measure is an observed value.
    macro_rules! medians {
        ($($field:ident),+) => { Sample { $($field: {
            let mut values: Vec<_> = samples.iter().map(|sample| sample.$field).collect();
            values.sort_unstable();
            values[values.len()/2]
        }),+ } };
    }
    medians!(
        wall_ns,
        per_op_ns,
        compile_ns,
        instantiate_to_first_command_ns,
        start_ns,
        json_ns,
        wit_guest_ns,
        scratch_ns,
        geometry_ns,
        connectivity_ns,
        adoption_ns,
        response_bytes,
        turns,
        wasm_peak_bytes,
        process_hwm_kib
    )
}

#[derive(Serialize)]
pub struct BenchReport {
    machine: String,
    profile: &'static str,
    runs: usize,
    rows: Vec<Row>,
}

fn build_guest(root: &Path) -> Result<()> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/build-plugin-fixtures.py");
    let python = if cfg!(windows) { "python" } else { "python3" };
    let status = Command::new(python).arg(script).arg("--bench").arg(root).status().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("cannot build Rust guest; install the wasm32-unknown-unknown target".into());
    }
    Ok(())
}

/// Build the guest once, outside the timers. Every pair runs identical bytes on fresh sessions:
/// the first sees a new component cache key and the second reuses that key, not the instance.
pub fn run_suite(sizes: &[usize], runs: usize, machine: &str) -> Result<BenchReport> {
    if runs.is_multiple_of(2) || runs > 99 || sizes.iter().any(|n| !WORKFLOW_SIZES.contains(n)) {
        return Err("expected 1..99 odd trials and 10, 100 or 1000 operations".into());
    }
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    build_guest(root.path())?;
    let package = root.path().join("bench-workflow");
    let manifest = fs::read(package.join("manifest.json")).map_err(|e| e.to_string())?;
    let component = fs::read(package.join("plugin.wasm")).map_err(|e| e.to_string())?;
    let base = Fixture::new()?;
    let mut rows = Vec::new();
    for &ops in sizes {
        let steps = base.steps(ops);
        let sequential: Vec<_> =
            steps.iter().enumerate().map(|(i, (cmd, args))| request(i + 1, "execute", json!({"command":cmd,"params":args}))).collect();
        let batches: Vec<_> = steps
            .chunks(MAX_BATCH_STEPS)
            .enumerate()
            .map(|(i, chunk)| {
                let entries: Vec<_> = chunk.iter().map(|(cmd, args)| json!({"command":cmd,"args":args})).collect();
                request(i + 1, EXECUTE_BATCH, json!({"expected_revision":chunk[0].1["expected_revision"],"steps":entries}))
            })
            .collect();
        let mut trials = PATHS.map(|_| Vec::new());
        for _ in 0..runs {
            static TAG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let mut cold = component.clone();
            cold.extend([0, 9, 0]); // Custom section, nine payload bytes: empty name and a unique u64.
            cold.extend(TAG.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_le_bytes());
            fs::write(package.join("plugin.wasm"), &cold).map_err(|e| e.to_string())?;
            let approval = inspect_package_bytes("bench-workflow", &manifest, &cold).map_err(|e| e.to_string())?.approval;
            let plugin = [request(
                1,
                "execute",
                json!({"command":"plugin.run","params":{
                    "path":package,"approval":approval,"entry":"run-workflow","params":{"ops":ops,"base_revision":base.revision,"layer":base.layer}
                }}),
            )];
            let (reference, expected) = direct(&base, &steps)?;
            trials[4].push(reference);
            for (index, frames) in [sequential.as_slice(), batches.as_slice(), &plugin, &plugin].into_iter().enumerate() {
                let (sample, actual) = with_benchmark_commands(|| mcp(&base, ops, frames)).map_err(|e| format!("{} ({ops}): {e}", PATHS[index]))?;
                if actual != expected {
                    let key = expected.as_object().and_then(|object| object.keys().find(|key| actual[*key] != expected[*key]));
                    return Err(format!("{} snapshot differs from direct Rust for {ops} edits at {key:?}", PATHS[index]));
                }
                trials[index].push(sample);
            }
        }
        for (path, trials) in PATHS.into_iter().zip(trials) {
            rows.push(Row { ops, path, median: median(&trials), trials });
        }
    }
    let profile = if cfg!(debug_assertions) { "debug assertions enabled" } else { "release" };
    Ok(BenchReport { machine: format!("{} ({}/{})", machine, std::env::consts::OS, std::env::consts::ARCH), profile, runs, rows })
}

pub fn format_markdown(report: &BenchReport) -> String {
    let ms = |ns: u64| ns as f64 / 1_000_000.0;
    let mut out = format!(
        "# Matched plugin benchmarks\n\n{}; {}; medians of {} runs. All project snapshots matched.\n\n",
        report.machine, report.profile, report.runs
    );
    out.push_str("| Edits | Path | Wall ms | ms/edit | Compile/cache ms | Instantiate¹ ms | JSON ms | WIT² ms | Scratch ms | Geometry ms | Connectivity ms | Adopt ms | Bytes | Turns | Process HWM KiB | WASM peak B |\n");
    out.push_str("|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n");
    for row in &report.rows {
        let m = &row.median;
        let rss = m.process_hwm_kib.map_or_else(|| "—".into(), |k| k.to_string());
        out.push_str(&format!(
            "| {} | {} | {:.3} | {:.4} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {} | {} | {} | {} |\n",
            row.ops,
            row.path,
            ms(m.wall_ns),
            ms(m.per_op_ns),
            ms(m.compile_ns),
            ms(m.instantiate_to_first_command_ns),
            ms(m.json_ns),
            ms(m.wit_guest_ns),
            ms(m.scratch_ns),
            ms(m.geometry_ns),
            ms(m.connectivity_ns),
            ms(m.adoption_ns),
            m.response_bytes,
            m.turns,
            rss,
            m.wasm_peak_bytes
        ));
        if row.path == "direct Rust" {
            out.push_str(&format!("| {} | Python/WASM | — | — | — | — | — | — | — | — | — | — | — | — | — | — |\n", row.ops));
        }
    }
    out.push_str(
        "\nPython/WASM awaits PR P. Live-editor frames are not measured (headless). 1,000 edits use four batches: 256 + 256 + 256 + 232.\n\n",
    );
    out.push_str("¹ From transaction begin through instantiation to the first host command. ² Guest and WIT/JSON time thereafter, excluding engine commands. Neither is an isolated runtime counter.\n\n");
    for row in report.rows.iter().filter(|r| r.path == "Rust/WASM warm") {
        let m = &row.median;
        let verdict = |met| if met { "met" } else { "not met" };
        match row.ops {
            10 => out.push_str(&format!(
                "- Simple edit (10-edit average) in 1–10 ms: {} ({:.4} ms).\n- Warm start below 100 ms: {} ({:.3} ms).\n",
                verdict((1_000_000..=10_000_000).contains(&m.per_op_ns)),
                ms(m.per_op_ns),
                verdict(m.start_ns < 100_000_000),
                ms(m.start_ns)
            )),
            100 => out.push_str(&format!("- 100 edits below 1 s: {} ({:.3} ms).\n", verdict(m.wall_ns < 1_000_000_000), ms(m.wall_ns))),
            _ => (),
        }
    }
    out
}

#[cfg(test)]
mod plugin_tests {
    use super::*;

    #[test]
    fn smoke_10_ops_all_columns_match_snapshot() -> Result<()> {
        let started = Instant::now();
        let report = run_suite(&[10], 1, "CI")?;
        assert_eq!(report.rows.len(), 5);
        for (row, turns) in report.rows.iter().zip([10, 1, 1, 1, 0]) {
            let sample = &row.median;
            assert_eq!(sample.turns, turns);
            assert!(sample.wall_ns > 0 && sample.response_bytes > 0 && sample.geometry_ns > 0 && sample.connectivity_ns > 0);
            if row.path.starts_with("Rust/WASM") {
                assert!(sample.wasm_peak_bytes > 0 && sample.compile_ns > 0 && sample.instantiate_to_first_command_ns > 0);
            }
        }
        assert!(format_markdown(&report).contains("Python/WASM"));
        eprintln!("10-edit smoke including guest build and snapshot checks: {:?}", started.elapsed());
        Ok(())
    }
}
