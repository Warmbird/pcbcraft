use super::*;
use crate::{DRAW_WIRE, PLACE_SYMBOL, SessionScope, erc::run, persistence::encode_documents};
use serde_json::Value;

/// A schematic of `parts` resistors on a grid, each with one pin wired to an open end, built
/// through the shared commands: three findings per part (unconnected pin, dangling wire, and
/// single-pin net).
fn grid(parts: usize) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for i in 0..parts {
        let (x, y) = ((i % 20) as i64 * 25_400_000, (i / 20) as i64 * 25_400_000);
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":y,"expected_revision":s.revision()})).unwrap();
        let pin = s.project().unwrap().symbols()[i].terminals()[0];
        let at = s.project().unwrap().terminal_position(pin).unwrap();
        let to = json!({"x_nm":at.x_nm - 5_080_000,"y_nm":at.y_nm});
        s.apply(DRAW_WIRE, &json!({"from":pin.inspect(),"to":to,"bends":[],"expected_revision":s.revision()})).unwrap();
    }
    s
}

/// Step a job one unit at a time until its report is ready; returns the report and step count.
fn finish(job: &mut Job) -> (Completed, usize) {
    let mut steps = 0;
    while !job.step(1) {
        steps += 1;
        assert!(steps <= RULES.len() + 1, "a job finishes in one step per rule plus one");
    }
    (job.take_completed().expect("a finished job has its report"), steps + 1)
}

