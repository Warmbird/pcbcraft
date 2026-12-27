//! One on-demand snapshot job per editor. The editor alone has publication authority.
use crate::PcbApp;
use pcbcraft_engine::{CommandError, erc};
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use crate::live_control::ErcRequest;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::Value;

/// Per-editor ERC scheduling: at most one logical active job, one executing worker, and one
/// queued replacement when a new run starts while a cancelled worker exits its current batch.
#[derive(Default)]
pub(crate) struct Queue {
    next_id: u64,
    current: Option<Current>,
    running: Option<Running>,
    pending: Option<Pending>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    use_native: bool,
}

impl std::fmt::Debug for Queue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ErcQueue")
            .field("busy", &self.busy())
            .field("running", &self.running.is_some())
            .field("pending", &self.pending.is_some())
            .finish()
    }
}

struct Current {
    id: u64,
    opening: u64,
    revision: u64,
    local: bool,
    #[cfg(not(target_arch = "wasm32"))]
    request: Option<ErcRequest>,
}

struct Running {
    id: u64,
    work: Work,
}

struct Pending {
    id: u64,
    input: erc::Input,
    #[cfg(not(target_arch = "wasm32"))]
    with_reply: bool,
}

/// Completed off-thread ERC preparation output ready for editor-thread publication.
pub(crate) struct Output {
    pub(crate) prepared: erc::Prepared,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) reply: Option<Value>,
}

impl Queue {
    /// Whether a non-cancelled ERC job is currently active in the dialog or for live MCP.
    pub(crate) fn busy(&self) -> bool {
        self.current.is_some()
    }

    /// Whether the active ERC job belongs to the local ERC dialog.
    pub(crate) fn running_in_dialog(&self) -> bool {
        self.current.as_ref().is_some_and(|job| job.local)
    }

    /// Cancel an active dialog ERC job immediately, freeing the dialog to rerun while any
    /// desktop worker thread exits its current 64-item batch cooperatively.
    pub(super) fn cancel_dialog(&mut self) {
        if self.current.as_ref().is_some_and(|job| job.local) {
            let _ = self.retire_current();
        }
    }

    /// Use the real desktop worker thread in native tests instead of the single-threaded driver.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn enable_native_worker(&mut self) {
        self.use_native = true;
    }

    /// Whether the executing native desktop worker holds an `egui::Context` repaint notifier.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn running_has_notify(&self) -> bool {
        matches!(self.running.as_ref().map(|running| &running.work), Some(Work::Native(work)) if work.has_notify)
    }

    /// Detach the current logical job, cancel its executing worker if still running, and drop it
    /// if it was queued behind a previous retiring worker.
    fn retire_current(&mut self) -> Option<Current> {
        let retired = self.current.take()?;
        if let Some(running) = self.running.as_mut().filter(|running| running.id == retired.id) {
            running.work.cancel();
        }
        if self.pending.as_ref().is_some_and(|pending| pending.id == retired.id) {
            self.pending = None;
        }
        Some(retired)
    }

    /// Start one backend worker according to the active target or test driver mode.
    fn start_work(
        &self,
        input: erc::Input,
        #[cfg(not(target_arch = "wasm32"))] with_reply: bool,
        #[cfg(not(target_arch = "wasm32"))] notify: Option<egui::Context>,
    ) -> Result<Work, CommandError> {
        #[cfg(all(test, not(target_arch = "wasm32")))]
        {
            if self.use_native {
                native::Work::start(input, with_reply, notify).map(Work::Native)
            } else {
                Ok(Work::Incremental(incremental::Work::start(input, with_reply)))
            }
        }
        #[cfg(all(not(test), not(target_arch = "wasm32")))]
        {
            native::Work::start(input, with_reply, notify)
        }
        #[cfg(target_arch = "wasm32")]
        {
            Ok(incremental::Work::start(input))
        }
    }
}

