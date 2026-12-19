//! Desktop controls for opt-in command capture and off-thread export.

use std::{
    sync::{
        Arc, Weak,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

use egui::{Context, Ui};
use pcbcraft_chrome::menu::{MenuIcon, MenuItem};
use pcbcraft_engine::Session;
use pcbcraft_storage::command_recording::{Capture, Recording};

type SaveJob = (Weak<Recording>, Receiver<Result<bool, String>>);

#[derive(Debug, Default)]
pub(super) struct Recorder {
    capture: Option<Arc<Capture>>,
    pending: Option<Arc<Recording>>,
    job: Option<SaveJob>,
}

impl Recorder {
    /// Attach to a current project only; unsupported edits are reported when capture stops.
    pub(super) fn start(&mut self, session: &mut Session) {
        if self.capture.is_none() && self.pending.is_none() && session.project().is_some() {
            let capture = Arc::new(Capture::new(session.revision()));
            session.observe_command_recording(Some(capture.clone()));
            self.capture = Some(capture);
        }
    }

    /// Detach capture immediately. An invalid or empty recording returns a diagnostic; a
    /// complete capture remains available until a successful save or deliberate discard.
    pub(super) fn stop(&mut self, session: &mut Session) -> Result<(), String> {
        let Some(capture) = self.capture.take() else { return Ok(()) };
        session.observe_command_recording(None);
        let snapshot = session.snapshot().ok_or("The recorded project is no longer open.")?;
        self.pending = Some(Arc::new(capture.finish(snapshot, session.revision())?));
        Ok(())
    }

    /// Present one picker at a time. Validation and file I/O run on a worker; failures and
    /// canceled choices keep the finished capture for another destination.
    fn save(&mut self, ctx: &Context) -> Result<(), String> {
        let Some(recording) = self.pending.clone().filter(|_| self.job.is_none()) else { return Ok(()) };
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        let saving = Arc::downgrade(&recording);
        thread::Builder::new()
            .name("pcbcraft-command-recording".into())
            .spawn(move || {
                let choice = rfd::FileDialog::new()
                    .set_title("Save command recording")
                    .set_file_name("commands.json")
                    .add_filter("JSON", &["json"])
                    .save_file();
                let result = choice.map(|path| recording.save(&path)).transpose().map(|saved| saved.is_some());
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|error| error.to_string())?;
        self.job = Some((saving, receive));
        Ok(())
    }

    /// Adopt one save result without blocking the editor. Only successful publication drops
    /// the matching pending recording.
    pub(super) fn poll(&mut self) -> Option<Result<(), String>> {
        let result = match self.job.as_ref()?.1.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("The command recording save stopped unexpectedly.".into()),
        };
        let (saving, _) = self.job.take()?;
        match result {
            Ok(true) => {
                if saving.upgrade().is_some_and(|saved| self.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &saved))) {
                    self.pending = None;
                }
                Some(Ok(()))
            }
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        }
    }

    /// Detach any active capture and drop any unsaved stopped recording when the open project
    /// closes, releasing its snapshots so the next project starts fresh.
    pub(super) fn clear_for_closed_project(&mut self, session: &mut Session) {
        self.capture = None;
        self.pending = None;
        session.observe_command_recording(None);
    }

    /// Start, stop, save or discard an explicit capture through the shared File menu.
    pub(super) fn menu(&mut self, session: &mut Session, ui: &mut Ui) -> Option<String> {
        if self.capture.is_some() {
            if MenuItem::new("Stop Command Recording").show(ui) {
                return self.stop(session).err();
            }
        } else if self.pending.is_some() {
            if MenuItem::new("Save Command Recording…").icon(MenuIcon::Save).enabled(self.job.is_none()).show(ui) {
                return self.save(ui.ctx()).err();
            }
            if MenuItem::new("Discard Command Recording").enabled(self.job.is_none()).show(ui) {
                self.pending = None;
            }
        } else if MenuItem::new("Start Command Recording").enabled(session.project().is_some()).show(ui) {
            self.start(session);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::Recorder;
    use crate::tests::{canvas_center, harness, resistor_at_origin};
    use egui_kittest::kittest::{NodeT, Queryable};
    use pcbcraft_engine::{
        MAX_PROJECT_NAME_CHARS, Session,
        persistence::{encode_documents, encode_packed},
    };
    use pcbcraft_storage::{command_recording::Recording, recovery};
    use std::{
        path::{Path, PathBuf},
        sync::{Arc, mpsc},
        time::{Duration, Instant},
    };

    fn press(h: &mut egui_kittest::Harness<'_, crate::PcbApp>, label: &str) {
        h.get_by_label(label).click();
        h.run_steps(3);
    }

    fn choose_file(h: &mut egui_kittest::Harness<'_, crate::PcbApp>, item: &str) {
        press(h, "File");
        press(h, item);
    }

    fn finish_file(h: &mut egui_kittest::Harness<'_, crate::PcbApp>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while h.state().files.busy() && Instant::now() < deadline {
            h.run_steps(1);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!h.state().files.busy(), "file worker did not complete");
        h.run();
    }

    fn rename_via_dialog(h: &mut egui_kittest::Harness<'_, crate::PcbApp>, name: &str) {
        let revision = h.state().session.revision();
        choose_file(h, "Rename Project…");
        if let crate::Dialog::Name { text, .. } = &mut h.state_mut().dialog {
            *text = name.to_owned();
        } else {
            panic!("expected Rename Project dialog");
        }
        h.run_steps(2);
        press(h, "OK");
        assert_eq!(h.state().session.revision(), revision + 1);
        assert!(matches!(h.state().dialog, crate::Dialog::None));
    }

    fn rename(h: &mut egui_kittest::Harness<'_, crate::PcbApp>, name: &str) {
        let revision = h.state().session.revision();
        h.state_mut().run("project.rename", &serde_json::json!({"name": name}));
        assert_eq!(h.state().session.revision(), revision + 1);
    }

    /// Flush pending edits and prove recovery came from the unchanged snapshot plus its journal.
    fn check_journal(app: &crate::PcbApp, entry: &(PathBuf, String), snapshot: &[u8], edits: usize) -> Result<(), Box<dyn std::error::Error>> {
        app.sync_recovery()?;
        assert_eq!(app.recovery_entry().as_ref(), Some(entry));
        let (dir, id) = entry;
        assert_eq!(std::fs::read(dir.join(format!("{id}.pc")))?, snapshot, "a snapshot refresh must not hide a missed journal edit");
        let recovered = recovery::recover(dir, id)?;
        assert_eq!(recovered.stop, None);
        assert_eq!(recovered.commands, vec!["project.rename"; edits]);
        assert_eq!(recovered.documents, encode_documents(app.session.snapshot().unwrap())?);
        Ok(())
    }

    /// Apply the editor preference and drive the recovery lifecycle without waiting for its timer.
    fn set_recovery(h: &mut egui_kittest::Harness<'_, crate::PcbApp>, minutes: u64) -> Result<(), String> {
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.run_window_command(&ctx, "app.set_preferences", &serde_json::json!({"autosave_minutes": minutes}))?;
        app.native_project_tick(&ctx, Duration::from_secs(1));
        Ok(())
    }

    /// Export only the captured steps and compare headless replay with the full live archive.
    fn assert_replay(app: &crate::PcbApp, dir: &Path, base: &[u8], steps: usize) -> Result<(), Box<dyn std::error::Error>> {
        let source = dir.join("base.pc");
        let script = dir.join("commands.json");
        let output = dir.join("replayed.pc");
        std::fs::write(&source, base)?;
        app.command_recording.pending.as_ref().unwrap().save(&script)?;
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&script)?)?;
        assert_eq!(saved["steps"].as_array().unwrap().len(), steps);
        pcbcraft_storage::command_recording::replay_file(&source, &script, &output)?;
        let live = encode_packed(app.session.snapshot().unwrap())?;
        assert_ne!(base, live);
        assert_eq!(std::fs::read(&output)?, live);
        assert_eq!(std::fs::read(&source)?, base);
        Ok(())
    }

    /// Drive ten real editor shortcuts, export the capture, and use the headless storage path
    /// to produce the same native archive from the original unmodified fixture.
    #[test]
    fn ten_gui_edits_replay_to_the_same_archive() -> Result<(), Box<dyn std::error::Error>> {
        let mut h = harness();
        resistor_at_origin(&mut h);
        let dir = tempfile::tempdir()?;
        let base = encode_packed(h.state().session.snapshot().unwrap())?;
        let before = h.state().session.revision();
        let app = h.state_mut();
        app.command_recording.start(&mut app.session);
        let point = canvas_center(&h);
        h.hover_at(point);
        h.run();
        for _ in 0..10 {
            h.key_press(egui::Key::R);
            h.run();
        }
        assert_eq!(h.state().session.revision(), before + 10);
        assert_eq!(h.state().session.project().unwrap().symbols()[0].turns(), 2);
        let app = h.state_mut();
        app.command_recording.stop(&mut app.session)?;
        assert_replay(app, dir.path(), &base, 10)
    }

    /// Holding an arrow key on a selected footprint reference text during recording must keep
    /// live Undo/Redo aligned with headless replay, while non-recording bursts still coalesce.
    #[test]
    fn held_arrow_reference_nudge_undo_redo_replays_to_same_archive() -> Result<(), Box<dyn std::error::Error>> {
        use pcbcraft_engine::{PLACE_FOOTPRINT, PLACE_SYMBOL, schematic::Point};
        use serde_json::{Value, json};

        let mut h = harness();
        h.set_size(egui::vec2(1400., 900.));
        h.state_mut().run("project.new", &json!({"name": "Nudge Fixture", "create_board": true}));
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": revision}));
        let symbol = h.state().session.project().unwrap().symbols()[0].id();
        let revision = h.state().session.revision();
        let footprint = json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":0,"y_nm":0,"expected_revision":revision});
        h.state_mut().run(PLACE_FOOTPRINT, &footprint);
        assert_eq!(h.state().message, None);
        h.run();
        press(&mut h, "Choose workspace");
        press(&mut h, "PCB Layout");

        let footprint_id = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id.clone();
        let offset_of = |h: &egui_kittest::Harness<'_, crate::PcbApp>| {
            h.state().session.project().unwrap().boards().next().unwrap().footprint(&footprint_id).unwrap().reference_offset
        };
        let app = h.state_mut();
        app.views.select_board_reference(footprint_id.clone(), &app.session, app.preferences.selection_follow);
        let center = h.get_by_label("PCB canvas").rect().center();
        h.hover_at(center);
        h.run();

        let dir = tempfile::tempdir()?;
        let base = encode_packed(h.state().session.snapshot().unwrap())?;
        let initial = offset_of(&h);
        let step = h.state().views.active.camera.snap_nm();
        let before = h.state().session.revision();

        let app = h.state_mut();
        app.command_recording.start(&mut app.session);
        for count in 1..=3 {
            h.key_down(egui::Key::ArrowRight);
            h.run();
            assert_eq!(offset_of(&h), Point { x_nm: initial.x_nm + count * step, y_nm: initial.y_nm });
        }
        h.key_up(egui::Key::ArrowRight);
        h.run();
        assert_eq!(h.state().session.revision(), before + 3);

        h.state_mut().run("edit.undo", &Value::Null);
        assert_eq!(offset_of(&h), Point { x_nm: initial.x_nm + 2 * step, y_nm: initial.y_nm });
        h.state_mut().run("edit.undo", &Value::Null);
        assert_eq!(offset_of(&h), Point { x_nm: initial.x_nm + step, y_nm: initial.y_nm });
        h.state_mut().run("edit.redo", &Value::Null);
        assert_eq!(offset_of(&h), Point { x_nm: initial.x_nm + 2 * step, y_nm: initial.y_nm });
        assert_eq!(h.state().session.revision(), before + 6);

        let app = h.state_mut();
        app.command_recording.stop(&mut app.session)?;
        assert_replay(app, dir.path(), &base, 6)?;

        // After stopping recording, a held arrow burst on the same reference text coalesces again.
        let after_stop = offset_of(&h);
        h.key_down(egui::Key::ArrowRight);
        h.run();
        h.key_down(egui::Key::ArrowRight);
        h.run();
        h.key_up(egui::Key::ArrowRight);
        h.run();
        assert_eq!(offset_of(&h), Point { x_nm: after_stop.x_nm + 2 * step, y_nm: after_stop.y_nm });
        h.state_mut().run("edit.undo", &Value::Null);
        assert_eq!(offset_of(&h), after_stop, "non-recording held arrow burst must coalesce into one Undo step");
        Ok(())
    }

    /// The exported sequence must traverse its own history and reproduce the packed archive.
    #[test]
    fn capture_replays_rename_undo_redo_to_the_same_archive() -> Result<(), Box<dyn std::error::Error>> {
        use serde_json::{Value, json};
        let mut h = harness();
        resistor_at_origin(&mut h);
        let dir = tempfile::tempdir()?;
        let app = h.state_mut();
        let base = encode_packed(app.session.snapshot().unwrap())?;
        let revision = app.session.revision();
        app.command_recording.start(&mut app.session);
        rename(&mut h, "Captured rename");
        let app = h.state_mut();
        let renamed = encode_packed(app.session.snapshot().unwrap())?;
        app.run("edit.undo", &Value::Null);
        assert_eq!(app.session.revision(), revision + 2);
        assert_eq!(encode_packed(app.session.snapshot().unwrap())?, base);
        app.run("edit.redo", &Value::Null);
        assert_eq!(app.session.revision(), revision + 3);
        assert_eq!(encode_packed(app.session.snapshot().unwrap())?, renamed);
        app.command_recording.stop(&mut app.session)?;
        assert_replay(app, dir.path(), &base, 3)?;
        let script: Value = serde_json::from_slice(&std::fs::read(dir.path().join("commands.json"))?)?;
        for (index, command) in ["project.rename", "edit.undo", "edit.redo"].into_iter().enumerate() {
            assert_eq!(script["steps"][index]["command"], json!(command));
        }
        Ok(())
    }

    /// Undo or Redo of a pre-Start entry works in the editor but cannot be exported.
    #[test]
    fn capture_refuses_export_of_pre_start_history_without_changing_editor() -> Result<(), Box<dyn std::error::Error>> {
        use serde_json::Value;

        for (command, reverse, diagnostic) in [("edit.undo", "edit.redo", "nothing to undo"), ("edit.redo", "edit.undo", "nothing to redo")] {
            let mut h = harness();
            resistor_at_origin(&mut h);
            rename(&mut h, "Before Start");
            let app = h.state_mut();
            if command == "edit.redo" {
                app.run("edit.undo", &Value::Null);
            }
            assert!(app.session.available(command));
            let base = encode_packed(app.session.snapshot().unwrap())?;
            let revision = app.session.revision();
            app.command_recording.start(&mut app.session);
            app.run(command, &Value::Null);
            assert_eq!(app.session.revision(), revision + 1);
            app.command_recording.stop(&mut app.session)?;
            let snapshot = app.session.snapshot().unwrap();
            let bytes = encode_packed(snapshot.clone())?;
            let undo: Vec<_> = app.session.undo_labels().collect();
            let can_redo = app.session.available("edit.redo");
            let dir = tempfile::tempdir()?;
            let output = dir.path().join("commands.json");
            let error = app.command_recording.pending.as_ref().unwrap().save(&output).unwrap_err();
            assert!(error.contains("Recording step 1:") && error.contains(diagnostic), "{error}");
            assert!(dir.path().read_dir()?.next().is_none(), "refusal must not create an output or temporary file");
            let current = app.session.snapshot().unwrap();
            assert!(Arc::ptr_eq(&snapshot, &current));
            assert_eq!(encode_packed(current)?, bytes);
            assert_eq!(app.session.revision(), revision + 1);
            assert_eq!(app.session.undo_labels().collect::<Vec<_>>(), undo);
            assert_eq!(app.session.available("edit.redo"), can_redo);
            app.run(reverse, &Value::Null);
            assert_eq!(app.session.revision(), revision + 2);
            assert_eq!(encode_packed(app.session.snapshot().unwrap())?, base, "the same live history entry remains usable");
        }
        Ok(())
    }

    /// Verify that the journal, not a periodic snapshot refresh, preserves every phase and
    /// that replay covers exactly the edits between the recording controls.
    #[test]
    fn recovery_journals_before_during_and_after_command_recording() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mut h = harness();
        resistor_at_origin(&mut h);
        h.state_mut().autosave.dir = Some(dir.path().join("recovery"));
        set_recovery(&mut h, 5)?;
        let entry = h.state().recovery_entry().unwrap();
        h.state().sync_recovery()?;
        let snapshot = std::fs::read(entry.0.join(format!("{}.pc", entry.1)))?;

        rename(&mut h, "Before capture");
        check_journal(h.state(), &entry, &snapshot, 1)?;
        let base = encode_packed(h.state().session.snapshot().unwrap())?;
        let app = h.state_mut();
        app.command_recording.start(&mut app.session);
        rename(&mut h, "During capture");
        check_journal(h.state(), &entry, &snapshot, 2)?;
        let app = h.state_mut();
        app.command_recording.stop(&mut app.session)?;
        assert_replay(app, dir.path(), &base, 1)?;
        rename(&mut h, "After capture");
        check_journal(h.state(), &entry, &snapshot, 3)?;
        eframe::App::on_exit(h.state_mut());
        Ok(())
    }

    /// Reopening the same project invalidates capture even though recovery can start a fresh entry.
    #[test]
    fn reopening_the_same_project_invalidates_capture_but_recovery_reattaches() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mut h = harness();
        resistor_at_origin(&mut h);
        h.state_mut().autosave.dir = Some(dir.path().join("recovery"));
        set_recovery(&mut h, 5)?;
        let old_entry = h.state().recovery_entry().unwrap();
        let app = h.state_mut();
        app.command_recording.start(&mut app.session);
        rename(&mut h, "Captured before reopen");
        let app = h.state_mut();
        let reopened = app.session.snapshot().unwrap();
        app.session.open_snapshot(reopened);
        let error = app.command_recording.stop(&mut app.session).unwrap_err();
        assert!(error.contains("changed during recording"), "{error}");
        assert!(app.command_recording.pending.is_none());

        let ctx = h.ctx.clone();
        h.state_mut().native_project_tick(&ctx, Duration::from_secs(2));
        if let Some(retired) = h.state_mut().wait_for_recovery_retirement() {
            retired?;
        }
        h.state_mut().native_project_tick(&ctx, Duration::from_secs(3));
        let entry = h.state().recovery_entry().unwrap();
        assert_ne!(entry, old_entry);
        h.state().sync_recovery()?;
        let snapshot = std::fs::read(entry.0.join(format!("{}.pc", entry.1)))?;
        rename(&mut h, "After reopen");
        check_journal(h.state(), &entry, &snapshot, 1)?;
        eframe::App::on_exit(h.state_mut());
        Ok(())
    }

    /// Enabling, disabling and re-enabling recovery must not drop steps from an active capture.
    #[test]
    fn changing_recovery_preferences_does_not_interrupt_capture() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mut h = harness();
        resistor_at_origin(&mut h);
        let base = encode_packed(h.state().session.snapshot().unwrap())?;
        let app = h.state_mut();
        app.autosave.dir = Some(dir.path().join("recovery"));
        app.command_recording.start(&mut app.session);
        rename(&mut h, "Recovery off");
        set_recovery(&mut h, 5)?;
        assert!(h.state().recovery_entry().is_some());
        rename(&mut h, "Recovery on");
        set_recovery(&mut h, 0)?;
        assert!(h.state().recovery_entry().is_none());
        if let Some(retired) = h.state_mut().wait_for_recovery_retirement() {
            retired?;
        }
        set_recovery(&mut h, 5)?;
        assert!(h.state().recovery_entry().is_some());
        rename(&mut h, "Recovery back on");
        let app = h.state_mut();
        app.command_recording.stop(&mut app.session)?;
        assert_replay(app, dir.path(), &base, 3)?;
        eframe::App::on_exit(app);
        Ok(())
    }

    /// Renaming a project with valid Unicode names at and beyond 256 UTF-8 bytes through the
    /// real desktop Rename dialog must remain recordable, export normalized parameters, and
    /// replay to the identical packed archive.
    #[test]
    fn unicode_project_rename_across_256_byte_boundary_replays_to_same_archive() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mut h = harness();
        resistor_at_origin(&mut h);
        let base = encode_packed(h.state().session.snapshot().unwrap())?;

        choose_file(&mut h, "Start Command Recording");
        assert!(h.state().command_recording.capture.is_some());

        let exact_256 = "é".repeat(128);
        let over_256 = "é".repeat(129);
        let max_utf8 = "😀".repeat(MAX_PROJECT_NAME_CHARS);
        let padded_max_utf8 = format!("  {max_utf8}  ");
        assert_eq!(exact_256.len(), 256);
        assert_eq!(over_256.len(), 258);
        assert_eq!(max_utf8.len(), MAX_PROJECT_NAME_CHARS * 4);

        rename_via_dialog(&mut h, &exact_256);
        rename_via_dialog(&mut h, &over_256);
        rename_via_dialog(&mut h, &padded_max_utf8);
        assert_eq!(h.state().session.project().unwrap().name, max_utf8);

        choose_file(&mut h, "Stop Command Recording");
        assert!(h.state().message.is_none(), "unexpected recording error: {:?}", h.state().message);
        assert!(h.state().command_recording.pending.is_some());
        assert_replay(h.state(), dir.path(), &base, 3)?;

        let script: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join("commands.json"))?)?;
        assert_eq!(script["steps"][0]["params"], serde_json::json!({"name": exact_256}));
        assert_eq!(script["steps"][1]["params"], serde_json::json!({"name": over_256}));
        assert_eq!(script["steps"][2]["params"], serde_json::json!({"name": max_utf8}));
        Ok(())
    }

    /// Closing a project only settles recording after closure is approved: Cancel keeps the
    /// active capture and live history intact, approved Close releases the closed base and lets
    /// the next opened project start fresh from the File menu, and an unsaved stopped recording
    /// is also cleared on approved Close.
    #[test]
    fn closing_project_settles_recording_and_starts_fresh_on_next_project() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mut h = harness();
        resistor_at_origin(&mut h);
        let base_weak = {
            let base = h.state().session.snapshot().unwrap();
            Arc::downgrade(&base)
        };

        choose_file(&mut h, "Start Command Recording");
        let capture_weak = Arc::downgrade(h.state().command_recording.capture.as_ref().unwrap());
        rename(&mut h, "Edited before close");
        let before_cancel_snapshot = h.state().session.snapshot().unwrap();
        let before_cancel_revision = h.state().session.revision();
        let before_cancel_undo: Vec<_> = h.state().session.undo_labels().collect();

        choose_file(&mut h, "Close Project");
        assert!(matches!(h.state().dialog, crate::Dialog::SaveChanges(crate::unsaved::Then::CloseProject)));
        press(&mut h, "Cancel");
        assert!(matches!(h.state().dialog, crate::Dialog::None));
        assert!(!h.state().home);
        assert!(Arc::ptr_eq(&h.state().session.snapshot().unwrap(), &before_cancel_snapshot));
        assert_eq!(h.state().session.revision(), before_cancel_revision);
        assert_eq!(h.state().session.undo_labels().collect::<Vec<_>>(), before_cancel_undo);
        assert!(h.state().command_recording.capture.is_some());
        rename(&mut h, "Kept after cancel");
        drop(before_cancel_snapshot);

        choose_file(&mut h, "Close Project");
        assert!(matches!(h.state().dialog, crate::Dialog::SaveChanges(crate::unsaved::Then::CloseProject)));
        press(&mut h, "Don't Save");
        assert!(h.state().home);
        assert!(h.state().session.project().is_none());
        assert!(h.state().command_recording.capture.is_none());
        assert!(h.state().command_recording.pending.is_none());
        assert!(capture_weak.upgrade().is_none(), "approved Close must drop the active capture");
        assert!(base_weak.upgrade().is_none(), "approved Close must release the closed recording base");

        let mut second = Session::default();
        second.apply("project.new", &serde_json::json!({"name": "Second Project"})).unwrap();
        let second_path = dir.path().join("second.pc");
        std::fs::write(&second_path, encode_packed(second.snapshot().unwrap())?)?;
        let ctx = h.ctx.clone();
        let rev = h.state().session.revision();
        h.state_mut().files.open_path(second_path, rev, &ctx)?;
        finish_file(&mut h);
        assert!(!h.state().home);
        assert_eq!(h.state().session.project().unwrap().name, "Second Project");
        assert!(h.state().message.is_none());

        press(&mut h, "File");
        assert!(h.query_by_label("Start Command Recording").is_some());
        assert!(h.query_by_label("Stop Command Recording").is_none());
        assert!(h.query_by_label("Save Command Recording…").is_none());
        assert!(h.query_by_label("Discard Command Recording").is_none());
        press(&mut h, "Start Command Recording");
        assert!(h.state().command_recording.capture.is_some());

        let second_base = encode_packed(h.state().session.snapshot().unwrap())?;
        rename(&mut h, "Second Recorded");
        choose_file(&mut h, "Stop Command Recording");
        assert!(h.state().message.is_none(), "unexpected recording error: {:?}", h.state().message);
        assert!(h.state().command_recording.pending.is_some());
        assert_replay(h.state(), dir.path(), &second_base, 1)?;

        choose_file(&mut h, "Close Project");
        assert!(matches!(h.state().dialog, crate::Dialog::SaveChanges(crate::unsaved::Then::CloseProject)));
        press(&mut h, "Don't Save");
        assert!(h.state().home);
        assert!(h.state().command_recording.capture.is_none());
        assert!(h.state().command_recording.pending.is_none());

        press(&mut h, "New Schematic");
        assert!(!h.state().home);
        press(&mut h, "File");
        assert!(h.query_by_label("Start Command Recording").is_some());
        assert!(h.query_by_label("Stop Command Recording").is_none());
        assert!(h.query_by_label("Save Command Recording…").is_none());
        assert!(h.query_by_label("Discard Command Recording").is_none());
        Ok(())
    }

    fn recorded_pending(name: &str) -> Arc<Recording> {
        let mut session = Session::default();
        session.apply("project.new", &serde_json::json!({"name": "Base"})).unwrap();
        let mut recorder = Recorder::default();
        recorder.start(&mut session);
        session.apply("project.rename", &serde_json::json!({"name": name})).unwrap();
        recorder.stop(&mut session).unwrap();
        recorder.pending.expect("stopped recording should be pending")
    }

    /// Polling a save worker must keep the pending recording on in-flight polls, canceled
    /// pickers, write errors, unexpected worker disconnects, and late completions from an
    /// earlier recording, clearing `pending` only when the matching recording succeeds.
    #[test]
    fn save_poll_keeps_pending_on_cancel_error_and_stale_completion() {
        let p1 = recorded_pending("First");
        let p2 = recorded_pending("Second");

        let mut recorder = Recorder { capture: None, pending: Some(Arc::clone(&p2)), job: None };
        assert_eq!(recorder.poll(), None);
        assert!(recorder.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &p2)));

        // Pending job with no result yet stays active and preserves pending.
        let (tx, rx) = mpsc::channel();
        recorder.job = Some((Arc::downgrade(&p2), rx));
        assert_eq!(recorder.poll(), None);
        assert!(recorder.job.is_some());
        assert!(recorder.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &p2)));

        // Canceled save picker returns None, clears the job, and keeps pending.
        tx.send(Ok(false)).unwrap();
        assert_eq!(recorder.poll(), None);
        assert!(recorder.job.is_none());
        assert!(recorder.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &p2)));

        // Failed write returns Err, clears the job, and keeps pending.
        let (tx, rx) = mpsc::channel();
        recorder.job = Some((Arc::downgrade(&p2), rx));
        tx.send(Err("disk full".into())).unwrap();
        assert_eq!(recorder.poll(), Some(Err("disk full".into())));
        assert!(recorder.job.is_none());
        assert!(recorder.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &p2)));

        // Dropped sender reports unexpected stop, clears the job, and keeps pending.
        let (tx, rx) = mpsc::channel();
        recorder.job = Some((Arc::downgrade(&p2), rx));
        drop(tx);
        let error = recorder.poll().expect("disconnected save worker must report an error").unwrap_err();
        assert!(error.contains("stopped unexpectedly"), "{error}");
        assert!(recorder.job.is_none());
        assert!(recorder.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &p2)));

        // Late Ok(true) for a distinct live recording cannot clear newer pending p2.
        let (tx, rx) = mpsc::channel();
        recorder.job = Some((Arc::downgrade(&p1), rx));
        tx.send(Ok(true)).unwrap();
        assert_eq!(recorder.poll(), Some(Ok(())));
        assert!(recorder.job.is_none());
        assert!(recorder.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &p2)));

        // Late Ok(true) after the earlier recording was dropped (Weak::upgrade == None) also keeps p2.
        let stale_weak = Arc::downgrade(&p1);
        drop(p1);
        assert!(stale_weak.upgrade().is_none());
        let (tx, rx) = mpsc::channel();
        recorder.job = Some((stale_weak, rx));
        tx.send(Ok(true)).unwrap();
        assert_eq!(recorder.poll(), Some(Ok(())));
        assert!(recorder.job.is_none());
        assert!(recorder.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &p2)));

        // Matching Ok(true) for p2 clears both job and pending.
        let (tx, rx) = mpsc::channel();
        recorder.job = Some((Arc::downgrade(&p2), rx));
        tx.send(Ok(true)).unwrap();
        assert_eq!(recorder.poll(), Some(Ok(())));
        assert!(recorder.job.is_none());
        assert!(recorder.pending.is_none());
    }

    /// Drive the reachable desktop race through `PcbApp::update`: a save picker opened for a
    /// closed project finishing after a newer project records a new pending capture must not
    /// clear the newer pending recording, while errors/cancels keep it and a matching save
    /// clears it.
    #[test]
    fn late_save_completion_after_close_preserves_new_project_pending_recording() {
        let mut h = harness();
        resistor_at_origin(&mut h);

        choose_file(&mut h, "Start Command Recording");
        rename(&mut h, "First recorded");
        choose_file(&mut h, "Stop Command Recording");
        let p1_weak = Arc::downgrade(h.state().command_recording.pending.as_ref().unwrap());
        let (tx1, rx1) = mpsc::channel();
        h.state_mut().command_recording.job = Some((p1_weak.clone(), rx1));
        h.run_steps(1);
        assert!(h.state().command_recording.job.is_some());

        choose_file(&mut h, "Close Project");
        assert!(matches!(h.state().dialog, crate::Dialog::SaveChanges(crate::unsaved::Then::CloseProject)));
        press(&mut h, "Don't Save");
        assert!(h.state().home);
        assert!(h.state().command_recording.pending.is_none());
        assert!(p1_weak.upgrade().is_none(), "approved Close must drop the first pending recording");
        assert!(h.state().command_recording.job.is_some());

        press(&mut h, "New Schematic");
        assert!(!h.state().home);
        choose_file(&mut h, "Start Command Recording");
        rename(&mut h, "Second recorded");
        choose_file(&mut h, "Stop Command Recording");
        let p2 = Arc::clone(h.state().command_recording.pending.as_ref().unwrap());

        tx1.send(Ok(true)).unwrap();
        h.run_steps(1);
        assert_eq!(h.state().file_notice.as_deref(), Some("Command recording saved"));
        assert!(h.state().command_recording.job.is_none());
        assert!(h.state().command_recording.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &p2)));

        let (tx2, rx2) = mpsc::channel();
        h.state_mut().command_recording.job = Some((Arc::downgrade(&p2), rx2));
        tx2.send(Err("read-only directory".into())).unwrap();
        h.run_steps(1);
        assert_eq!(h.state().message.as_deref(), Some("read-only directory"));
        assert!(h.state().command_recording.job.is_none());
        assert!(h.state().command_recording.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &p2)));

        h.state_mut().file_notice = None;
        h.state_mut().message = None;
        let (tx3, rx3) = mpsc::channel();
        h.state_mut().command_recording.job = Some((Arc::downgrade(&p2), rx3));
        tx3.send(Ok(false)).unwrap();
        h.run_steps(1);
        assert!(h.state().file_notice.is_none());
        assert!(h.state().message.is_none());
        assert!(h.state().command_recording.job.is_none());
        assert!(h.state().command_recording.pending.as_ref().is_some_and(|pending| Arc::ptr_eq(pending, &p2)));

        let (tx4, rx4) = mpsc::channel();
        h.state_mut().command_recording.job = Some((Arc::downgrade(&p2), rx4));
        tx4.send(Ok(true)).unwrap();
        h.run_steps(1);
        assert_eq!(h.state().file_notice.as_deref(), Some("Command recording saved"));
        assert!(h.state().command_recording.job.is_none());
        assert!(h.state().command_recording.pending.is_none());
    }
}
