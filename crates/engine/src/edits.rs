//! Notification of committed project changes for hosts that keep their own record of them,
//! such as a crash-recovery journal. Observers see the same commands from the GUI, the CLI
//! and MCP through shared session notification hooks, including [`crate::Session::apply`]
//! and prepared copper commits.

use std::sync::Arc;

use serde_json::Value;

use crate::Project;

/// The live host's process-local session number, not a credential or a caller-supplied label.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditSource {
    /// The in-app Assistant bridge.
    Assistant(u64),
    /// The opt-in live MCP connection.
    Mcp(u64),
}

/// Human-facing metadata for one undoable change. Not saved with the project.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryLabel {
    /// Title of the command that made the change.
    pub title: &'static str,
    /// Live source, if any. Local edits do not carry a session number.
    pub source: Option<EditSource>,
}

/// One command that changed the project, reported after the session has adopted its result.
#[derive(Clone, Debug)]
pub struct CommittedEdit {
    /// Catalog id of the command, such as `schematic.place_symbol` or `edit.undo`.
    pub command: String,
    /// The parameters the command was given, as received.
    pub params: Value,
    /// Session revision after the change. It is runtime-only and never repeats within a session.
    pub revision: u64,
    /// The project after the change, shared with the session without copying.
    pub project: Arc<Project>,
}

/// A host-owned change traversed by the same Undo and Redo commands as authored edits.
/// Its payload stays local to this running session and is omitted from project snapshots.
#[derive(Debug)]
pub struct LocalHistoryStep {
    /// The exact value the host recorded when it made the change.
    pub edit: Arc<dyn std::any::Any + Send + Sync>,
    /// Redo restores the new value. Undo restores the previous value.
    pub forward: bool,
}

/// Receives the session's history roots and committed edits, in order.
///
/// Calls are made on the thread that runs the command, while the session is borrowed, so an
/// implementation must return quickly and do any encoding or I/O elsewhere. It cannot refuse
/// or undo the change it is told about.
pub trait EditObserver: Send + Sync + std::fmt::Debug {
    /// A file or recovered snapshot replaced the history root; later edits build on `project`.
    fn opened(&self, project: Arc<Project>);

    /// A file open installed a new history root, even if its project ID matches the last one.
    /// By default it is recorded just like attachment or save metadata adoption.
    fn replaced(&self, project: Arc<Project>) {
        self.opened(project);
    }

    /// A command changed the project. No-op commands and queries are not reported.
    fn committed(&self, edit: CommittedEdit);
}

/// Receives opt-in command recording events without an owned journal payload. Like
/// [`EditObserver`], callbacks run on the publishing thread and must return quickly.
pub trait CommandRecordingObserver: Send + Sync + std::fmt::Debug {
    /// The base project at attachment, or a later opening or save metadata adoption.
    fn opened(&self, project: Arc<Project>);

    /// An authored command changed the project. Inspect borrowed inputs before retaining
    /// anything; `None` withholds source text for whole-file imports.
    fn committed(&self, command: &str, params: Option<&Value>, revision: u64);

    /// The seed for object identities `command` allocates while this recording is attached, or
    /// `None` to keep the system generator (the default). A recorder returns one only for the
    /// commands it can replay, so their new objects get the same IDs live and on replay; see
    /// [`recorded_id_scope`].
    fn id_seed(&self, _command: &str) -> Option<[u8; 32]> {
        None
    }
}

