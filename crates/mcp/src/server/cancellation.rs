//! Keep reading cancellation notifications while the owning thread runs the session.
//! Only flags and serialized write operations cross thread boundaries; requests still
//! dispatch serially, in wire order, while `notifications/progress` frames stream out
//! during long-running plugin calls.

use std::{
    io::{self, BufRead, BufReader, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};

use super::{
    CallRecord, CallStart, Frame, INVALID_REQUEST, MAX_BATCH, MAX_LINE, PARSE_ERROR, PendingCancellations, PhaseDetails, Server, Value, call_labels,
    drawing_arc_params, duration_ns, elapsed_ns, error, json, raw_drawing_arc_error, raw_duplicate_error, read_frame_timed, request_id_key,
    write_frame,
};
use crate::backend::{CallContext, ProgressCallback};

/// Dispatch transfers a request from pending to active under the reader's same lock.
#[derive(Default)]
pub(super) struct Cancellations {
    queued_bytes: usize,
    overloaded: bool,
    pub(super) active: Option<(String, Arc<AtomicBool>)>,
    pending: PendingCancellations,
}

/// Operations serialized onto the scoped output writer thread so progress callbacks can
/// emit frames without requiring `output: 'static`.
pub(super) enum WriteOp {
    Frame(Vec<u8>, mpsc::SyncSender<io::Result<()>>),
    Bytes(Vec<u8>, mpsc::SyncSender<io::Result<()>>),
    Flush(mpsc::SyncSender<io::Result<()>>),
    Shutdown,
}

/// Shared handle to the scoped output writer thread.
pub(super) type SharedOutput = Arc<Mutex<mpsc::Sender<WriteOp>>>;

/// Message passed from the background stdin frame reader to [`Server::serve_cancellable_inner`].
type FrameEnvelope = io::Result<(Frame, CallStart, Instant, u64, usize)>;

/// Adapter so the shared output writer handle can be passed into timed batch handlers.
struct SharedWriter(SharedOutput);

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        let guard = self.0.lock().map_err(|_| io::Error::other("stdout lock poisoned"))?;
        guard.send(WriteOp::Bytes(buf.to_vec(), ack_tx)).map_err(|_| io::Error::other("MCP output writer closed"))?;
        drop(guard);
        ack_rx.recv().map_err(|_| io::Error::other("MCP output writer closed"))??;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        let guard = self.0.lock().map_err(|_| io::Error::other("stdout lock poisoned"))?;
        guard.send(WriteOp::Flush(ack_tx)).map_err(|_| io::Error::other("MCP output writer closed"))?;
        drop(guard);
        ack_rx.recv().map_err(|_| io::Error::other("MCP output writer closed"))?
    }
}

fn send_frame(shared_out: &SharedOutput, bytes: &[u8]) -> io::Result<()> {
    let (ack_tx, ack_rx) = mpsc::sync_channel(1);
    let guard = shared_out.lock().map_err(|_| io::Error::other("stdout lock poisoned"))?;
    guard.send(WriteOp::Frame(bytes.to_vec(), ack_tx)).map_err(|_| io::Error::other("MCP output writer closed"))?;
    drop(guard);
    ack_rx.recv().map_err(|_| io::Error::other("MCP output writer closed"))?
}

/// Deliver cancellations out of band. Only pure cancellation frames bypass the queue.
fn consume_cancellations(text: &str, state: &Mutex<Cancellations>) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(text.trim()) else { return false };
    let messages = match &value {
        Value::Array(batch) if batch.is_empty() || batch.len() > MAX_BATCH => return false,
        Value::Array(batch) => batch.as_slice(),
        _ => std::slice::from_ref(&value),
    };
    let mut only_cancellations = true;
    for msg in messages {
        if msg.get("id").is_none()
            && msg.get("jsonrpc").is_none_or(|v| v == "2.0")
            && msg.get("method").and_then(Value::as_str) == Some("notifications/cancelled")
            && let Some(id) = msg.get("params").and_then(|p| p.get("requestId"))
        {
            let key = request_id_key(id);
            let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((_, flag)) = state.active.as_ref().filter(|(id, _)| *id == key) {
                flag.store(true, Ordering::Release);
            } else {
                state.pending.insert(key);
            }
        } else {
            only_cancellations = false;
        }
    }
    only_cancellations
}

