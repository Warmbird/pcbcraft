//! Schematic ERC runs as background snapshot work: both manual Analyze → ERC / Run again
//! (full check) and automatic Live ERC (incremental check backed by `erc::Live`).
//!
//! Runs capture the open revision and return at once; a finished report becomes the session's
//! only if the schematic is still that snapshot. Cancel and edits discard stale work without
//! erasing the previous report; turning Live ERC off cancels automatic runs while leaving
//! manual full runs unchanged.
use crate::board_drc::jobs;
use pcbcraft_engine::{Session, board::drc::CheckProgress, erc};

/// Whether the active or queued check was requested manually or scheduled automatically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunKind {
    Manual,
    Live,
}

/// What one non-blocking poll observed for frame scheduling and multi-window repainting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PollOutcome {
    /// Keep polling until in-flight work finishes or a newly published report paints.
    pub(crate) repaint: bool,
    /// Worker slots were transiently full; retry after a short backoff without spinning.
    pub(crate) backoff: bool,
    /// ERC state or the session's report changed, so detached schematic windows should repaint.
    pub(crate) changed: bool,
}

/// The app's one ERC queue: at most one running and one replacing request.
#[derive(Debug, Default)]
pub(crate) struct ErcCheck {
    queue: jobs::Queue<erc::Job>,
    live: Option<erc::Live>,
    generation: u64,
    /// The revision of the run being waited for.
    waiting: Option<u64>,
    waiting_kind: Option<RunKind>,
    waiting_source: Option<erc::Source>,
    /// Snapshot for which automatic live restarts are suppressed (after explicit cancel or error)
    /// until the schematic changes, a manual check runs, or Live ERC is toggled off and back on.
    suppressed: Option<erc::Source>,
    notice: Option<String>,
    /// Defer polling while the ERC modal runs its invisible first-frame sizing pass so a fast
    /// incremental run cannot advance before the dialog is painted.
    sizing_pass: bool,
    /// Let a live run take one rule per frame, for tests of the pending state. Other tests get
    /// its result in the next frame, so its repaints cannot stretch a later click into a press.
    #[cfg(test)]
    pub(crate) one_rule_per_frame: bool,
}

impl ErcCheck {
    /// Capture a full manual run of the open project with the requested strict-mode setting and
    /// severities, without evaluating any rule here.
    pub(crate) fn start_with(&mut self, session: &Session, strict: bool, severities: erc::Severities) -> Result<(), String> {
        let job = session.erc_job_with(strict, severities).map_err(|e| e.to_string())?;
        let source = job.source().clone();
        self.generation = self.generation.wrapping_add(1);
        self.waiting = Some(source.revision());
        self.waiting_kind = Some(RunKind::Manual);
        self.waiting_source = Some(source);
        self.suppressed = None;
        self.notice = None;
        self.queue.submit(jobs::Request { id: self.generation, job });
        Ok(())
    }

    /// Capture an incremental background live run for the open project, reusing the kept
    /// `erc::Live` state and the project's latest report options when available.
    fn start_live(&mut self, session: &Session) -> bool {
        let live = self.live.take().unwrap_or_default();
        let (strict, severities) = session
            .erc_report()
            .filter(|(report, _)| session.project().is_some_and(|project| project.id() == report.project))
            .map_or((false, erc::Severities::default()), |(report, _)| (report.strict, report.severities));
        let Ok(job) = session.erc_live_job_with(live, strict, severities) else {
            return false;
        };
        let source = job.source().clone();
        self.generation = self.generation.wrapping_add(1);
        self.waiting = Some(source.revision());
        self.waiting_kind = Some(RunKind::Live);
        self.waiting_source = Some(source);
        self.notice = None;
        self.queue.submit(jobs::Request { id: self.generation, job });
        true
    }

    /// Stop waiting and signal the worker; the session keeps whatever report it had.
    /// Suppresses automatic live restart on this exact snapshot until the project changes.
    pub(crate) fn cancel(&mut self) {
        if self.waiting.take().is_some() {
            self.waiting_kind = None;
            self.suppressed = self.waiting_source.take();
            self.generation = self.generation.wrapping_add(1);
            self.notice = Some("Check canceled".into());
            self.queue.cancel();
        }
    }

    /// Stop any automatic live check and release the incremental cache. Any manual full run
    /// and any existing session report remain untouched.
    pub(crate) fn disable_live(&mut self) {
        self.live = None;
        self.suppressed = None;
        if self.waiting_kind == Some(RunKind::Live) {
            self.waiting = None;
            self.waiting_kind = None;
            self.waiting_source = None;
            self.generation = self.generation.wrapping_add(1);
            self.queue.cancel();
        }
    }