/// The identity stream for one recorded command: seeded by the recording's random seed, the
/// revision the command starts from and its command ID. The session installs it around a
/// top-level command while a recorder supplies a seed, and replay installs the same one around
/// each step, so an edit that allocates objects (a part inserted into a wire run, a wire split)
/// gets identical UUIDs in both. A failed or no-op attempt publishes nothing, and the next
/// attempt at the same revision restarts the same stream, as replay does.
pub fn recorded_id_scope(seed: &[u8; 32], revision: u64, command: &str) -> crate::id_entropy::SeededScope {
    crate::id_entropy::SeededScope::for_recording(&[b"command-recording", seed, &revision.to_le_bytes(), command.as_bytes()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PLACE_SYMBOL, Session};
    use serde_json::json;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct Log(Mutex<Vec<(String, u64)>>, Mutex<Vec<Value>>);

    impl EditObserver for Log {
        fn opened(&self, project: Arc<Project>) {
            self.0.lock().unwrap().push((format!("opened {}", project.name), 0));
        }

        /// Keep parameters as received, separately from the ordered root/command events.
        fn committed(&self, edit: CommittedEdit) {
            self.0.lock().unwrap().push((edit.command, edit.revision));
            self.1.lock().unwrap().push(edit.params);
        }
    }

    /// Recording must see the original selection buffer in either observer configuration.
    /// Recovery still owns an independent copy and redacts imported text.
    #[test]
    fn command_recording_borrows_committed_params() -> Result<(), crate::CommandError> {
        #[derive(Debug)]
        struct Probe {
            address: usize,
            calls: std::sync::atomic::AtomicUsize,
        }
        impl CommandRecordingObserver for Probe {
            fn opened(&self, _: Arc<Project>) {}

            fn committed(&self, command: &str, params: Option<&Value>, _: u64) {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if command == crate::kicad_import::IMPORT {
                    assert!(params.is_none());
                } else {
                    let tracks = params.and_then(|params| params["tracks"].as_array()).unwrap();
                    assert_eq!(tracks.len(), 32_768);
                    assert_eq!(tracks.as_ptr().addr(), self.address, "publish must borrow the prepared selection, not clone it");
                }
            }
        }
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Fixture"}))?;
        let tracks: Vec<_> = (1..=32_768).map(|id| json!(uuid::Uuid::from_u128(id))).collect();
        let address = tracks.as_ptr().addr();
        let params = Value::Object(serde_json::Map::from_iter([("tracks".into(), Value::Array(tracks))]));
        let probe = Arc::new(Probe { address, calls: 0.into() });
        session.observe_command_recording(Some(probe.clone()));
        session.report_committed(crate::MERGE_TRACKS, &params);
        session.report_committed(crate::MERGE_TRACKS, &params);

        let recovery = Arc::new(Log::default());
        session.observe_edits(Some(recovery.clone()));
        session.report_committed(crate::MERGE_TRACKS, &params);
        session.report_committed(crate::kicad_import::IMPORT, &json!({"text":"abc"}));
        assert_eq!(probe.calls.load(std::sync::atomic::Ordering::Relaxed), 4);
        let retained = recovery.1.lock().unwrap();
        assert_eq!(retained[0], params);
        assert_ne!(retained[0]["tracks"].as_array().unwrap().as_ptr().addr(), address);
        assert_eq!(retained[1]["text"], json!({"sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", "bytes":3}));
        Ok(())
    }

    /// Closing a project detaches command recording without disturbing the edit observer.
    #[test]
    fn closing_project_detaches_command_recording_observer() -> Result<(), crate::CommandError> {
        #[derive(Debug, Default)]
        struct Counter {
            opens: std::sync::atomic::AtomicUsize,
            commits: std::sync::atomic::AtomicUsize,
        }
        impl CommandRecordingObserver for Counter {
            fn opened(&self, _: Arc<Project>) {
                self.opens.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }

            fn committed(&self, _: &str, _: Option<&Value>, _: u64) {
                self.commits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"First"}))?;
        let recovery = Arc::new(Log::default());
        let recording = Arc::new(Counter::default());
        session.observe_edits(Some(recovery.clone()));
        session.observe_command_recording(Some(recording.clone()));
        assert_eq!(recording.opens.load(std::sync::atomic::Ordering::Relaxed), 1);

        session.close_project();
        session.apply("project.new", &json!({"name":"Second"}))?;
        session.apply("project.rename", &json!({"name":"Second Renamed"}))?;

        assert_eq!(recording.opens.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(recording.commits.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(recovery.0.lock().unwrap().iter().any(|(command, _)| command == "project.rename"));
        Ok(())
    }

    /// A detached replay preserves the revision used for validation, while excluding prior undo
    /// history and refusing invalid base revisions.
    #[test]
    fn replay_starts_at_the_captured_revision_without_earlier_history() {
        let mut live = Session::default();
        live.apply("project.new", &json!({"name":"Fixture"})).unwrap();
        live.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":live.revision()})).unwrap();
        live.apply("project.rename", &json!({"name":"Base"})).unwrap();
        let base = live.snapshot().unwrap();
        let symbol = base.symbols()[0].id();
        let revision = live.revision();
        assert!(Session::for_replay(base.clone(), 1).unwrap_err().to_string().contains("base revision"));
        assert!(Session::for_replay(base.clone(), u64::MAX).unwrap_err().to_string().contains("base revision"));
        let mut detached = Session::for_replay(base, revision).unwrap();
        assert_eq!(detached.revision(), revision);
        assert!(!detached.available("edit.undo"));
        let params = json!({"symbol":symbol,"x_nm":2_540_000,"y_nm":0,"expected_revision":revision});
        assert_eq!(detached.apply(crate::MOVE_SYMBOL, &params).unwrap(), live.apply(crate::MOVE_SYMBOL, &params).unwrap());
        assert_eq!(
            crate::persistence::encode_documents(detached.snapshot().unwrap()).unwrap(),
            crate::persistence::encode_documents(live.snapshot().unwrap()).unwrap()
        );
    }

    /// While a recorder seeds a command, the objects it creates take their IDs from
    /// [`recorded_id_scope`]: a live `execute` that inserts a part into a wire run and a detached
    /// `apply` inside the same scope allocate the same wire UUID, while another seed or no
    /// recorder draws different IDs, and no seeded stream outlives the command.
    #[test]
    fn recorded_commands_allocate_the_ids_replay_allocates() {
        #[derive(Debug)]
        struct Seeded([u8; 32]);
        impl CommandRecordingObserver for Seeded {
            fn opened(&self, _: Arc<Project>) {}

            fn committed(&self, _: &str, _: Option<&Value>, _: u64) {}

            fn id_seed(&self, command: &str) -> Option<[u8; 32]> {
                (command == crate::MOVE_SYMBOL).then_some(self.0)
            }
        }
        const GRID: i64 = 1_270_000;
        let mut base = Session::default();
        base.apply("project.new", &json!({"name":"Fixture"})).unwrap();
        let wire = json!({"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":30 * GRID,"y_nm":0},"bends":[],"expected_revision":base.revision()});
        base.apply(crate::DRAW_WIRE, &wire).unwrap();
        base.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":15 * GRID,"y_nm":20 * GRID,"expected_revision":base.revision()})).unwrap();
        let snapshot = base.snapshot().unwrap();
        let revision = base.revision();
        let params = json!({"symbol":snapshot.symbols()[0].id(),"x_nm":15 * GRID,"y_nm":0,"expected_revision":revision});
        let documents = |session: &Session| {
            assert_eq!(session.project().unwrap().wires().len(), 2, "the move must split the wire run");
            assert!(!crate::id_entropy::is_seeded());
            crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap()
        };
        let run = |seed: Option<[u8; 32]>, inspect: bool| {
            let mut session = Session::for_replay(snapshot.clone(), revision).unwrap();
            if let Some(seed) = seed {
                session.observe_command_recording(Some(Arc::new(Seeded(seed))));
            }
            if inspect {
                session.execute(crate::MOVE_SYMBOL, &params).unwrap();
            } else {
                session.execute_without_inspection(crate::MOVE_SYMBOL, &params).unwrap();
            }
            documents(&session)
        };
        let live = |seed| run(seed, true);
        let mut replay = Session::for_replay(snapshot.clone(), revision).unwrap();
        {
            let _ids = recorded_id_scope(&[7; 32], revision, crate::MOVE_SYMBOL);
            replay.apply(crate::MOVE_SYMBOL, &params).unwrap();
        }
        let replayed = documents(&replay);
        assert_eq!(live(Some([7; 32])), replayed);
        assert_eq!(run(Some([7; 32]), false), replayed);
        assert_ne!(live(Some([8; 32])), replayed);
        assert_ne!(live(None), live(None));
        {
            let _outer = crate::id_entropy::SeededScope::new(&[b"unrelated-outer"]);
            let mut session = Session::for_replay(snapshot, revision).unwrap();
            session.observe_command_recording(Some(Arc::new(Seeded([7; 32]))));
            session.apply(crate::MOVE_SYMBOL, &params).unwrap();
            assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), replayed);
            assert!(crate::id_entropy::is_seeded());
        }
        assert!(!crate::id_entropy::is_seeded());
    }

    /// Remote Undo/Redo moves the original metadata; reopening clears it and a no-op cannot tag
    /// the previous entry. Snapshot contents do not depend on who made the edit.
    #[test]
    fn history_attribution_stays_on_the_original_transition() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Fixture"})).unwrap();
        let before = session.revision();
        session.apply("project.rename", &json!({"name":"First edit"})).unwrap();
        session.attribute_edit(before, EditSource::Assistant(7));
        let first = HistoryLabel { title: "Rename Project", source: Some(EditSource::Assistant(7)) };
        assert_eq!(session.undo_labels().next(), Some(first));
        for command in ["edit.undo", "edit.redo"] {
            let before = session.revision();
            session.apply(command, &Value::Null).unwrap();
            session.attribute_edit(before, EditSource::Mcp(8));
        }
        assert_eq!(session.undo_labels().next(), Some(first));
        let before = session.revision();
        session.apply("project.rename", &json!({"name":"First edit"})).unwrap();
        session.attribute_edit(before, EditSource::Mcp(8));
        assert_eq!(session.undo_labels().next(), Some(first));
        session.open_snapshot(session.snapshot().unwrap());
        assert_eq!(session.undo_labels().count(), 0);
    }

    /// Host-local history interleaves with an authored transition without owning its label or revision.
    #[test]
    fn local_steps_do_not_take_authored_history_attribution() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Fixture"})).unwrap();
        let before = session.revision();
        session.apply("project.rename", &json!({"name":"Edited"})).unwrap();
        let authored_revision = session.revision();
        session.record_local_edit(42_u64);
        assert_eq!(session.revision(), authored_revision);
        session.attribute_edit(before, EditSource::Assistant(7));
        let authored = HistoryLabel { title: "Rename Project", source: Some(EditSource::Assistant(7)) };
        let local = HistoryLabel { title: "Local preference", source: None };
        assert_eq!(session.undo_labels().take(2).collect::<Vec<_>>(), [local, authored]);

        for command in ["edit.undo", "edit.redo"] {
            session.apply(command, &Value::Null).unwrap();
            session.attribute_edit(authored_revision, EditSource::Mcp(8));
            assert_eq!(session.revision(), authored_revision);
            assert_eq!(session.take_local_history_step().unwrap().edit.downcast_ref::<u64>(), Some(&42));
        }
        assert_eq!(session.undo_labels().take(2).collect::<Vec<_>>(), [local, authored]);
    }

    /// Settings require an edit session, and recovery only sees effective changes.
    #[test]
    fn simulation_setup_changes_are_authorized_and_observed() {
        use crate::{
            CommandError, SessionScope, persistence,
            simulation_setup::{Configuration, SET_SETUP},
        };

        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let snapshot = session.snapshot().unwrap();
        let sheet = snapshot.sheet_target();
        let configuration = Configuration { playback_speed: 2.0, ..Configuration::default() };

        let mut read_only = Session::with_scope(SessionScope::ReadOnly);
        read_only.open_snapshot(snapshot);
        let revision = read_only.revision();
        let params = |revision, configuration: &Configuration| json!({"sheet":sheet.id(),"expected_revision":revision,"configuration":configuration});
        let error = read_only.apply(SET_SETUP, &params(revision, &configuration)).unwrap_err();
        assert!(matches!(error, CommandError::OutOfScope { .. }));
        assert_eq!(read_only.revision(), revision);
        assert!(read_only.project().unwrap().simulation_setup().is_none());

        let log = Arc::new(Log::default());
        session.observe_edits(Some(log.clone()));
        let same = session.revision();
        let invalid = Configuration { playback_speed: 0.0, ..Configuration::default() };
        assert!(session.apply(SET_SETUP, &params(same, &invalid)).is_err());
        let committed = session.apply(SET_SETUP, &params(same, &configuration)).unwrap();
        assert!(matches!(session.apply(SET_SETUP, &params(same, &configuration)), Err(CommandError::StaleRevision { .. })));
        assert_eq!(session.apply(SET_SETUP, &params(committed, &configuration)).unwrap(), committed);
        assert_eq!(log.1.lock().unwrap().as_slice(), &[params(same, &configuration)]);
        assert!(log.0.lock().unwrap().iter().any(|(command, revision)| command == SET_SETUP && *revision == committed));
        assert!(persistence::encode(session.snapshot().unwrap()).unwrap_err().contains("Simulation setups"));
    }

    /// A client can change playback from inspection without resetting analysis or probes.
    #[test]
    fn simulation_setup_inspection_supports_read_modify_write() {
        use crate::simulation_setup::SET_SETUP;

        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        session.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":session.revision()})).unwrap();
        let snapshot = session.snapshot().unwrap();
        let first = snapshot.sheet_target().id().to_string();
        let second = snapshot.sheets().nth(1).unwrap().target.id().to_string();
        let before = json!({"setup":{"stop_ms":50}, "probes":[{"anchor":{"Point":{"x_nm":0,"y_nm":0}},"reading":{"Expression":"V(out)"}}]});
        session.apply(SET_SETUP, &json!({"sheet":second, "expected_revision":session.revision(), "configuration":before})).unwrap();

        let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
        reader.open_snapshot(session.snapshot().unwrap());
        let state = reader.inspect_with(Default::default(), false);
        let setups = &state["project"]["simulation_setups"];
        assert!(setups.get(&first).is_none());
        let mut configuration = setups[&second].clone();
        assert_eq!(configuration["setup"]["stop_ms"], 50.0);
        assert_eq!(configuration["probes"], before["probes"]);
        configuration["playback_speed"] = json!(2.0);
        let revision = session.inspect()["revision"].clone();
        session.apply(SET_SETUP, &json!({"sheet":second, "expected_revision":revision, "configuration":configuration})).unwrap();
        assert_eq!(session.inspect()["project"]["simulation_setups"][&second], configuration);
    }

    /// Committed edits, undo and opens are reported in order with the revision they produced;
    /// refused commands, no-ops and queries are not, and detaching stops the reports.
    #[test]
    fn only_committed_changes_are_reported() {
        let log = Arc::new(Log::default());
        let mut session = Session::default();
        session.observe_edits(Some(log.clone()));
        session.apply("project.new", &json!({"name":"Observed"})).unwrap();
        let created = session.revision();
        let stale = json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":created + 100});
        let refused = session.apply(PLACE_SYMBOL, &stale).unwrap_err();
        assert!(matches!(&refused, crate::CommandError::StaleRevision { current } if *current == created), "{refused}");
        assert!(refused.to_string().starts_with("project changed"), "{refused}");
        session.apply("project.rename", &json!({"name":"Observed"})).unwrap();
        session.execute(crate::no_connect::CHECK, &json!({})).unwrap();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":created})).unwrap();
        let placed = session.revision();
        session.apply("edit.undo", &json!({})).unwrap();
        let undone = session.revision();
        let snapshot = session.snapshot().unwrap();
        session.open_snapshot(snapshot);
        session.observe_edits(None);
        session.apply("edit.redo", &json!({})).ok();
        session.apply("project.rename", &json!({"name":"Unobserved"})).unwrap();
        let log = log.0.lock().unwrap().clone();
        assert_eq!(
            log,
            [
                ("project.new".to_owned(), created),
                (PLACE_SYMBOL.to_owned(), placed),
                ("edit.undo".to_owned(), undone),
                ("opened Observed".to_owned(), 0),
            ]
        );
    }

    /// Local history shares ordering with project edits and leaves recovery and file state alone.
    #[test]
    fn local_history_leaves_authored_state_and_recovery_untouched() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Observed"})).unwrap();
        let snapshot = session.snapshot().unwrap();
        session.open_snapshot(snapshot.clone());
        let log = Arc::new(Log::default());
        session.observe_edits(Some(log.clone()));
        let revision = session.revision();
        assert!(!session.available("edit.undo"));
        session.record_local_edit(42_u64);
        for (command, forward) in [("edit.undo", false), ("edit.redo", true)] {
            assert!(session.available(command));
            assert_eq!(session.apply(command, &Value::Null).unwrap(), revision);
            let step = session.take_local_history_step().unwrap();
            assert_eq!(step.edit.downcast_ref::<u64>(), Some(&42));
            assert_eq!(step.forward, forward);
            assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        }
        assert_eq!(*log.0.lock().unwrap(), [("opened Observed".to_owned(), 0)]);
        session.open_snapshot(snapshot);
        assert!(!session.available("edit.undo"));
        assert!(!session.available("edit.redo"));
        assert!(session.take_local_history_step().is_none());
    }

    /// A prepared copper edit is reported as its command with its parameters once committed, and
    /// save metadata adopted into the live project is reported as a new root.
    #[test]
    fn copper_commits_and_adopted_saves_are_reported() {
        use crate::board::track::{
            ADD_TRACKS,
            tests::{copper_layers, routed_fixture, view},
        };
        let mut session = routed_fixture();
        let log = Arc::new(Log::default());
        session.observe_edits(Some(log.clone()));
        let params = json!({"board":view(&session).target.board,"layer":copper_layers(&session)[0],"width_nm":250_000,
            "points":[{"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":-10_000_000,"y_nm":-20_000_000}],"expected_revision":session.revision()});
        let mut job = session.prepare_copper_edit(ADD_TRACKS, &params).unwrap();
        while !job.step(1024) {}
        let revision = session.commit_copper_edit(job.take_result().unwrap().unwrap()).unwrap();
        let original = session.snapshot().unwrap();
        let saved = Arc::new(Project { name: "Saved".to_owned(), ..Project::clone(&original) });
        assert!(session.adopt_saved_metadata(&original, &saved));
        assert!(!session.adopt_saved_metadata(&original, &saved));
        assert_eq!(*log.1.lock().unwrap(), [params]);
        let log = log.0.lock().unwrap().clone();
        let name = original.name.clone();
        assert_eq!(log, [(format!("opened {name}"), 0), (ADD_TRACKS.to_owned(), revision), ("opened Saved".to_owned(), 0)]);
    }

    /// Attaching to a session with an open project reports that project first.
    #[test]
    fn attaching_reports_the_open_project() {
        let log = Arc::new(Log::default());
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Open"})).unwrap();
        session.observe_edits(Some(log.clone()));
        assert_eq!(*log.0.lock().unwrap(), [("opened Open".to_owned(), 0)]);
    }

    /// Synchronous copper dispatch reports each publication once; no-ops and rejections are
    /// silent, while direct prepared commits retain their own single notification.
    #[test]
    fn synchronous_copper_and_direct_prepared_edits_report_once() {
        use crate::board::track::tests::{routed_fixture, view};
        let mut session = routed_fixture();
        let log = Arc::new(Log::default());
        session.observe_edits(Some(log.clone()));
        let add = json!({"at":{"x_nm":-20_000_000,"y_nm":-20_000_000},"expected_revision":session.revision()});
        let added = session.apply(crate::ADD_VIA, &add).unwrap();
        let id = view(&session).vias()[0].id;
        let registry = session.project().unwrap().inspect_net_registry().unwrap();
        let set = json!({"vias":[id],"target":{"kind":"derived","anchor":registry["nets"][0]["anchor"]},"expected_revision":session.revision()});
        let assigned = session.apply(crate::SET_VIA_NET, &set).unwrap();
        let expected = vec![
            (format!("opened {}", session.project().unwrap().name), 0),
            (crate::ADD_VIA.to_owned(), added),
            (crate::SET_VIA_NET.to_owned(), assigned),
        ];
        assert_eq!(*log.0.lock().unwrap(), expected);
        assert_eq!(*log.1.lock().unwrap(), [add, set.clone()]);
        let mut noop = set;
        noop["expected_revision"] = json!(session.revision());
        assert_eq!(session.apply(crate::SET_VIA_NET, &noop).unwrap(), assigned);
        assert!(session.apply(crate::SET_VIA_NET, &json!({"vias":[],"automatic":true,"expected_revision":assigned})).is_err());
        assert_eq!(*log.0.lock().unwrap(), expected);
        let automatic = json!({"vias":[id],"automatic":true,"expected_revision":assigned});
        let mut job = session.prepare_copper_edit(crate::SET_VIA_NET, &automatic).unwrap();
        while !job.step(1024) {}
        let cleared = session.commit_copper_edit(job.take_result().unwrap().unwrap()).unwrap();
        assert_eq!(log.0.lock().unwrap().last(), Some(&(crate::SET_VIA_NET.to_owned(), cleared)));
        assert_eq!(log.0.lock().unwrap().len(), expected.len() + 1);
        let mut noop = automatic;
        noop["expected_revision"] = json!(cleared);
        let mut job = session.prepare_copper_edit(crate::SET_VIA_NET, &noop).unwrap();
        while !job.step(1024) {}
        assert_eq!(session.commit_copper_edit(job.take_result().unwrap().unwrap()).unwrap(), cleared);
        assert_eq!(log.0.lock().unwrap().len(), expected.len() + 1);
    }
}