impl Server {
    /// Native CLI transport. A separate reader can stop a batch or plugin run even in the middle
    /// of a synchronous command, and progress notifications stream to `output`.
    ///
    /// Because `std::io::stdin()` cannot be interrupted portably without closing process stdin,
    /// CLI entry points exit after an output error; library callers with interruptible inputs
    /// should use [`Self::serve_cancellable`] with an `on_shutdown` hook that unblocks `input`.
    pub fn serve_stdio(&mut self, output: impl Write + Send) -> io::Result<()> {
        if !self.backend.supports_execute_batch() && !cfg!(feature = "plugins") {
            return self.serve(io::stdin().lock(), output);
        }
        self.serve_cancellable_inner(BufReader::new(io::stdin()), output, None::<fn()>)
    }

    /// Serve newline-delimited JSON-RPC with a background frame reader so `notifications/cancelled`
    /// cancels an in-flight `plugin.run` or `engine.execute_batch` mid-run and
    /// `_meta.progressToken` emits JSON-RPC `notifications/progress` frames on `output`.
    ///
    /// On an output write error, sets the stop flag, drops the frame queue, invokes `on_shutdown`
    /// so the caller can unblock a pending `input` read (for example by shutting down a socket or
    /// closing a pipe's write end), and joins the reader thread before returning the error.
    pub fn serve_cancellable(
        &mut self,
        input: impl BufRead + Send + 'static,
        output: impl Write + Send,
        on_shutdown: impl FnOnce(),
    ) -> io::Result<()> {
        self.serve_cancellable_inner(input, output, Some(on_shutdown))
    }

    /// Shared cancellable transport loop behind [`Self::serve_stdio`] and [`Self::serve_cancellable`].
    pub(crate) fn serve_cancellable_inner(
        &mut self,
        mut input: impl BufRead + Send + 'static,
        mut output: impl Write + Send,
        on_shutdown: Option<impl FnOnce()>,
    ) -> io::Result<()> {
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = Arc::clone(&stop);
        let cancellations = Arc::new(Mutex::new(Cancellations::default()));
        let reader_state = Arc::clone(&cancellations);
        // Up to 64 queued lines and 64 MiB payload. Never block behind ordinary frames: the next
        // line may cancel the running guest or batch. On overflow fail the stream closed instead.
        let (tx, rx) = mpsc::sync_channel::<FrameEnvelope>(64);
        let reader = std::thread::Builder::new().name("mcp-stdin-reader".into()).spawn(move || {
            while !reader_stop.load(Ordering::Acquire) {
                match read_frame_timed(&mut input, MAX_LINE) {
                    Ok(None) => break,
                    Ok(Some(timed)) => {
                        if reader_stop.load(Ordering::Acquire) {
                            break;
                        }
                        let read_done = Instant::now();
                        let started = CallStart { instant: timed.started_at, wall: timed.started_wall };
                        let read_ns = duration_ns(read_done.saturating_duration_since(timed.started_at));
                        if let Frame::Message(ref bytes) = timed.frame
                            && let Ok(text) = std::str::from_utf8(bytes)
                            && consume_cancellations(text, &reader_state)
                        {
                            continue;
                        }
                        let mut state = reader_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        let size = timed.payload_bytes.min(MAX_LINE);
                        if state.queued_bytes + size <= 4 * MAX_LINE {
                            match tx.try_send(Ok((timed.frame, started, read_done, read_ns, timed.payload_bytes))) {
                                Ok(()) => {
                                    state.queued_bytes += size;
                                    continue;
                                }
                                Err(mpsc::TrySendError::Disconnected(_)) => break,
                                Err(mpsc::TrySendError::Full(_)) => {}
                            }
                        }
                        state.overloaded = true;
                        if let Some((_, flag)) = &state.active {
                            flag.store(true, Ordering::Release);
                        }
                        break;
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        break;
                    }
                }
            }
        })?;

        let (write_tx, write_rx) = mpsc::channel::<WriteOp>();
        let shared_out: SharedOutput = Arc::new(Mutex::new(write_tx));
        let mut loop_result: io::Result<()> = Ok(());
        std::thread::scope(|scope| {
            scope.spawn(move || {
                for op in write_rx {
                    match op {
                        WriteOp::Frame(bytes, ack) => {
                            let _ = ack.send(write_frame(&mut output, &bytes));
                        }
                        WriteOp::Bytes(bytes, ack) => {
                            let _ = ack.send(output.write_all(&bytes));
                        }
                        WriteOp::Flush(ack) => {
                            let _ = ack.send(output.flush());
                        }
                        WriteOp::Shutdown => break,
                    }
                }
            });
            for item in &rx {
                let (frame, started, read_done, read_ns, payload_bytes) = match item {
                    Ok(entry) => entry,
                    Err(error) => {
                        loop_result = Err(error);
                        break;
                    }
                };
                let queue_wait_ns = duration_ns(Instant::now().saturating_duration_since(read_done));
                {
                    let mut state = cancellations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if state.overloaded {
                        loop_result = Err(io::Error::other("MCP input queue full; cancelling stream"));
                        break;
                    }
                    state.queued_bytes -= payload_bytes.min(MAX_LINE);
                }
                let result = self.handle_cancellable_frame(frame, started, read_ns, queue_wait_ns, payload_bytes, &cancellations, &shared_out);
                if let Err(error) = result {
                    loop_result = Err(error);
                    break;
                }
            }
            if let Ok(guard) = shared_out.lock() {
                let _ = guard.send(WriteOp::Shutdown);
            }
        });

        stop.store(true, Ordering::Release);
        drop(rx);
        if let Err(err) = loop_result {
            if let Some(shutdown) = on_shutdown {
                shutdown();
                let _ = reader.join();
            } else if reader.is_finished() {
                let _ = reader.join();
            }
            return Err(err);
        }
        if cancellations.lock().unwrap_or_else(std::sync::PoisonError::into_inner).overloaded {
            let _ = reader.join();
            return Err(io::Error::other("MCP input queue full; cancelling stream"));
        }
        reader.join().map_err(|_| io::Error::other("MCP input reader panicked"))?;
        Ok(())
    }

