//! The schematic ERC run as background snapshot work: Analyze → ERC and Run again capture the
//! open revision and return at once; the report becomes the session's only if the schematic is
//! still that revision when the run finishes. Cancel and edits discard the run, never the
//! previous report.
use crate::board_drc::jobs;
use pcbcraft_engine::{Session, board::drc::CheckProgress, erc};

/// The app's one ERC run: at most one running and one replacing request.
#[derive(Debug, Default)]
pub(crate) struct ErcCheck {
    queue: jobs::Queue<erc::Job>,
    generation: u64,
    /// The revision of the run being waited for.
    waiting: Option<u64>,
    notice: Option<String>,
    /// Defer polling while the ERC modal runs its invisible first-frame sizing pass so a fast
    /// incremental run cannot advance before the dialog is painted.
    sizing_pass: bool,
}

impl ErcCheck {
    /// Capture a full run of the open project without evaluating any rule here.
    pub(crate) fn start(&mut self, session: &Session) -> Result<(), String> {
        self.start_strict(session, false)
    }

    /// Capture a full run of the open project with the requested strict-mode setting, without
    /// evaluating any rule here.
    pub(crate) fn start_strict(&mut self, session: &Session, strict: bool) -> Result<(), String> {
        let job = session.erc_job_with_strict(strict).map_err(|e| e.to_string())?;
        self.generation = self.generation.wrapping_add(1);
        self.waiting = Some(job.source().revision());
        self.notice = None;
        self.queue.submit(jobs::Request { id: self.generation, job });
        Ok(())
    }

    /// Stop waiting and signal the worker; the session keeps whatever report it had.
    pub(crate) fn cancel(&mut self) {
        if self.waiting.take().is_some() {
            self.generation = self.generation.wrapping_add(1);
            self.notice = Some("Check canceled".into());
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

    /// Poll without blocking. Publishes only a finished run of the snapshot the session still
    /// holds; returns whether the host should keep repainting.
    pub(crate) fn poll(&mut self, session: &mut Session) -> bool {
        if std::mem::take(&mut self.sizing_pass) {
            return self.queue.busy();
        }
        let mut changed = false;
        if self.waiting.is_some() && !self.queue.current(session, None) {
            self.cancel();
            self.notice = Some("Schematic changed; check discarded".into());
            changed = true;
        }
        let completion = self.queue.poll();
        changed |= completion.is_some();
        if let Some(completion) = completion
            && completion.id == self.generation
            && self.waiting.is_some()
        {
            self.waiting = None;
            self.notice = match completion.report {
                Ok(Some(report)) => (!session.accept_erc(report)).then(|| "Schematic changed; check discarded".into()),
                Ok(None) => Some("Check canceled".into()),
                Err(error) => Some(error),
            };
        }
        self.queue.busy() || changed
    }
}
