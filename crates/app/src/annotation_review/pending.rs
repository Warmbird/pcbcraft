//! A dialog owns one receive endpoint. Closing or replacing it cancels without a join.
use super::{Review, review_rows};
use pcbcraft_engine::{Project, Session, annotation::AnnotationRequest};
use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};

type ResultRow = Result<Review, String>;
type Task = Pin<Box<dyn Future<Output = ResultRow> + Send>>;

pub(super) struct Pending {
    source: AnnotationRequest,
    #[cfg(not(target_arch = "wasm32"))]
    result: std::sync::mpsc::Receiver<ResultRow>,
    #[cfg(not(target_arch = "wasm32"))]
    cancel: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(target_arch = "wasm32")]
    task: Task,
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pending annotation review")
    }
}

impl Pending {
    pub(super) fn start(source: AnnotationRequest, project: Arc<Project>, renumber: bool, reset_duplicates: bool) -> Result<Self, String> {
        let request = source.clone();
        let task: Task = Box::pin(async move {
            let reply = request.prepare().await;
            review_rows(&project, &reply, renumber, reset_duplicates)
                .await
                .ok_or_else(|| "The annotation preview could not be read. Preview again.".into())
        });
        #[cfg(target_arch = "wasm32")]
        return Ok(Self { source, task });
        #[cfg(not(target_arch = "wasm32"))]
        {
            use std::sync::{
                atomic::{AtomicBool, Ordering},
                mpsc,
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = cancel.clone();
            let (send, result) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("board-annotation".into())
                .spawn(move || {
                    let mut task = task;
                    while !stop.load(Ordering::Relaxed) {
                        if let Poll::Ready(report) = task.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                            let _ = send.send(report);
                            break;
                        }
                    }
                })
                .map_err(|error| format!("Could not start annotation review: {error}"))?;
            Ok(Self { source, result, cancel })
        }
    }

    /// A completed result can only be received by its own dialog and exact request.
    pub(super) fn poll(&mut self, session: &Session) -> Poll<ResultRow> {
        if !self.source.is_current(session) {
            return Poll::Ready(Err("The design or preview changed. Preview again before annotating.".into()));
        }
        #[cfg(target_arch = "wasm32")]
        return self.task.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        #[cfg(not(target_arch = "wasm32"))]
        match self.result.try_recv() {
            Ok(report) => Poll::Ready(report),
            Err(std::sync::mpsc::TryRecvError::Empty) => Poll::Pending,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Poll::Ready(Err("Annotation preparation stopped. Preview again.".into())),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
