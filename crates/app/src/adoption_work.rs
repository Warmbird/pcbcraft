//! Shared bounded desktop preparation for the Parts Library and live MCP.
use crate::board_drc::jobs::ScheduleFailure;
#[cfg(not(test))]
use crate::board_drc::jobs::WorkerSlot;
use pcbcraft_engine::library::sources::{AdoptionJob, PreparedAdoption};
use pcbcraft_mcp::Failure;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

#[derive(Debug)]
pub(crate) struct Preparation {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<PreparedAdoption, Failure>>,
}

impl Preparation {
    pub(crate) fn start(
        ctx: &egui::Context,
        job: AdoptionJob,
        validate: impl FnOnce(&PreparedAdoption) -> Result<(), Failure> + Send + 'static,
    ) -> Result<Self, Failure> {
        let failure = crate::live_control::snapshot_worker_failure;
        // Independent GUI test fixtures share a process but not an editor.
        #[cfg(not(test))]
        let slot = WorkerSlot::acquire().ok_or_else(|| failure(Some(ScheduleFailure::Capacity), "Library adoption workers are busy".into()))?;
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("pcbcraft-adoption".into())
            .spawn(move || {
                let result = job.run(&signal).map_err(Failure::from).and_then(|prepared| {
                    validate(&prepared)?;
                    Ok(prepared)
                });
                #[cfg(not(test))]
                drop(slot);
                let _ = sender.try_send(result);
                ctx.request_repaint();
            })
            .map_err(|error| failure(Some(ScheduleFailure::Spawn), format!("Could not start library adoption worker: {error}")))?;
        Ok(Self { cancel, receiver })
    }

    pub(crate) fn poll(&self) -> Option<Result<PreparedAdoption, Failure>> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(crate::live_control::snapshot_worker_failure(None, "Library adoption worker stopped".into())))
            }
        }
    }
}

impl Drop for Preparation {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
