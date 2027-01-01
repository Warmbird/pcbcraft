//! Schematic ERC job service costs: what the input path pays to start, poll and cancel a full
//! run, and what each rule costs off it. These do not observe physical presentation latency.
use super::*;
use crate::board_drc::jobs::{Queue, Request};
use pcbcraft_engine::erc;
use std::sync::Arc;

/// The largest generated schematic, kept under the engine's symbol limit.
const MAX_PARTS: usize = 4000;

/// Build the measured schematic through shared commands: `parts` resistors on a grid, each with
/// one pin wired to an open end, giving three ERC findings per part (unconnected pin, dangling
/// wire, and single-pin net).
pub fn fixture(parts: usize) -> Result<Session> {
    if !(1..=MAX_PARTS).contains(&parts) {
        return Err(format!("ERC fixture parts must be between 1 and {MAX_PARTS}"));
    }
    let mut session = Session::default();
    session.apply("project.new", &json!({})).map_err(|e| e.to_string())?;
    for i in 0..parts {
        let (x, y) = (((i % 64) as i64 - 32) * 25_400_000, ((i / 64) as i64 - 32) * 25_400_000);
        let revision = session.revision();
        session
            .apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":y,"expected_revision":revision}))
            .map_err(|e| e.to_string())?;
        let project = session.project().ok_or("fixture project closed")?;
        let (pin, at) = project
            .symbols()
            .get(i)
            .and_then(|symbol| symbol.terminals().first().copied())
            .and_then(|pin| Some((pin, project.terminal_position(pin)?)))
            .ok_or("placed resistor has no pin")?;
        let to = json!({"x_nm":at.x_nm - 5_080_000,"y_nm":at.y_nm});
        let revision = session.revision();
        session
            .apply(pcbcraft_engine::DRAW_WIRE, &json!({"from":pin.inspect(),"to":to,"bends":[],"expected_revision":revision}))
            .map_err(|e| e.to_string())?;
    }
    Ok(session)
}