impl PcbApp {
    /// Start a new snapshot ERC job unless another non-cancelled job is already active. If a
    /// previously cancelled desktop worker is still exiting its final batch, queue this run as
    /// the single bounded replacement so cancellation never wedges Run again or MCP.
    pub(crate) fn start_erc_job(
        &mut self,
        input: erc::Input,
        #[cfg(not(target_arch = "wasm32"))] request: &mut Option<ErcRequest>,
        #[cfg(not(target_arch = "wasm32"))] notify: Option<egui::Context>,
    ) -> Result<(), CommandError> {
        if self.erc_jobs.busy() {
            return Err(CommandError::Unavailable("An electrical rules check is already running".into()));
        }
        if self.erc_jobs.running.as_mut().is_some_and(|running| running.work.poll().is_some()) {
            self.erc_jobs.running = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let local = request.is_none();
        #[cfg(target_arch = "wasm32")]
        let local = true;
        let id = self.erc_jobs.next_id;
        self.erc_jobs.next_id = self.erc_jobs.next_id.wrapping_add(1);
        if self.erc_jobs.running.is_some() {
            self.erc_jobs.pending = Some(Pending {
                id,
                input,
                #[cfg(not(target_arch = "wasm32"))]
                with_reply: !local,
            });
        } else {
            let work = self.erc_jobs.start_work(
                input,
                #[cfg(not(target_arch = "wasm32"))]
                !local,
                #[cfg(not(target_arch = "wasm32"))]
                notify,
            )?;
            self.erc_jobs.running = Some(Running { id, work });
        }
        self.erc_jobs.current = Some(Current {
            id,
            opening: self.session.history_root_revision(),
            revision: self.session.revision(),
            local,
            #[cfg(not(target_arch = "wasm32"))]
            request: request.take(),
        });
        Ok(())
    }

    /// Retire any active ERC job when the host changes the active channel scope so stale
    /// workers cannot block a rerun or publish results from the previous scope.
    pub(crate) fn retire_erc_for_scope_change(&mut self) {
        let retired = self.erc_jobs.retire_current();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(request) = retired.and_then(|job| job.request) {
            request.finish(&mut self.session, Ok(None), true, true);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = retired;
    }

    /// Retire stale, dismissed or expired ERC runs immediately, collect finished worker output,
    /// and launch any queued replacement once a retiring worker exits.
    pub(crate) fn poll_erc(&mut self, ctx: &egui::Context) {
        if let Some(job) = self.erc_jobs.current.as_ref() {
            let changed = job.opening != self.session.history_root_revision() || job.revision != self.session.revision();
            let dismissed = job.local && !matches!(self.dialog, crate::Dialog::NoConnects(_));
            #[cfg(not(target_arch = "wasm32"))]
            let expired = job.request.as_ref().is_some_and(|request| !request.is_current(self.live_control.as_ref(), &self.assistant));
            #[cfg(target_arch = "wasm32")]
            let expired = false;
            if changed || dismissed || expired {
                let retired = self.erc_jobs.retire_current();
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(request) = retired.and_then(|job| job.request) {
                    request.finish(&mut self.session, Ok(None), changed, true);
                    self.repaint_editors(ctx);
                }
                #[cfg(target_arch = "wasm32")]
                let _ = retired;
            }
        }
        if let Some(result) = self.erc_jobs.running.as_mut().and_then(|running| running.work.poll())
            && let Some(finished) = self.erc_jobs.running.take()
            && self.erc_jobs.current.as_ref().is_some_and(|job| job.id == finished.id)
            && let Some(active) = self.erc_jobs.current.take()
        {
            self.finish_erc_job(ctx, active, result);
        }
        if self.erc_jobs.running.is_none()
            && let Some(next) = self.erc_jobs.pending.take()
        {
            let started = self.erc_jobs.start_work(
                next.input,
                #[cfg(not(target_arch = "wasm32"))]
                next.with_reply,
                #[cfg(not(target_arch = "wasm32"))]
                Some(ctx.clone()),
            );
            match started {
                Ok(work) => self.erc_jobs.running = Some(Running { id: next.id, work }),
                Err(error) => {
                    if self.erc_jobs.current.as_ref().is_some_and(|job| job.id == next.id)
                        && let Some(active) = self.erc_jobs.current.take()
                    {
                        self.finish_erc_job(ctx, active, Err(error));
                    }
                }
            }
        }
        if self.erc_jobs.running.is_some() || self.erc_jobs.current.is_some() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
    }

    /// Deliver one completed or failed ERC job back to its live MCP caller or local dialog.
    fn finish_erc_job(&mut self, ctx: &egui::Context, active: Current, result: Result<Option<Output>, CommandError>) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(request) = active.request {
            let changed = active.opening != self.session.history_root_revision() || active.revision != self.session.revision();
            request.finish(&mut self.session, result, changed, false);
            self.repaint_editors(ctx);
            return;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = active;
        match result {
            Ok(Some(output)) => {
                if !output.prepared.publish(&mut self.session) {
                    self.message = Some("The project changed during the electrical rules check.".into());
                }
            }
            Ok(None) => {}
            Err(error) => self.message = Some(error.to_string()),
        }
        self.repaint_editors(ctx);
    }
}

#[cfg(target_arch = "wasm32")]
use incremental::Work;
#[cfg(all(not(test), not(target_arch = "wasm32")))]
use native::Work;

#[cfg(all(test, not(target_arch = "wasm32")))]
enum Work {
    Incremental(incremental::Work),
    Native(native::Work),
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl Work {
    /// Signal cooperative cancellation to the active test driver.
    fn cancel(&mut self) {
        match self {
            Self::Incremental(work) => work.cancel(),
            Self::Native(work) => work.cancel(),
        }
    }

    /// Poll the active test driver without blocking the editor thread.
    fn poll(&mut self) -> Option<Result<Option<Output>, CommandError>> {
        match self {
            Self::Incremental(work) => work.poll(),
            Self::Native(work) => work.poll(),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::{
        future::Future,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc::{self, Receiver, TryRecvError},
        },
        task::{Context, Poll, Waker},
    };

    pub(super) struct Work {
        cancel: Arc<AtomicBool>,
        rx: Receiver<Option<Output>>,
        #[cfg(test)]
        pub(super) has_notify: bool,
    }

    impl Work {
        /// Spawn one desktop worker thread that polls `input.compute()` between cancellation checks.
        pub(super) fn start(input: erc::Input, with_reply: bool, notify: Option<egui::Context>) -> Result<Self, CommandError> {
            Self::start_future(input.compute(), with_reply, notify)
        }

        /// Spawn one desktop worker thread for any ERC future so native tests can gate batches.
        pub(super) fn start_future(
            future: impl Future<Output = erc::Prepared> + Send + 'static,
            with_reply: bool,
            notify: Option<egui::Context>,
        ) -> Result<Self, CommandError> {
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = cancel.clone();
            #[cfg(test)]
            let has_notify = notify.is_some();
            let (tx, rx) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("pcbcraft-erc".into())
                .spawn(move || {
                    let mut future = std::pin::pin!(future);
                    let mut cx = Context::from_waker(Waker::noop());
                    while !stop.load(Ordering::Relaxed) {
                        if let Poll::Ready(prepared) = future.as_mut().poll(&mut cx) {
                            if !stop.load(Ordering::Relaxed) {
                                let reply = with_reply.then(|| prepared.reply());
                                let _ = tx.try_send(Some(Output { prepared, reply }));
                                if let Some(ctx) = notify {
                                    ctx.request_repaint();
                                }
                                return;
                            }
                            break;
                        }
                    }
                    let _ = tx.try_send(None);
                    if let Some(ctx) = notify {
                        ctx.request_repaint();
                    }
                })
                .map_err(|error| CommandError::Unavailable(format!("Could not start electrical rules check: {error}")))?;
            Ok(Self {
                cancel,
                rx,
                #[cfg(test)]
                has_notify,
            })
        }

        /// Signal cooperative cancellation to the worker without joining on the UI thread.
        pub(super) fn cancel(&mut self) {
            self.cancel.store(true, Ordering::Relaxed);
        }

        /// Receive the completed result or report a disconnected worker without blocking.
        pub(super) fn poll(&mut self) -> Option<Result<Option<Output>, CommandError>> {
            match self.rx.try_recv() {
                Ok(result) => Some(Ok(result)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(CommandError::Unavailable("Electrical rules worker stopped without a result".into()))),
            }
        }
    }

    impl Drop for Work {
        fn drop(&mut self) {
            self.cancel();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::live_control::{ErcRequest, LiveControl, Request, RequestAuthority};
        use pcbcraft_engine::Session;
        use serde_json::json;
        use std::{
            pin::Pin,
            task::{Context, Poll},
            time::{Duration, Instant},
        };

        /// Hold one future inside its first poll until the test releases it, proving desktop
        /// cancellation and obsolete-request replies never wait for an in-flight batch.
        struct GatedFuture<F> {
            entered: Option<mpsc::SyncSender<()>>,
            release: Option<mpsc::Receiver<()>>,
            inner: Pin<Box<F>>,
        }

        impl<F: Future<Output = erc::Prepared>> Future for GatedFuture<F> {
            type Output = erc::Prepared;

            /// Park once on the first worker poll so the caller observes the live thread mid-batch.
            fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                if let Some(entered) = self.entered.take() {
                    let _ = entered.send(());
                    if let Some(release) = self.release.take() {
                        let _ = release.recv_timeout(Duration::from_secs(5));
                    }
                    return Poll::Pending;
                }
                self.inner.as_mut().poll(cx)
            }
        }

        /// Install a gated desktop worker directly onto `app.erc_jobs` for deterministic concurrency tests.
        fn start_gated_desktop_job(app: &mut PcbApp, input: erc::Input, request: Option<ErcRequest>) -> (mpsc::Receiver<()>, mpsc::SyncSender<()>) {
            let (entered_tx, entered_rx) = mpsc::sync_channel(1);
            let (release_tx, release_rx) = mpsc::sync_channel(1);
            let local = request.is_none();
            let future = GatedFuture { entered: Some(entered_tx), release: Some(release_rx), inner: Box::pin(input.compute()) };
            let work = Work::start_future(future, !local, None).unwrap();
            let id = app.erc_jobs.next_id;
            app.erc_jobs.next_id = app.erc_jobs.next_id.wrapping_add(1);
            app.erc_jobs.running = Some(Running { id, work: super::super::Work::Native(work) });
            app.erc_jobs.current =
                Some(Current { id, opening: app.session.history_root_revision(), revision: app.session.revision(), local, request });
            (entered_rx, release_tx)
        }

        /// A disconnected worker channel must fail explicitly rather than returning an empty report.
        #[test]
        fn desktop_worker_disconnect_reports_unavailable_error() {
            let (tx, rx) = mpsc::sync_channel::<Option<Output>>(1);
            drop(tx);
            let mut work = Work { cancel: Arc::new(AtomicBool::new(false)), rx, has_notify: false };
            let error = match work.poll() {
                Some(Err(error)) => error,
                _ => panic!("expected unavailable error from disconnected worker"),
            };
            assert!(matches!(error, CommandError::Unavailable(ref msg) if msg.contains("stopped without a result")), "{error:?}");
        }

        /// Real desktop threaded ERC completes cleanly, matches headless, unblocks immediate
        /// rerun while a cancelled worker is still mid-batch, and answers obsolete MCP requests
        /// immediately without waiting for the worker thread to exit.
        #[test]
        fn desktop_worker_cancel_unblocks_rerun_and_answers_obsolete_mcp_immediately() {
            let ctx = egui::Context::default();
            let mut app = PcbApp::default();
            app.erc_jobs.enable_native_worker();
            app.run("project.new", &json!({}));
            app.session
                .apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}))
                .unwrap();
            let snapshot = app.session.snapshot().unwrap();
            app.session.open_snapshot(snapshot.clone());
            app.views.sync(&app.session);
            let mut headless = Session::default();
            headless.open_snapshot(snapshot.clone());
            assert_eq!(app.session.revision(), headless.revision());
            let expected = headless.execute(erc::RUN, &json!({})).unwrap();

            // 1. Real end-to-end desktop worker run publishes the exact same report as headless.
            let input = app.session.prepare_erc(&json!({})).unwrap();
            let source = app.views.active.sheet_input(&app.session).unwrap();
            app.dialog = crate::Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
            app.start_erc_job(input, &mut None, Some(ctx.clone())).unwrap();
            assert!(app.erc_jobs.busy());
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.erc_jobs.busy() {
                assert!(Instant::now() < deadline, "desktop ERC worker did not complete");
                app.poll_erc(&ctx);
                std::thread::sleep(Duration::from_millis(1));
            }
            let (first_report, status) = app.session.erc_report().unwrap();
            assert_eq!(status, erc::Status::Current);
            assert_eq!(serde_json::to_value(&*first_report).unwrap(), expected["erc_report"]);

            // 2. Cancelling a mid-batch local desktop worker frees busy() immediately so Run again
            // queues behind the retiring thread instead of failing with Busy.
            let gated_input = app.session.prepare_erc(&json!({})).unwrap();
            let (entered, release) = start_gated_desktop_job(&mut app, gated_input, None);
            entered.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(app.erc_jobs.busy());
            assert!(app.erc_jobs.running_in_dialog());
            app.erc_jobs.cancel_dialog();
            assert!(!app.erc_jobs.busy(), "cancel must free the dialog immediately");
            assert!(!app.erc_jobs.running_in_dialog());
            let rerun_input = app.session.prepare_erc(&json!({})).unwrap();
            app.start_erc_job(rerun_input, &mut None, Some(ctx.clone())).unwrap();
            assert!(app.erc_jobs.busy());
            assert!(app.erc_jobs.pending.is_some(), "replacement waits bounded behind the retiring thread");
            release.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.erc_jobs.busy() || app.erc_jobs.running.is_some() {
                assert!(Instant::now() < deadline, "queued replacement did not finish after retiring worker exited");
                app.poll_erc(&ctx);
                std::thread::sleep(Duration::from_millis(1));
            }
            let (rerun_report, status) = app.session.erc_report().unwrap();
            assert_eq!(status, erc::Status::Current);
            assert!(!Arc::ptr_eq(&first_report, &rerun_report), "replacement run published a fresh report");

            // 3. Obsolete live MCP request is answered immediately on poll_erc while the gated
            // worker thread is STILL blocked, and a new MCP run can start immediately.
            app.live_control = Some(LiveControl::start(&ctx).unwrap());
            let make_mcp = |app: &PcbApp| {
                let (reply_tx, reply_rx) = mpsc::sync_channel(1);
                let authority = Arc::new(RequestAuthority::default());
                let port = app.live_control.as_ref().unwrap().port();
                let req = Request::for_erc_test(
                    json!({"method":"engine.execute","params":{"command":erc::RUN,"params":{},"inspect":false}}),
                    Instant::now() + Duration::from_secs(10),
                    reply_tx,
                    app.live_control.as_ref().unwrap().current(),
                    authority.clone(),
                );
                (ErcRequest::new(req, false, port), reply_rx, authority)
            };
            let (mcp_req, mcp_reply, _) = make_mcp(&app);
            let gated_mcp_input = app.session.prepare_erc(&json!({})).unwrap();
            let (entered, release) = start_gated_desktop_job(&mut app, gated_mcp_input, Some(mcp_req));
            entered.recv_timeout(Duration::from_secs(5)).unwrap();
            app.session.apply("project.rename", &json!({"name":"Edited mid-flight"})).unwrap();
            app.poll_erc(&ctx);
            // Answered BEFORE `release` is sent!
            let stale_answer = mcp_reply.try_recv().expect("obsolete MCP request must be answered immediately");
            assert_eq!(stale_answer["code"], "stale_revision");
            assert!(!app.erc_jobs.busy(), "retired MCP slot must not wedge follow-up runs");
            assert!(Arc::ptr_eq(&rerun_report, &app.session.erc_report().unwrap().0));
            assert_eq!(app.session.erc_report().unwrap().1, erc::Status::Stale);

            // Follow-up MCP run on the new revision succeeds immediately even before release.
            let (fresh_req, fresh_reply, _) = make_mcp(&app);
            let mut fresh_opt = Some(fresh_req);
            let fresh_input = app.session.prepare_erc(&json!({})).unwrap();
            app.start_erc_job(fresh_input, &mut fresh_opt, Some(ctx.clone())).unwrap();
            assert!(fresh_opt.is_none());
            release.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.erc_jobs.busy() || app.erc_jobs.running.is_some() {
                assert!(Instant::now() < deadline, "fresh MCP run did not complete");
                app.poll_erc(&ctx);
                std::thread::sleep(Duration::from_millis(1));
            }
            let fresh_answer = fresh_reply.try_recv().unwrap();
            assert_eq!(fresh_answer["result"]["status"], "current");
            assert_eq!(fresh_answer["result"]["revision"], app.session.revision());
            assert_eq!(app.session.erc_report().unwrap().1, erc::Status::Current);

            // 4. Disconnected/cancelled live MCP authority is also answered immediately mid-batch.
            let (disc_req, disc_reply, disc_auth) = make_mcp(&app);
            let gated_disc_input = app.session.prepare_erc(&json!({})).unwrap();
            let (entered, release) = start_gated_desktop_job(&mut app, gated_disc_input, Some(disc_req));
            entered.recv_timeout(Duration::from_secs(5)).unwrap();
            disc_auth.cancel();
            app.poll_erc(&ctx);
            let cancelled_answer = disc_reply.try_recv().expect("disconnected MCP request must be answered immediately");
            assert_eq!(cancelled_answer["code"], "cancelled");
            assert!(!app.erc_jobs.busy());
            release.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.erc_jobs.running.is_some() {
                assert!(Instant::now() < deadline);
                app.poll_erc(&ctx);
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// `PcbApp::run_erc` must pass the `egui::Context` notifier into the desktop worker and
        /// request an immediate repaint, and desktop worker completion must wake a reactive
        /// event loop through `egui::Context`'s repaint callback.
        #[test]
        fn desktop_run_erc_wakes_reactive_context() {
            let ctx = egui::Context::default();
            let mut app = PcbApp::default();
            app.erc_jobs.enable_native_worker();
            app.run("project.new", &json!({}));
            app.session
                .apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}))
                .unwrap();

            // 1. `run_erc` inside a UI pass schedules an immediate repaint and wires `notify = Some(ctx)`.
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.run_erc(ui.ctx()));
            output.textures_delta.clear();
            assert_eq!(
                output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                Duration::ZERO,
                "run_erc must schedule an immediate repaint on the launch frame"
            );
            assert!(app.erc_jobs.running_has_notify(), "run_erc must pass Some(ctx) to the desktop worker");
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.erc_jobs.busy() || app.erc_jobs.running.is_some() {
                assert!(Instant::now() < deadline, "desktop ERC started by run_erc did not finish");
                app.poll_erc(&ctx);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(app.session.erc_report().unwrap().1, erc::Status::Current);

            // 2. When a desktop worker completes off-thread after a frame ends, `notify.request_repaint()`
            // invokes the context's repaint callback without any UI input arriving.
            let wake_ctx = egui::Context::default();
            for _ in 0..8 {
                let mut wake_output = wake_ctx.run_ui(egui::RawInput::default(), |_| {});
                wake_output.textures_delta.clear();
                if wake_output.viewport_output[&egui::ViewportId::ROOT].repaint_delay == Duration::MAX {
                    break;
                }
            }
            let (wake_tx, wake_rx) = mpsc::channel();
            wake_ctx.set_request_repaint_callback(move |info| {
                let _ = wake_tx.send(info.delay);
            });
            let (entered_tx, entered_rx) = mpsc::sync_channel(1);
            let (release_tx, release_rx) = mpsc::sync_channel(1);
            let input = app.session.prepare_erc(&json!({})).unwrap();
            let future = GatedFuture { entered: Some(entered_tx), release: Some(release_rx), inner: Box::pin(input.compute()) };
            let mut work = Work::start_future(future, false, Some(wake_ctx.clone())).unwrap();
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(wake_rx.try_recv(), Err(TryRecvError::Empty), "no wakeup before worker finishes");
            release_tx.send(()).unwrap();
            let delay = wake_rx.recv_timeout(Duration::from_secs(5)).expect("worker completion must wake reactive context");
            assert_eq!(delay, Duration::ZERO);
            assert!(work.poll().is_some(), "result must be ready when wakeup arrives");
        }
    }
}

