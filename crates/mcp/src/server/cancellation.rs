//! Keep reading cancellation notifications while the owning thread runs the session.
//! Only flags and serialized write operations cross thread boundaries; requests still
//! dispatch serially, in wire order, while `notifications/progress` frames stream out
//! during long-running plugin calls.

use std::{
    io::{self, BufRead, BufReader, Write},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};

use super::{
    CallRecord, CallStart, Frame, INVALID_REQUEST, MAX_BATCH, MAX_LINE, PARSE_ERROR, PhaseDetails, Server, Value, call_labels, drawing_arc_params,
    duration_ns, elapsed_ns, error, json, raw_drawing_arc_error, raw_duplicate_error, read_frame_timed, request_id_key, write_frame,
};
use crate::backend::{CallContext, ProgressCallback};

/// Per-frame cancellation flags handed from the reader thread to the dispatch loop.
pub(super) type FrameFlags = Vec<(String, Arc<AtomicBool>)>;

/// Tracks only active and already-queued requests by weak reference so completed requests
/// expire automatically and late `notifications/cancelled` notices cannot accumulate.
#[derive(Default)]
struct Requests {
    live: Vec<(String, Weak<AtomicBool>)>,
}

impl Requests {
    /// Inspect one decoded JSON-RPC frame (single message or bounded batch), registering
    /// fresh cancellation flags for requests in this frame and applying any JSON-RPC 2.0
    /// `notifications/cancelled` notices to matching live requests.
    ///
    /// Returns `(only_cancellations, flags, prior_live)`. When `only_cancellations` is `true`,
    /// the frame consisted solely of valid JSON-RPC 2.0 `notifications/cancelled` notices and
    /// can bypass the queue. `prior_live` is the count of live entries from earlier frames so
    /// backpressure can cancel outstanding work without spuriously cancelling the pending frame.
    fn register_frame(&mut self, text: &str) -> (bool, FrameFlags, usize) {
        self.live.retain(|(_, flag)| flag.strong_count() != 0);
        let prior_live = self.live.len();
        let Ok(value) = serde_json::from_str::<Value>(text.trim()) else {
            return (false, Vec::new(), prior_live);
        };
        let messages = match &value {
            Value::Array(batch) if batch.is_empty() || batch.len() > MAX_BATCH => return (false, Vec::new(), prior_live),
            Value::Array(batch) => batch.as_slice(),
            _ => std::slice::from_ref(&value),
        };
        let mut flags = Vec::new();
        for msg in messages {
            if let Some(id) = msg.get("id") {
                let key = request_id_key(id);
                let flag = Arc::new(AtomicBool::new(false));
                self.live.push((key.clone(), Arc::downgrade(&flag)));
                flags.push((key, flag));
            }
        }
        let mut only_cancellations = true;
        for msg in messages {
            if msg.get("id").is_none()
                && msg.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
                && msg.get("method").and_then(Value::as_str) == Some("notifications/cancelled")
                && let Some(id) = msg.get("params").and_then(|p| p.get("requestId"))
            {
                let key = request_id_key(id);
                for (request, flag) in &self.live {
                    if *request == key
                        && let Some(flag) = flag.upgrade()
                    {
                        flag.store(true, Ordering::Release);
                    }
                }
            } else {
                only_cancellations = false;
            }
        }
        (only_cancellations, flags, prior_live)
    }

    fn live_len(&mut self) -> usize {
        self.live.retain(|(_, flag)| flag.strong_count() != 0);
        self.live.len()
    }

    /// Cancel the first `count` live requests (active and already-queued work) before waiting
    /// on a full input queue, since further cancellation notices cannot be read while blocked.
    fn cancel_prior(&mut self, count: usize) {
        for (_, flag) in self.live.iter().take(count) {
            if let Some(flag) = flag.upgrade() {
                flag.store(true, Ordering::Release);
            }
        }
        self.live.retain(|(_, flag)| flag.strong_count() != 0);
    }