/// Measure job capture, each rule step, queue polls and cancellation acknowledgement on one
/// generated schematic. Prepare the `schematic.run_erc` reference before timing. After each
/// timed step loop, compare report bytes and check the revision and snapshot identity before
/// measuring cancellation. Compare saved documents after all iterations.
pub fn run(parts: usize, environment: Environment, iterations: usize) -> Result<serde_json::Value> {
    environment.validate()?;
    if !(1..=1000).contains(&iterations) {
        return Err("ERC iterations must be between 1 and 1000".into());
    }
    let mut session = fixture(parts)?;
    let revision = session.revision();
    let snapshot = session.snapshot().ok_or("fixture project closed")?;
    let bytes = pcbcraft_engine::persistence::encode_documents(snapshot.clone())?;
    let fixture_sha256 = bytes.iter().fold(Sha256::new(), |hash, (path, data)| hash.chain_update(path.as_bytes()).chain_update(data)).finalize();
    let expected_report = session.execute(erc::RUN, &json!({})).map_err(|e| e.to_string())?["erc_report"].clone();
    let expected_findings = expected_report["total_findings"].as_u64().ok_or("ERC report missing total_findings")?;
    let expected = serde_json::to_vec(&expected_report).map_err(|e| e.to_string())?;
    let mut samples = BTreeMap::new();
    let mut queue_stats = Vec::new();
    for _ in 0..iterations {
        let mut job = timed(&mut samples, "erc.capture", || session.erc_job()).map_err(|e| e.to_string())?;
        let begin = clock_ms();
        let mut steps = 0;
        loop {
            let stage = job.progress().stage;
            let done = timed(&mut samples, &format!("erc.step.{stage}"), || job.step(1));
            steps += 1;
            if steps > erc::rules().len() + 1 {
                return Err("ERC job took more than one step per rule".into());
            }
            if done {
                break;
            }
        }
        samples.entry("erc.engine_total".into()).or_default().push(clock_ms() - begin);
        let actual = job.take_report().ok_or("ERC job completed without report")?;
        if serde_json::to_vec(&serde_json::to_value(&actual).map_err(|e| e.to_string())?).map_err(|e| e.to_string())? != expected {
            return Err("ERC job report differs from schematic.run_erc".into());
        }
        if session.revision() != revision || !session.snapshot().is_some_and(|p| Arc::ptr_eq(&p, &snapshot)) {
            return Err("an ERC job changed the session".into());
        }

        let mut queue = Queue::<erc::Job>::default();
        queue.submit(Request { id: 1, job: session.erc_job().map_err(|e| e.to_string())? });
        let began = clock_ms();
        queue.cancel();
        loop {
            let completion = timed(&mut samples, "erc.queue_poll", || queue.poll());
            if let Some(completion) = completion {
                if completion.report.map_err(|e| e.to_string())?.is_some() {
                    // A native worker may finish before cancellation reaches it; the host still
                    // rejects its revoked generation, so record the race in the evidence.
                    queue_stats.push(json!({"completed_before_cancel_observed":true}));
                }
                break;
            }
            if clock_ms() - began > 30_000. {
                return Err("ERC cancellation acknowledgement timed out".into());
            }
            #[cfg(not(target_arch = "wasm32"))]
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        samples.entry("erc.cancel_acknowledgement".into()).or_default().push(clock_ms() - began);
        queue_stats
            .push(json!({"running":usize::from(queue.busy()),"replaced":queue.replaced,"canceled":queue.canceled,"completed":queue.completed}));
    }
    if pcbcraft_engine::persistence::encode_documents(session.snapshot().ok_or("fixture project closed")?)? != bytes {
        return Err("ERC measurement changed the saved documents".into());
    }
    Ok(json!({
        "schema": "pcbcraft-erc-jobs-performance/1",
        "environment": environment,
        "target": if cfg!(target_arch = "wasm32") { "browser-erc-cpu" } else { "native-erc-cpu" },
        "fixture": {"recipe": "resistor-grid-open-pin", "parts": parts, "findings": expected_findings, "documents_sha256": format!("{fixture_sha256:x}")},
        "iterations": iterations,
        "step_units": "one rule",
        "metrics": samples.into_iter().map(|(id, s)| Metric::new(&id, s)).collect::<Vec<_>>(),
        "queues": queue_stats,
        "correctness": "job report byte-equal to schematic.run_erc; no authored mutation",
        "unmeasured": ["compositor presentation", "physical cancellation-to-visible latency", "incremental ERC"]
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn environment() -> Environment {
        Environment {
            revision: "test".into(),
            hardware: "test runner".into(),
            os: "test host".into(),
            runtime: "correctness only".into(),
            compiler: "test compiler".into(),
            profile: "test".into(),
            power: "unknown".into(),
            notes: String::new(),
        }
    }

    /// The ERC performance diagnostic validates bounds, verifies report equivalence and records
    /// capture, per-rule step, total, poll and cancellation metrics.
    #[test]
    fn erc_jobs_diagnostic_checks_bounds_and_records_metrics() {
        assert!(fixture(0).err().unwrap().contains("between 1 and"));
        assert!(fixture(MAX_PARTS + 1).err().unwrap().contains("between 1 and"));
        assert!(run(4, environment(), 0).err().unwrap().contains("iterations must be between 1 and 1000"));
        assert!(run(4, environment(), 1001).err().unwrap().contains("iterations must be between 1 and 1000"));
        let mut unlabeled = environment();
        unlabeled.hardware.clear();
        assert!(run(4, unlabeled, 1).err().unwrap().contains("environment fields must be nonempty"));

        let report = run(16, environment(), 2).unwrap();
        assert_eq!(report["schema"], "pcbcraft-erc-jobs-performance/1");
        assert_eq!(report["fixture"]["parts"], 16);
        assert_eq!(report["fixture"]["findings"], 48);
        assert_eq!(report["iterations"], 2);
        let ids: BTreeSet<_> = report["metrics"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
        for id in [
            "erc.capture",
            "erc.engine_total",
            "erc.queue_poll",
            "erc.cancel_acknowledgement",
            "erc.step.Finishing report",
            "erc.step.No-connect and unconnected pins",
            "erc.step.Bus names and entries",
            "erc.step.Unmatched hierarchical labels",
        ] {
            assert!(ids.contains(id), "missing metric {id} in {ids:?}");
        }
    }
}