// Browser frames resume exactly one batch; tests use the same frame-controlled driver
// by default to exercise cancellation and stale completion without relying on thread timing.
#[cfg(any(test, target_arch = "wasm32"))]
mod incremental {
    use super::*;
    use std::{
        future::Future,
        pin::Pin,
        task::{Context, Poll, Waker},
    };

    pub(super) struct Work {
        future: Option<Pin<Box<dyn Future<Output = erc::Prepared> + Send>>>,
        #[cfg(not(target_arch = "wasm32"))]
        with_reply: bool,
    }

    impl Work {
        /// Capture `input.compute()` as a frame-polled future.
        pub(super) fn start(input: erc::Input, #[cfg(not(target_arch = "wasm32"))] with_reply: bool) -> Self {
            Self {
                future: Some(Box::pin(input.compute())),
                #[cfg(not(target_arch = "wasm32"))]
                with_reply,
            }
        }

        /// Drop the resumable future immediately on cancellation.
        pub(super) fn cancel(&mut self) {
            self.future = None;
        }

        /// Advance one 64-item batch without blocking the frame.
        pub(super) fn poll(&mut self) -> Option<Result<Option<Output>, CommandError>> {
            let Some(future) = &mut self.future else { return Some(Ok(None)) };
            let Poll::Ready(prepared) = future.as_mut().poll(&mut Context::from_waker(Waker::noop())) else { return None };
            Some(Ok(Some(Output {
                #[cfg(not(target_arch = "wasm32"))]
                reply: self.with_reply.then(|| prepared.reply()),
                prepared,
            })))
        }
    }
}