    /// Cancel every active and queued request.
    fn cancel_all(&mut self) {
        let len = self.live.len();
        self.cancel_prior(len);
    }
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
type FrameEnvelope = io::Result<(Frame, CallStart, Instant, u64, usize, FrameFlags)>;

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
        // Bound read-ahead to four queued frames (at most 4 * MAX_LINE = 64 MiB), including
        // clients that pipeline large requests. Pure JSON-RPC 2.0 cancellation notices bypass
        // the queue; if another frame arrives while all four slots are full, cancel outstanding
        // work before blocking for space so accepted frames still get ordered replies.
        let (tx, rx) = mpsc::sync_channel::<FrameEnvelope>(4);
        let reader = std::thread::Builder::new().name("mcp-stdin-reader".into()).spawn(move || {
            let mut requests = Requests::default();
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
                        let (flags, prior_live) = if let Frame::Message(ref bytes) = timed.frame
                            && let Ok(text) = std::str::from_utf8(bytes)
                        {
                            let (only_cancellations, flags, prior_live) = requests.register_frame(text);
                            if only_cancellations {
                                continue;
                            }
                            (flags, prior_live)
                        } else {
                            (Vec::new(), requests.live_len())
                        };
                        match tx.try_send(Ok((timed.frame, started, read_done, read_ns, timed.payload_bytes, flags))) {
                            Ok(()) => {}
                            Err(mpsc::TrySendError::Disconnected(_)) => break,
                            Err(mpsc::TrySendError::Full(pending)) => {
                                // Backpressure would hide subsequent cancellations from every
                                // active or queued batch/plugin run. Fail closed before blocking,
                                // while retaining the pending frame for ordered replies.
                                requests.cancel_prior(prior_live);
                                if tx.send(pending).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Err(error) => {
                        if let Err(mpsc::TrySendError::Full(err_item)) = tx.try_send(Err(error)) {
                            requests.cancel_all();
                            let _ = tx.send(err_item);
                        }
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
                let (frame, started, read_done, read_ns, payload_bytes, flags) = match item {
                    Ok(entry) => entry,
                    Err(error) => {
                        loop_result = Err(error);
                        break;
                    }
                };
                let queue_wait_ns = duration_ns(Instant::now().saturating_duration_since(read_done));
                let result = self.handle_cancellable_frame(frame, started, read_ns, queue_wait_ns, payload_bytes, flags, &shared_out);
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
        mut flags: FrameFlags,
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
            self.batch_transport = Some((flags, Arc::clone(shared_out)));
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
        let context = Self::context_for_frame_message(&msg, &mut flags, shared_out);
        self.dispatch_single(msg, trimmed, (started, stdio_read_ns, stdio_queue_wait_ns, parse_ns, payload_bytes), &context, write_shared)
    }

    /// Take the pre-registered cancellation flag for `msg` (if any) and wire `_meta.progressToken`
    /// onto `shared_out`. Dropping the returned [`CallContext`] expires the weak entry in the
    /// reader thread's [`Requests`] table.
    pub(super) fn context_for_frame_message(msg: &Value, flags: &mut FrameFlags, shared_out: &SharedOutput) -> CallContext {
        let cancelled = msg
            .get("id")
            .map(request_id_key)
            .and_then(|key| flags.iter().position(|(id, _)| *id == key).map(|idx| flags.remove(idx).1))
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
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
    fn decoded_notifications_reach_live_requests_without_consuming_mixed_batches() {
        let mut requests = Requests::default();
        let (only_cancel, active, _) = requests.register_frame(r#"{"jsonrpc":"2.0","id":17,"method":"ping"}"#);
        assert!(!only_cancel);
        assert_eq!(active.len(), 1);
        let (only_cancel_queued, queued, _) = requests.register_frame(r#"{"jsonrpc":"2.0","id":18,"method":"ping"}"#);
        assert!(!only_cancel_queued);
        assert_eq!(queued.len(), 1);

        let mixed = r#"[{"jsonrpc":"2.0","method":"ping","id":1},{"jsonrpc":"2.0","method":"notifications\/cancelled","params":{"requestId":17}}]"#;
        let (only_cancel_mixed, mixed_flags, _) = requests.register_frame(mixed);
        assert!(!only_cancel_mixed);
        assert_eq!(mixed_flags.len(), 1);
        assert!(active[0].1.load(Ordering::Acquire));

        let (only_cancel_escaped, escaped_flags, _) =
            requests.register_frame(r#"[{"jsonrpc":"2.0","method":"notifications/\u0063ancelled","params":{"requestId":18}}]"#);
        assert!(only_cancel_escaped);
        assert!(escaped_flags.is_empty());
        assert!(queued[0].1.load(Ordering::Acquire));
    }

    #[test]
    fn cancellation_distinguishes_numeric_and_string_ids_and_ignores_non_2_0_and_completed() {
        let mut requests = Requests::default();
        let (_, flags, _) = requests.register_frame(r#"[{"jsonrpc":"2.0","id":7,"method":"ping"},{"jsonrpc":"2.0","id":"7","method":"ping"}]"#);
        // Versionless and non-2.0 cancellation notices are ignored.
        let missing_version = json!({"method": "notifications/cancelled", "params": {"requestId": 7}}).to_string();
        let (only_cancel, _, _) = requests.register_frame(&missing_version);
        assert!(!only_cancel);
        assert!(!flags[0].1.load(Ordering::Acquire));
        let bad = json!({"jsonrpc": "1.0", "method": "notifications/cancelled", "params": {"requestId": 7}}).to_string();
        let (only_cancel, _, _) = requests.register_frame(&bad);
        assert!(!only_cancel);
        assert!(!flags[0].1.load(Ordering::Acquire));
        // String "7" does not match numeric 7.
        let string_id = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": "7"}}).to_string();
        assert!(requests.register_frame(&string_id).0);
        assert!(!flags[0].1.load(Ordering::Acquire));
        assert!(flags[1].1.load(Ordering::Acquire));
        // Numeric 7 cancels the active numeric request.
        let num_id = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 7}}).to_string();
        assert!(requests.register_frame(&num_id).0);
        assert!(flags[0].1.load(Ordering::Acquire));
        // Dropping the flags retires them; hundreds of late cancels do not affect future requests.
        drop(flags);
        for id in 0..300 {
            let late = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}}).to_string();
            assert!(requests.register_frame(&late).0);
        }
        assert!(requests.live.is_empty());
        let (_, fresh, _) = requests.register_frame(r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#);
        assert!(!fresh[0].1.load(Ordering::Acquire));
    }
}