    /// Dispatch one frame received on [`Self::serve_cancellable_inner`], wiring per-request
    /// cancellation and JSON-RPC `notifications/progress` frames onto `shared_out`.
    #[allow(clippy::too_many_arguments)]
    fn handle_cancellable_frame(
        &mut self,
        frame: Frame,
        started: CallStart,
        stdio_read_ns: u64,
        stdio_queue_wait_ns: u64,
        payload_bytes: usize,
        cancellations: &Arc<Mutex<Cancellations>>,
        shared_out: &SharedOutput,
    ) -> io::Result<()> {
        let write_shared = |bytes: &[u8]| send_frame(shared_out, bytes);
        let line = match frame {
            Frame::Oversized => {
                let serialize_start = Instant::now();
                let reply = error(Value::Null, INVALID_REQUEST, "request too large").to_string();
                let serialize_ns = elapsed_ns(serialize_start);
                let write_start = Instant::now();
                write_shared(reply.as_bytes())?;
                let stdio_write_ns = elapsed_ns(write_start);
                if let Some(sink) = &self.timing {
                    let details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, stdio_write_ns, serialize_ns, ..PhaseDetails::default() };
                    sink.record(&CallRecord::new(
                        "<oversized>".to_owned(),
                        None,
                        None,
                        self.session_kind(),
                        false,
                        started,
                        elapsed_ns(started.instant),
                        details,
                        payload_bytes,
                        reply.len(),
                    ));
                }
                return Ok(());
            }
            Frame::Message(bytes) => match String::from_utf8(bytes) {
                Ok(line) => line,
                Err(_) => {
                    let serialize_start = Instant::now();
                    let reply = error(Value::Null, PARSE_ERROR, "parse error: input is not UTF-8").to_string();
                    let serialize_ns = elapsed_ns(serialize_start);
                    let write_start = Instant::now();
                    write_shared(reply.as_bytes())?;
                    let stdio_write_ns = elapsed_ns(write_start);
                    if let Some(sink) = &self.timing {
                        let details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, stdio_write_ns, serialize_ns, ..PhaseDetails::default() };
                        sink.record(&CallRecord::new(
                            "<invalid_utf8>".to_owned(),
                            None,
                            None,
                            self.session_kind(),
                            false,
                            started,
                            elapsed_ns(started.instant),
                            details,
                            payload_bytes,
                            reply.len(),
                        ));
                    }
                    return Ok(());
                }
            },
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let parse_start = Instant::now();
        let parsed = serde_json::from_str::<Value>(trimmed);
        let parse_ns = elapsed_ns(parse_start);
        let Ok(msg) = parsed else {
            let err_msg = parsed.err().map(|e| e.to_string()).unwrap_or_default();
            let serialize_start = Instant::now();
            let reply = error(Value::Null, PARSE_ERROR, format!("parse error: {err_msg}")).to_string();
            let serialize_ns = elapsed_ns(serialize_start);
            let write_start = Instant::now();
            write_shared(reply.as_bytes())?;
            let stdio_write_ns = elapsed_ns(write_start);
            if let Some(sink) = &self.timing {
                let details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, parse_ns, stdio_write_ns, serialize_ns, ..PhaseDetails::default() };
                sink.record(&CallRecord::new(
                    "<parse_error>".to_owned(),
                    None,
                    None,
                    self.session_kind(),
                    false,
                    started,
                    elapsed_ns(started.instant),
                    details,
                    payload_bytes,
                    reply.len(),
                ));
            }
            return Ok(());
        };
        if msg.is_array() {
            let mut out = SharedWriter(Arc::clone(shared_out));
            self.batch_transport = Some((Arc::clone(cancellations), Arc::clone(shared_out)));
            let result = if self.timing.is_some() {
                self.handle_line_timed(&line, started, stdio_read_ns, stdio_queue_wait_ns, Some(&mut out)).map(|_| ())
            } else if let Some(reply) = self.handle_line_untimed(&line) {
                write_shared(reply.as_bytes())
            } else {
                Ok(())
            };
            self.batch_transport = None;
            return result;
        }
        let context = Self::register(&msg, cancellations, shared_out);
        let result =
            self.dispatch_single(msg, trimmed, (started, stdio_read_ns, stdio_queue_wait_ns, parse_ns, payload_bytes), &context, write_shared);
        cancellations.lock().unwrap_or_else(std::sync::PoisonError::into_inner).active = None;
        result
    }

    pub(super) fn register(msg: &Value, cancellations: &Mutex<Cancellations>, shared_out: &SharedOutput) -> CallContext {
        let req_id = msg.get("id").map(request_id_key);
        let cancelled = Arc::new(AtomicBool::new(false));
        if let Some(ref key) = req_id
            && let Ok(mut state) = cancellations.lock()
        {
            if state.overloaded || state.pending.take(key) {
                cancelled.store(true, Ordering::Release);
            }
            state.active = Some((key.clone(), Arc::clone(&cancelled)));
        }
        let progress_token = msg.get("params").and_then(|p| p.get("_meta")).and_then(|m| m.get("progressToken")).cloned();
        let on_progress: Option<ProgressCallback> = progress_token.map(|token| {
            let out = Arc::clone(shared_out);
            let cb: ProgressCallback = Arc::new(move |fraction, message| {
                let frame = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {
                        "progressToken": token,
                        "progress": fraction,
                        "total": 1.0,
                        "message": message,
                    }
                })
                .to_string();
                let _ = send_frame(&out, frame.as_bytes());
            });
            cb
        });
        CallContext { cancelled, on_progress }
    }

    fn dispatch_single(
        &mut self,
        msg: Value,
        trimmed: &str,
        (started, stdio_read_ns, stdio_queue_wait_ns, parse_ns, payload_bytes): (CallStart, u64, u64, u64, usize),
        context: &CallContext,
        write_shared: impl Fn(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut outcome: io::Result<()> = Ok(());
        if let Some(sink) = self.timing.clone() {
            let (method, tool, command) = call_labels(&msg);
            let session = self.session_kind();
            let mut details = PhaseDetails { stdio_read_ns, stdio_queue_wait_ns, parse_ns, ..PhaseDetails::default() };
            let raw_start = Instant::now();
            let raw_error = raw_duplicate_error(&msg, trimmed)
                .map(str::to_owned)
                .or_else(|| drawing_arc_params(&msg).and_then(|path| raw_drawing_arc_error(trimmed, path)));
            details.parse_ns = details.parse_ns.saturating_add(elapsed_ns(raw_start));
            let handled = self.handle_message_timed_with_context(msg, raw_error.as_deref(), &mut details, context);
            let steps = self.backend.take_step_timings();
            if let Some((reply, ok)) = handled {
                let ser_start = Instant::now();
                let encoded = reply.to_string();
                details.serialize_ns = details.serialize_ns.saturating_add(elapsed_ns(ser_start));
                let write_start = Instant::now();
                outcome = write_shared(encoded.as_bytes());
                details.stdio_write_ns = details.stdio_write_ns.saturating_add(elapsed_ns(write_start));
                let total_ns = elapsed_ns(started.instant);
                sink.record(
                    &CallRecord::new(method, tool, command, session, ok, started, total_ns, details, payload_bytes, encoded.len()).with_steps(steps),
                );
            }
        } else {
            let raw_error = raw_duplicate_error(&msg, trimmed)
                .map(str::to_owned)
                .or_else(|| drawing_arc_params(&msg).and_then(|path| raw_drawing_arc_error(trimmed, path)));
            if let Some(reply) = self.handle_message_with_context(msg, raw_error.as_deref(), context) {
                outcome = write_shared(reply.to_string().as_bytes());
            }
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoded_notifications_reach_active_and_pending_without_consuming_mixed_batches() {
        let flag = Arc::new(AtomicBool::new(false));
        let state = Mutex::new(Cancellations { active: Some(("17".into(), flag.clone())), ..Default::default() });
        let mixed = r#"[{"method":"ping","id":1},{"method":"notifications\/cancelled","params":{"requestId":17}}]"#;
        assert!(!consume_cancellations(mixed, &state));
        assert!(flag.load(Ordering::Acquire));
        assert!(consume_cancellations(r#"[{"method":"notifications/\u0063ancelled","params":{"requestId":18}}]"#, &state));
        let mut state = state.lock().unwrap();
        assert!(!state.pending.take("17"));
        assert!(state.pending.take("18"));
        assert!(!state.pending.take("18"));
    }

    #[test]
    fn cancellation_distinguishes_numeric_and_string_ids_and_ignores_non_2_0() {
        let numeric = Arc::new(AtomicBool::new(false));
        let state = Mutex::new(Cancellations { active: Some((request_id_key(&json!(7)), numeric.clone())), ..Default::default() });
        // Non-2.0 cancellation notices are ignored.
        let bad = json!({"jsonrpc": "1.0", "method": "notifications/cancelled", "params": {"requestId": 7}}).to_string();
        assert!(!consume_cancellations(&bad, &state));
        assert!(!numeric.load(Ordering::Acquire));
        // String "7" does not match numeric 7.
        let string_id = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": "7"}}).to_string();
        assert!(consume_cancellations(&string_id, &state));
        assert!(!numeric.load(Ordering::Acquire));
        assert!(state.lock().unwrap().pending.take(&request_id_key(&json!("7"))));
        // Numeric 7 cancels the active numeric request.
        let num_id = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 7}}).to_string();
        assert!(consume_cancellations(&num_id, &state));
        assert!(numeric.load(Ordering::Acquire));
    }

    #[test]
    fn pending_capacity_fails_closed_only_on_new_overflow() {
        let mut pending = PendingCancellations::default();
        for id in 0..256 {
            pending.insert(id.to_string());
        }
        pending.insert("0".into());
        assert!(!pending.take("256"));
        assert!(pending.take("1"));
        pending.insert("256".into());
        pending.insert("257".into());
        assert!(pending.take("257"));
        assert!(pending.take("258"));
        let mut bytes = PendingCancellations { bytes: MAX_LINE, ..Default::default() };
        bytes.insert("1".into());
        assert!(bytes.take("2"));
    }
}
