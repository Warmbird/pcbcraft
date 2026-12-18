//! Snapshot-only annotation preparation. Dropping a suspended calculation abandons its work.
use super::*;
use std::{
    future::Future,
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};

/// A preview request belonging to one session, snapshot and choice of options.
#[derive(Clone, Debug)]
pub struct AnnotationRequest(pub(super) ReviewedPreview);

impl AnnotationRequest {
    /// A superseded request may finish computing but cannot become the live review.
    pub fn is_current(&self, session: &Session) -> bool {
        self.0.revision == session.revision()
            && session.annotation_preview.as_ref().is_some_and(|live| live.token == self.0.token && Arc::ptr_eq(&live.project, &self.0.project))
    }

    /// Prepare the command reply against the captured snapshot, without access to a live session.
    pub async fn prepare(&self) -> Value {
        let proposal = &self.0;
        let preview = draft(&proposal.project, &proposal.scope, &proposal.options).await;
        let mut batch = Batch::default();
        let mut body = json!({});
        macro_rules! rows {
            ($key:literal, $rows:expr) => {{
                let records = $rows;
                let mut values = Vec::with_capacity(records.len());
                for row in records {
                    batch.tick().await;
                    values.push(json!(row));
                }
                body[$key] = Value::Array(values);
            }};
        }
        rows!("rows", preview.rows);
        rows!("errors", preview.errors);
        if let Some(unplaced) = preview.not_on_board {
            rows!("not_on_board", unplaced);
        }
        let mut reply = json!({"token":proposal.token, "revision":proposal.revision});
        reply["annotation_preview"] = body;
        reply
    }
}

/// Advance a shared continuation to completion for synchronous command callers.
pub(super) fn finish<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return value;
        }
    }
}

/// Yield after a group of records, not once for each tiny map insertion.
#[derive(Default)]
pub(super) struct Batch(usize);
impl Batch {
    pub(super) async fn tick(&mut self) {
        self.0 += 1;
        if self.0 == 128 {
            self.0 = 0;
            crate::board::work::yield_unit().await;
        }
    }
}