/// A job on a large schematic gives byte-for-byte the report of a direct run and of
/// `schematic.run_erc` on the same revision, and reading it changes nothing in the session.
#[test]
fn job_report_equals_a_direct_run_and_changes_nothing() {
    let mut s = grid(240);
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let (revision, inspected) = (s.revision(), s.inspect());
    let mut job = s.erc_job().unwrap();
    assert_eq!(job.source().revision(), revision);
    let (report, steps) = finish(&mut job);
    assert_eq!(steps, RULES.len() + 1);
    assert_eq!(report.report().total_findings, 720);
    let direct = serde_json::to_vec(&run(s.project().unwrap(), revision)).unwrap();
    assert_eq!(serde_json::to_vec(report.report()).unwrap(), direct);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((s.revision(), s.inspect()), (revision, inspected.clone()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert!(s.erc_report().is_none(), "the job alone never publishes");

    assert!(s.accept_erc(report));
    let ran: Value = s.execute(super::super::RUN, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&ran["erc_report"]).unwrap(), serde_json::to_vec(&serde_json::from_slice::<Value>(&direct).unwrap()).unwrap());
    assert_eq!((s.revision(), s.inspect()), (revision, inspected));
}

/// A zero budget does no work; each nonzero step does one rule; progress counts rules, then
/// the finished report, and a finished job hands its report out once.
#[test]
fn steps_are_bounded_and_progress_counts_rules() {
    let s = grid(3);
    let mut job = s.erc_job().unwrap();
    let total = RULES.len() + 1;
    assert_eq!((job.progress().stage, job.progress().completed, job.progress().total), (RULES[0].title, 0, total));
    for _ in 0..3 {
        assert!(!job.step(0));
    }
    assert_eq!(job.progress().completed, 0, "a zero budget evaluates nothing");
    assert!(job.take_report().is_none(), "an unfinished job has no partial report");
    for (index, rule) in RULES.iter().enumerate() {
        assert_eq!((job.progress().stage, job.progress().completed), (rule.title, index));
        assert!(!job.step(usize::MAX), "even a huge budget does one rule");
        assert!(job.take_report().is_none());
    }
    assert_eq!((job.progress().stage, job.progress().completed), ("Finishing report", RULES.len()));
    assert!(job.step(1));
    assert_eq!((job.progress().stage, job.progress().completed, job.progress().total), ("Complete", total, total));
    assert!(job.step(0), "a finished job stays finished");
    assert!(job.take_report().is_some());
    assert!(job.take_report().is_none());
}

/// A report is kept only while the session holds the snapshot the job read: an edit, Undo,
/// Redo, reopening the very same project, another session or mismatched report metadata all
/// refuse it and leave the earlier report in place.
#[test]
fn accept_refuses_a_report_from_an_old_snapshot() {
    let mut s = grid(2);
    let mut edited = s.erc_job().unwrap();
    s.apply("project.rename", &json!({"name":"Changed"})).unwrap();
    let (report, _) = finish(&mut edited);
    assert!(!edited.source().is_current(&s));
    assert!(!s.accept_erc(report));
    assert!(s.erc_report().is_none());

    let mut current = s.erc_job().unwrap();
    let (report, _) = finish(&mut current);
    assert!(s.accept_erc(report));
    let kept = s.erc_report().unwrap().0;

    let mut bad_revision = s.erc_job().unwrap();
    let (mut forged, _) = finish(&mut bad_revision);
    forged.report.revision = forged.report.revision.wrapping_add(1);
    assert!(!s.accept_erc(forged), "mismatched report revision is refused");
    assert!(Arc::ptr_eq(&kept, &s.erc_report().unwrap().0));

    let mut bad_project = s.erc_job().unwrap();
    let (mut forged, _) = finish(&mut bad_project);
    forged.report.project = uuid::Uuid::nil();
    assert!(!s.accept_erc(forged), "mismatched project UUID is refused");
    assert!(Arc::ptr_eq(&kept, &s.erc_report().unwrap().0));

    let mut undone = s.erc_job().unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    let (old, _) = finish(&mut undone);
    assert!(!s.accept_erc(old));
    assert!(Arc::ptr_eq(&kept, &s.erc_report().unwrap().0), "a refused report keeps the earlier one");

    let mut redone = s.erc_job().unwrap();
    s.apply("edit.redo", &json!({})).unwrap();
    let (old, _) = finish(&mut redone);
    assert!(!s.accept_erc(old), "Redo also invalidates the prior source");
    assert!(Arc::ptr_eq(&kept, &s.erc_report().unwrap().0));

    let snapshot = Arc::new(Project::clone(&s.snapshot().unwrap()));
    let mut reopened = s.erc_job().unwrap();
    s.open_snapshot(snapshot);
    let (report, _) = finish(&mut reopened);
    assert!(!s.accept_erc(report), "a new opening of the same snapshot is a new authority");
    assert!(s.erc_report().is_none());

    let other = grid(2);
    let mut foreign = other.erc_job().unwrap();
    let (report, _) = finish(&mut foreign);
    assert!(!s.accept_erc(report), "another session's run never lands here");
}

/// Equal UUIDs and revision numbers do not make divergent snapshots interchangeable.
#[test]
fn equal_revision_branches_cannot_exchange_findings() {
    let snapshot = grid(1).snapshot().unwrap();
    let (mut a, mut b) = (Session::default(), Session::default());
    a.open_snapshot(snapshot.clone());
    b.open_snapshot(snapshot);
    a.apply("project.rename", &json!({"name":"A"})).unwrap();
    b.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":25400000,"y_nm":0,"expected_revision":b.revision()})).unwrap();
    let (own, _) = finish(&mut a.erc_job().unwrap());
    let (other, _) = finish(&mut b.erc_job().unwrap());
    assert_eq!(own.report.project, other.report.project);
    assert_eq!(own.report.revision, other.report.revision);
    assert_ne!(own.report.total_findings, other.report.total_findings);
    assert!(a.accept_erc(own));
    let kept = a.erc_report().unwrap().0;
    assert!(!a.accept_erc(other));
    assert!(Arc::ptr_eq(&kept, &a.erc_report().unwrap().0));
}

/// The worker preserves addressed pin, open wire and hierarchy rows, plus error counts
/// that are not fields in the public report JSON.
#[test]
fn worker_round_trip_preserves_addresses_and_counts() {
    let mut s = grid(64);
    let sheet = s.project().unwrap().sheet_target();
    s.apply(
        crate::hierarchy::ADD_LABEL,
        &json!({"sheet":sheet.id(),"name":"CLK","direction":"input","x_nm":5_080_000,"y_nm":2_540_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    let expected = run(s.project().unwrap(), s.revision());
    assert!(expected.total_errors() > 0);
    let mut job = s.erc_job().unwrap();
    let payload = loop {
        if let Some(payload) = job.worker_batch().unwrap() {
            break payload;
        }
    };
    let response = crate::erc::execute_worker(payload.strip_prefix("erc:").unwrap(), &mut |_| {}).unwrap();
    let done = job.worker_completed(&response).unwrap();
    assert_eq!(done.report().total_errors(), expected.total_errors());
    assert_eq!(serde_json::to_vec(done.report()).unwrap(), serde_json::to_vec(&expected).unwrap());
    s.apply("project.rename", &json!({"name":"Changed"})).unwrap();
    assert!(!s.accept_erc(done));
}

/// Capturing a job needs an open project and runs no rule.
#[test]
fn capturing_needs_a_project() {
    let err = Session::default().erc_job().err().unwrap();
    assert!(matches!(err, CommandError::Unavailable(ref m) if m.contains("no project is open")), "{err:?}");
}

/// Read-only sessions admit `erc_job`, `erc_live_job` and `accept_erc`, matching
/// `schematic.run_erc`, without mutating project data, revision or undo history.
#[test]
fn read_only_session_captures_and_accepts_without_mutating() {
    let source = grid(4).snapshot().unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(source.clone());
    let (revision, root, inspected) = (reader.revision(), reader.history_root_revision(), reader.inspect());
    let mut job = reader.erc_job().unwrap();
    let (report, _) = finish(&mut job);
    let expected = serde_json::to_vec(report.report()).unwrap();
    assert!(reader.accept_erc(report));
    let reply = reader.execute(super::super::REPORT, &json!({})).unwrap();
    assert_eq!(reply["status"], "current");
    assert_eq!(serde_json::to_vec(&reply["erc_report"]).unwrap(), serde_json::to_vec(&serde_json::from_slice::<Value>(&expected).unwrap()).unwrap());

    let mut live_job = reader.erc_live_job(Live::default()).unwrap();
    let (mut live_report, _) = finish(&mut live_job);
    let live = live_report.take_live().expect("finished read-only live job yields updated cache");
    assert_eq!((live.no_connect_runs().full, live.no_connect_runs().incremental), (1, 0));
    assert_eq!(serde_json::to_vec(live_report.report()).unwrap(), expected);
    assert!(reader.accept_erc(live_report));
    assert!(Arc::ptr_eq(&source, &reader.snapshot().unwrap()));
    assert_eq!((reader.revision(), reader.history_root_revision(), reader.inspect()), (revision, root, inspected));
}
/// A live job runs incrementally across sheet-local edits, falls back to a full run when
/// cross-sheet connectivity enters, matches `erc::run` byte-for-byte on every revision, and
/// never exposes its incremental state before completion.
#[test]
fn live_job_runs_incrementally_falls_back_cleanly_and_matches_full_run() {
    let mut s = grid(4);
    let mut job = s.erc_live_job(Live::default()).unwrap();
    assert!(job.take_completed().is_none(), "an unfinished job keeps its live state");
    let (mut first, _) = finish(&mut job);
    let live = first.take_live().expect("a finished live job returns its updated cache");
    assert!(first.take_live().is_none());
    assert_eq!((live.no_connect_runs().full, live.no_connect_runs().incremental), (1, 0));
    assert_eq!(serde_json::to_vec(first.report()).unwrap(), serde_json::to_vec(&run(s.project().unwrap(), s.revision())).unwrap());
    assert!(s.accept_erc(first));

    // Sheet-local edit: connect a second pin to a new wire -> incremental run.
    let pin = s.project().unwrap().symbols()[0].terminals()[1];
    let at = s.project().unwrap().terminal_position(pin).unwrap();
    s.apply(DRAW_WIRE, &json!({"from":pin.inspect(),"to":{"x_nm":at.x_nm + 5_080_000,"y_nm":at.y_nm},"bends":[],"expected_revision":s.revision()}))
        .unwrap();
    let mut job = s.erc_live_job(live).unwrap();
    let (mut second, _) = finish(&mut job);
    let live = second.take_live().unwrap();
    assert_eq!((live.no_connect_runs().full, live.no_connect_runs().incremental), (1, 1));
    assert_eq!(serde_json::to_vec(second.report()).unwrap(), serde_json::to_vec(&run(s.project().unwrap(), s.revision())).unwrap());
    assert!(s.accept_erc(second));

    // Undo stays sheet-local -> still incremental and matches full run.
    s.apply("edit.undo", &json!({})).unwrap();
    let mut job = s.erc_live_job(live).unwrap();
    let (mut undone, _) = finish(&mut job);
    let live = undone.take_live().unwrap();
    assert_eq!((live.no_connect_runs().full, live.no_connect_runs().incremental), (1, 2));
    assert_eq!(serde_json::to_vec(undone.report()).unwrap(), serde_json::to_vec(&run(s.project().unwrap(), s.revision())).unwrap());

    // Add a global net label -> cross-sheet reach is not sheet-local -> falls back to full.
    s.apply(crate::net_labels::ADD, &json!({"name":"NET_A","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    let mut job = s.erc_live_job(live).unwrap();
    let (mut fallback, _) = finish(&mut job);
    let live = fallback.take_live().unwrap();
    assert_eq!((live.no_connect_runs().full, live.no_connect_runs().incremental), (2, 2));
    assert_eq!(serde_json::to_vec(fallback.report()).unwrap(), serde_json::to_vec(&run(s.project().unwrap(), s.revision())).unwrap());
    assert!(s.accept_erc(fallback));
}

/// Non-default ERC severities propagate through both local `Job::step` and browser-worker
/// transport (`execute_worker` / `worker_completed`), preserving `lone_global_label` findings
/// and error counts byte-for-byte with `erc::run_with`.
#[test]
fn job_and_worker_propagate_lone_global_label_severities() {
    let mut s = grid(2);
    let sheet = s.project().unwrap().sheet_target().id();
    s.apply(
        crate::net_labels::ADD,
        &json!({"sheet": sheet, "name": "SPARE", "style": "global", "x_nm": 0, "y_nm": 25_400_000, "expected_revision": s.revision()}),
    )
    .unwrap();
    for level in [super::super::Severity::Warning, super::super::Severity::Error] {
        let severities = Severities { lone_global_label: level };
        let expected = super::super::run_with(s.project().unwrap(), s.revision(), true, severities);
        let labels = expected.label_names().unwrap();
        assert_eq!(labels.findings.len(), 1);
        assert_eq!(labels.findings[0].rule, super::super::label_names::LONE_GLOBAL);
        assert_eq!(labels.total_errors, usize::from(level == super::super::Severity::Error));

        let mut local = s.erc_job_with(true, severities).unwrap();
        let (done, _) = finish(&mut local);
        assert_eq!(done.report().total_errors(), expected.total_errors());
        assert_eq!(serde_json::to_vec(done.report()).unwrap(), serde_json::to_vec(&expected).unwrap());

        let mut remote = s.erc_job_with(true, severities).unwrap();
        let payload = loop {
            if let Some(payload) = remote.worker_batch().unwrap() {
                break payload;
            }
        };
        let response = crate::erc::execute_worker(payload.strip_prefix("erc:").unwrap(), &mut |_| {}).unwrap();
        let done = remote.worker_completed(&response).unwrap();
        assert_eq!(done.report().total_errors(), expected.total_errors());
        assert_eq!(serde_json::to_vec(done.report()).unwrap(), serde_json::to_vec(&expected).unwrap());
    }
}