    /// Clear any one-shot cancel or discard notice when the dialog closes or acts on a report.
    pub(crate) fn clear_notice(&mut self) {
        self.notice = None;
    }

    /// Record whether the ERC dialog is on its invisible first-frame sizing pass so `poll` waits
    /// for the painted frame before advancing incremental work.
    pub(crate) fn set_sizing_pass(&mut self, sizing: bool) {
        self.sizing_pass = sizing;
    }

    /// The revision being checked, while a run is in flight.
    pub(crate) fn pending(&self) -> Option<u64> {
        self.waiting
    }

    /// The latest copied stage of the run being waited for.
    pub(crate) fn progress(&self) -> Option<CheckProgress> {
        self.waiting.and_then(|_| self.queue.progress_for(self.generation))
    }

    /// Why the last run left no new report, until another run starts or the dialog closes.
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Incremental and full no-connect run counts accumulated by the live cache.
    #[cfg(test)]
    pub(crate) fn live_runs(&self) -> pcbcraft_engine::no_connect::Runs {
        self.live.as_ref().map_or_default(erc::Live::no_connect_runs)
    }

    /// Poll without blocking. Publishes only a finished run of the snapshot the session still
    /// holds; when `live_erc` and `schematic_visible` are true, schedules incremental background
    /// checks for unverified revisions without blocking input.
    pub(crate) fn poll(&mut self, session: &mut Session, live_erc: bool, schematic_visible: bool) -> PollOutcome {
        if std::mem::take(&mut self.sizing_pass) {
            return PollOutcome { repaint: self.queue.busy(), ..Default::default() };
        }
        let mut changed = false;
        let mut capacity_backoff = false;
        if !live_erc {
            if self.waiting_kind == Some(RunKind::Live) {
                changed = true;
            }
            self.disable_live();
        }
        if session.project().is_none() {
            self.live = None;
        }
        if self.suppressed.as_ref().is_some_and(|source| !source.is_current(session)) {
            self.suppressed = None;
        }
        if self.waiting.is_some() && !self.queue.current(session, None) {
            let kind = self.waiting_kind;
            if live_erc && schematic_visible && session.project().is_some() {
                if !self.start_live(session) {
                    self.waiting = None;
                    self.waiting_kind = None;
                    self.waiting_source = None;
                    self.generation = self.generation.wrapping_add(1);
                    self.queue.cancel();
                }
            } else {
                self.waiting = None;
                self.waiting_kind = None;
                self.waiting_source = None;
                self.generation = self.generation.wrapping_add(1);
                self.queue.cancel();
                if kind == Some(RunKind::Manual) {
                    self.notice = Some("Schematic changed; check discarded".into());
                }
            }
            changed = true;
        }
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut completion = self.queue.poll();
        #[cfg(test)]
        if self.waiting_kind == Some(RunKind::Live) && !self.one_rule_per_frame {
            for _ in 0..erc::rules().len() {
                completion = completion.or_else(|| self.queue.poll());
            }
        }
        if let Some(completion) = completion {
            if completion.id == self.generation && self.waiting.is_some() {
                let kind = self.waiting_kind.take();
                let source = self.waiting_source.take();
                self.waiting = None;
                match completion.report {
                    Ok(Some(mut output)) => {
                        if live_erc && let Some(live) = output.take_live() {
                            self.live = Some(live);
                        }
                        let accepted = session.accept_erc(output);
                        self.notice = (!accepted && kind == Some(RunKind::Manual) && !live_erc).then(|| "Schematic changed; check discarded".into());
                        changed = true;
                    }
                    Ok(None) => {
                        if kind == Some(RunKind::Manual) {
                            self.notice = Some("Check canceled".into());
                        }
                        changed = true;
                    }
                    Err(error) => {
                        if kind == Some(RunKind::Live) && completion.schedule_failure == Some(jobs::ScheduleFailure::Capacity) {
                            // Do not spin or surface transient worker-slot contention while PCB
                            // jobs hold both native worker slots; retry after a short backoff.
                            capacity_backoff = true;
                        } else {
                            if kind == Some(RunKind::Live) {
                                self.suppressed = source;
                            }
                            self.notice = Some(error);
                            changed = true;
                        }
                    }
                }
            } else {
                changed = true;
            }
        }
        let already_current = matches!(session.erc_report(), Some((_, erc::Status::Current)));
        let suppressed = self.suppressed.as_ref().is_some_and(|source| source.is_current(session));
        if live_erc
            && schematic_visible
            && !capacity_backoff
            && session.project().is_some()
            && !already_current
            && self.waiting.is_none()
            && !suppressed
            && self.start_live(session)
        {
            changed = true;
        }
        PollOutcome { repaint: self.queue.busy() || changed, backoff: capacity_backoff, changed }
    }
}
