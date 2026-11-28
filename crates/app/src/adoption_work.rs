//! Bounded desktop preparation and cooperative Parts Library preparation in the browser.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native::Preparation;
use pcbcraft_engine::library::sources::{AdoptionJob, PreparedAdoption};
use std::sync::atomic::AtomicBool;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use crate::board_drc::jobs::ScheduleFailure;
    #[cfg(not(test))]
    use crate::board_drc::jobs::WorkerSlot;
    use pcbcraft_mcp::Failure;
    use std::{
        sync::{Arc, atomic::Ordering, mpsc},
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
            #[cfg(test)]
            let on_worker = ON_WORKER.with_borrow_mut(Option::take);
            thread::Builder::new()
                .name("pcbcraft-adoption".into())
                .spawn(move || {
                    #[cfg(test)]
                    if let Some(hook) = on_worker {
                        hook(&signal);
                    }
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

    #[cfg(test)]
    type StartHook = Box<dyn FnOnce(&AtomicBool) + Send>;
    #[cfg(test)]
    thread_local! {
        static ON_WORKER: std::cell::RefCell<Option<StartHook>> = const { std::cell::RefCell::new(None) };
    }
    #[cfg(test)]
    pub(super) fn on_next_start(hook: StartHook) {
        ON_WORKER.with_borrow_mut(|next| *next = Some(hook));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) fn on_next_start(hook: Box<dyn FnOnce(&AtomicBool) + Send>) {
    native::on_next_start(hook);
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) struct BrowserPreparation {
    preparation: pcbcraft_engine::library::sources::AdoptionPreparation,
    last_frame: u64,
}

#[cfg(any(test, target_arch = "wasm32"))]
impl std::fmt::Debug for BrowserPreparation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserPreparation").field("last_frame", &self.last_frame).finish_non_exhaustive()
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
impl BrowserPreparation {
    pub(crate) fn start(frame: u64, job: AdoptionJob) -> Self {
        Self { preparation: job.into_preparation(), last_frame: frame }
    }

    /// Extra layout passes in the same frame do not drain additional work; dropping this
    /// continuation on Cancel or navigation makes a delayed commit impossible.
    pub(crate) fn poll(&mut self, frame: u64) -> Option<Result<PreparedAdoption, pcbcraft_engine::CommandError>> {
        if frame == self.last_frame {
            return None;
        }
        self.last_frame = frame;
        match self.preparation.step(64, &AtomicBool::new(false)) {
            std::task::Poll::Ready(result) => Some(result),
            std::task::Poll::Pending => None,
        }
    }
}
