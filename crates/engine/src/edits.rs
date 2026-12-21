//! Notification of committed project changes for hosts that keep their own record of them,
//! such as a crash-recovery journal. Observers see the same commands from the GUI, the CLI
//! and MCP through shared session notification hooks, including [`crate::Session::apply`]
//! and prepared copper commits.

use std::sync::Arc;

use serde_json::Value;

use crate::Project;

/// One command that changed the project, reported after the session has adopted its result.
#[derive(Clone, Debug)]
pub struct CommittedEdit {
    /// Catalog ID such as `edit.undo`, or an engine-only operation label such as
    /// `pcb.apply_routing_proposal`. Look up the value with [`crate::command`]: `Some`
    /// identifies a catalog command; `None` identifies an engine-only notification.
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

    /// UUID requests reach the observer unchanged through apply, execute and schematic cut;
    /// copying and stale requests leave both the project snapshot and event list untouched.
    #[test]
    fn uuid_requests_keep_their_received_parameters() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Observed UUIDs"})).unwrap();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let symbol = session.inspect()["project"]["schematic"]["symbols"][0]["uuid"].clone();
        let log = Arc::new(Log::default());
        session.observe_edits(Some(log.clone()));
        let mut expected = Vec::new();
        for (execute, x_nm) in [(false, 1_000_000), (true, 2_000_000)] {
            let params = json!({"symbol":symbol,"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()});
            if execute {
                session.execute(crate::MOVE_SYMBOL, &params).unwrap();
            } else {
                session.apply(crate::MOVE_SYMBOL, &params).unwrap();
            }
            expected.push(params);
            assert_eq!(*log.1.lock().unwrap(), expected);
        }
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let stale = json!({"symbol":symbol,"x_nm":3_000_000,"y_nm":0,"expected_revision":revision - 1});
        let refused = session.execute(crate::MOVE_SYMBOL, &stale).unwrap_err();
        assert!(matches!(&refused, crate::CommandError::StaleRevision { current } if *current == revision), "{refused}");
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(*log.1.lock().unwrap(), expected);
        let cut = json!({"items":{"symbols":[symbol],"wires":[]},"expected_revision":session.revision()});
        session.execute(crate::clipboard::COPY, &cut).unwrap();
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(*log.1.lock().unwrap(), expected);
        session.execute(crate::clipboard::CUT, &cut).unwrap();
        expected.push(cut);
        assert_eq!(*log.1.lock().unwrap(), expected);
        assert_eq!(log.0.lock().unwrap().len(), expected.len() + 1);
        assert_eq!(log.0.lock().unwrap().last().unwrap().0, crate::clipboard::CUT);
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

    /// Executing `comment.add` and `decoupling.edit` with permanent UUIDs reports the
    /// caller's original UUID parameters to the edit observer.
    #[test]
    fn decoupling_and_comment_uuid_requests_keep_their_received_parameters() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Observed Execute UUIDs"})).unwrap();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        session.apply(PLACE_SYMBOL, &json!({"definition":"capacitor","x_nm":10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let project = session.snapshot().unwrap();
        let symbol_uuid = project.object_uuid(crate::identity::Kind::Symbol, project.symbols()[0].ordinal).unwrap().to_string();
        let part_uuid = project.object_uuid(crate::identity::Kind::PartInstance, project.symbols()[0].component).unwrap().to_string();
        let cap_uuid = project.object_uuid(crate::identity::Kind::PartInstance, project.symbols()[1].component).unwrap().to_string();
        let log = Arc::new(Log::default());
        session.observe_edits(Some(log.clone()));

        let comment_params = json!({
            "object": {"symbol": symbol_uuid},
            "text": "Verify value",
            "author": "Ada",
            "expected_revision": session.revision(),
        });
        session.execute(crate::review_comments::ADD, &comment_params).unwrap();

        let decoupling_params = json!({
            "ties": [{"capacitor": cap_uuid, "part": part_uuid, "pins": ["1"]}],
            "expected_revision": session.revision(),
        });
        session.execute(crate::decoupling::EDIT, &decoupling_params).unwrap();

        assert_eq!(*log.1.lock().unwrap(), [comment_params, decoupling_params]);
    }

    /// `schematic.place_fields`, `schematic.label_pins`, and `schematic.route_wire` report the
    /// caller's exact original UUID request JSON to the edit observer through both `execute` and
    /// `apply`, while keeping dry runs silent.
    #[test]
    fn specialized_schematic_uuid_requests_keep_their_received_parameters() {
        let setup_place_fields = || {
            let mut s = Session::default();
            s.apply("project.new", &json!({"name":"Observed Place Fields"})).unwrap();
            let grid = crate::schematic::GRID_NM;
            for i in 0..4 {
                let place = json!({"definition":"capacitor","x_nm":i * 4 * grid,"y_nm":0,"rotation":90,"expected_revision":s.revision()});
                s.apply(PLACE_SYMBOL, &place).unwrap();
                let id = s.project().unwrap().symbols().last().unwrap().id();
                s.apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":id,"value":"100nF","expected_revision":s.revision()})).unwrap();
            }
            let project = s.snapshot().unwrap();
            let uuids: Vec<String> = project
                .symbols()
                .iter()
                .map(|sym| project.object_uuid(crate::identity::Kind::Symbol, sym.ordinal).unwrap().to_string())
                .collect();
            (s, json!({"symbols": uuids}))
        };

        let setup_label_pins = || {
            let mut s = Session::default();
            s.apply("project.new", &json!({"name":"Observed Label Pins"})).unwrap();
            s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
            let project = s.snapshot().unwrap();
            let sym_uuid = project.object_uuid(crate::identity::Kind::Symbol, project.symbols()[0].ordinal).unwrap().to_string();
            (s, json!({"symbol": sym_uuid, "style": "local", "pins": [{"pin": "1", "name": "SIG1"}, {"pin": "2", "name": "SIG2"}]}))
        };

        let setup_route_wire = || {
            let grid = crate::schematic::GRID_NM;
            let mut s = Session::default();
            s.apply("project.new", &json!({"name":"Observed Route Wire"})).unwrap();
            s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"rotation":0,"expected_revision":s.revision()})).unwrap();
            s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":20 * grid,"y_nm":0,"rotation":0,"expected_revision":s.revision()})).unwrap();
            s.apply(PLACE_SYMBOL, &json!({"definition":"capacitor","x_nm":10 * grid,"y_nm":0,"rotation":90,"expected_revision":s.revision()})).unwrap();
            let project = s.snapshot().unwrap();
            let left = &project.symbols()[0];
            let right = &project.symbols()[1];
            let left_uuid = project.object_uuid(crate::identity::Kind::Symbol, left.ordinal).unwrap().to_string();
            let right_uuid = project.object_uuid(crate::identity::Kind::Symbol, right.ordinal).unwrap().to_string();
            let from_term = left.terminals()[1].number().to_owned();
            let to_term = right.terminals()[0].number().to_owned();
            (s, json!({"from": {"symbol": left_uuid, "terminal": from_term}, "to": {"symbol": right_uuid, "terminal": to_term}}))
        };

        let cases: Vec<(&str, Box<dyn Fn() -> (Session, Value)>)> = vec![
            (crate::schematic::place_fields::PLACE_FIELDS, Box::new(setup_place_fields)),
            (crate::schematic::label_pins::LABEL_PINS, Box::new(setup_label_pins)),
            (crate::wire::route::ROUTE_WIRE, Box::new(setup_route_wire)),
        ];

        for (command, build) in cases {
            for via_execute in [true, false] {
                let (mut session, base_params) = build();
                let log = Arc::new(Log::default());
                session.observe_edits(Some(log.clone()));
                log.0.lock().unwrap().clear();
                let rev = session.revision();

                let mut dry = base_params.clone();
                dry["dry_run"] = json!(true);
                dry["expected_revision"] = json!(rev);
                if via_execute {
                    session.execute(command, &dry).unwrap();
                } else {
                    session.apply(command, &dry).unwrap();
                }
                assert_eq!(session.revision(), rev, "{command} dry_run must not advance revision");
                assert!(log.0.lock().unwrap().is_empty(), "{command} dry_run must not notify observer");
                assert!(log.1.lock().unwrap().is_empty(), "{command} dry_run must not record params");

                let mut request = base_params.clone();
                request["expected_revision"] = json!(rev);
                let after = if via_execute {
                    session.execute(command, &request).unwrap();
                    session.revision()
                } else {
                    session.apply(command, &request).unwrap()
                };
                assert!(after > rev, "{command} effective edit must advance revision");
                assert_eq!(*log.0.lock().unwrap(), [(command.to_owned(), after)], "{command} via_execute={via_execute}");
                assert_eq!(*log.1.lock().unwrap(), [request], "{command} via_execute={via_execute}");
            }
        }
    }
}
