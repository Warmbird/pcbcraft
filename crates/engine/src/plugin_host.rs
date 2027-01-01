//! Engine side of a Craft command run (see `docs/RFC/plugin-host.md`, sections 2–5 and 8).
//!
//! Only capture, design-token reads and adoption need the live session. Guest commands and the
//! caller's event sink all run without holding the live lock. Native execution targets x86-64
//! and AArch64; browser (`wasm32`) builds keep manifest inspection and refuse execution with
//! [`NO_EXECUTION_HOST`].

mod batch;

use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use base64::Engine as _;
pub use batch::{
    BATCH_COMMANDS, BatchFailure, BatchOutcome, BatchStepTiming, BatchTimings, EXECUTE_BATCH, MAX_BATCH_REPLY_BYTES, MAX_BATCH_STEPS,
    MAX_COMMAND_NAME_BYTES, MAX_STEP_RESULT_BYTES, execute_batch, execute_batch_cancellable, execute_batch_timed,
};
use craft_plugin::{CommandSchema, FileGrant};
pub use craft_plugin::{
    DesignToken, Effect, HostError, HostLimits, Limits, LogLevel, MAX_COMPONENT_BYTES, MAX_MANIFEST_BYTES, Manifest, PluginHost, Result, RunUsage,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use web_time::Instant;

use crate::{
    CommandError, PLACE_SYMBOL, Project, SET_PROPERTY, Session, annotation, command, is_read_command, schematic::sheet_inspect::INSPECT_SHEET,
};

/// Command id for inspecting a WebAssembly plugin package without instantiating it.
pub const INSPECT_COMMAND: &str = "plugin.inspect";

/// Command id for running an inspected WebAssembly plugin entry inside one transaction.
pub const RUN_COMMAND: &str = "plugin.run";

/// Refusal returned when `plugin.run` is invoked on a target without a native WASM host.
pub const NO_EXECUTION_HOST: &str = "no execution host: WebAssembly plugin execution requires a native x86-64 or AArch64 build";

/// Review additions for effects outside the open project, not just session scope.
/// In particular, an editable session could replace the entire project or load a library.
/// `plugin.inspect` and `plugin.run` deliberately stay out of this allowlist so a guest
/// can never invoke them recursively.
pub const COMMANDS: &[&str] = &[INSPECT_SHEET, "project.rename", PLACE_SYMBOL, annotation::PREVIEW, annotation::APPLY, SET_PROPERTY];

#[cfg(feature = "command-phase-timing")]
std::thread_local! { static BENCHMARK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

/// Expose the fixture's three additional edit commands only while driving the headless
/// benchmark on this thread. Building diagnostics alone must not grant new permissions.
#[cfg(feature = "command-phase-timing")]
pub fn with_benchmark_commands<T>(run: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            BENCHMARK.set(self.0);
        }
    }
    let _restore = Restore(BENCHMARK.replace(true));
    run()
}

fn benchmark_commands() -> &'static [&'static str] {
    #[cfg(feature = "command-phase-timing")]
    if BENCHMARK.get() {
        return &[crate::MOVE_SYMBOL, crate::SET_SYMBOL_FIELDS, crate::ADD_TRACKS];
    }
    &[]
}

/// Domain separator for [`approval_hash`].
const APPROVAL_HASH_DOMAIN: &[u8] = b"pcbcraft-plugin-approval-v1\0";

/// Upper bound on base64 input accepted for inline package inspection.
const MAX_INLINE_COMPONENT_BASE64_BYTES: usize = MAX_COMPONENT_BYTES.div_ceil(3) * 4;

/// Notifications delivered synchronously to the caller, not stored in the project.
#[derive(Debug, PartialEq)]
pub enum Event<'a> {
    Log(LogLevel, &'a str),
    Progress(f32, &'a str),
}

/// Disjoint host and runtime phases for the caller's MCP phase record, including failed attempts.
/// The engine cannot depend on MCP. Guest CPU time is reported separately in `usage`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunReport {
    pub begin: Duration,
    pub compile: Duration,
    /// Includes instantiation and guest execution, excluding host commands.
    pub execution: Duration,
    /// Subinterval of execution: through instantiation and entry to the first host command.
    pub to_first_command: Option<Duration>,
    pub commands: Duration,
    pub commit: Duration,
    pub usage: Option<RunUsage>,
}

/// Exact bounded bytes of a plugin package read once and reused for hashing and compilation.
#[derive(Clone, Debug)]
pub struct PackageBytes {
    /// Package folder name; must match `manifest.id` per `craft-plugin`.
    pub folder: String,
    /// Raw UTF-8 bytes of `manifest.json`.
    pub manifest_bytes: Vec<u8>,
    /// Raw WebAssembly Component Model bytes of `runtime.module`, empty if the manifest has no runtime.
    pub component_bytes: Vec<u8>,
}

/// Result of inspecting a plugin package without compiling or instantiating its component.
#[derive(Clone, Debug)]
pub struct InspectedPackage {
    pub manifest: Manifest,
    pub approval: String,
    pub component_bytes: usize,
    pub host_limits: HostLimits,
    pub within_host_limits: bool,
    pub execution_supported: bool,
}

impl InspectedPackage {
    /// Serialize the inspection summary for MCP, CLI and live-editor replies.
    pub fn to_json(&self) -> Value {
        json!({
            "manifest": self.manifest,
            "approval": self.approval,
            "component_bytes": self.component_bytes,
            "host_limits": self.host_limits,
            "within_host_limits": self.within_host_limits,
            "execution_supported": self.execution_supported,
        })
    }
}

/// Result of a completed and adopted `plugin.run` call.
#[derive(Clone, Debug)]
pub struct PluginRunOutcome {
    pub result: Value,
    pub report: RunReport,
    pub revision: u64,
    pub changed: bool,
    pub logs: Vec<(LogLevel, String)>,
}

impl PluginRunOutcome {
    /// Serialize the guest result and budget usage for MCP, CLI and live-editor replies.
    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "result": self.result,
            "run_usage": self.report.usage,
            "revision": self.revision,
            "changed": self.changed,
        });
        if !self.logs.is_empty()
            && let Some(object) = value.as_object_mut()
        {
            let entries: Vec<Value> = self.logs.iter().map(|(level, message)| json!({"level": level.as_str(), "message": message})).collect();
            object.insert("logs".into(), Value::Array(entries));
        }
        value
    }
}

/// Whether this build target includes the native WebAssembly execution runtime.
pub const fn execution_supported() -> bool {
    cfg!(all(feature = "plugins", any(target_arch = "x86_64", target_arch = "aarch64")))
}

/// Command descriptors for `plugin.inspect` and `plugin.run`. Kept outside [`COMMANDS`] and
/// the core engine catalog so guests cannot call them and the committed engine command contract
/// snapshot remains unchanged.
pub fn plugin_descriptors() -> Vec<Value> {
    vec![
        json!({
            "id": INSPECT_COMMAND,
            "group": "plugin",
            "title": "Inspect plugin",
            "summary": "Read a plugin package manifest and compute its content approval hash without executing guest code.",
            "params": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to a plugin package folder containing manifest.json and its WebAssembly component (native builds)."
                    },
                    "folder": {
                        "type": "string",
                        "description": "Inline package folder name matching manifest.id when inspecting without filesystem access (such as wasm32)."
                    },
                    "manifest": {
                        "description": "Inline manifest.json text or object for filesystem-free inspection."
                    },
                    "component_base64": {
                        "type": "string",
                        "description": "Base64-encoded WebAssembly component bytes for filesystem-free inspection."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "id": RUN_COMMAND,
            "group": "plugin",
            "title": "Run plugin",
            "summary": "Execute an inspected WebAssembly plugin entry against the open project in one validated transaction.",
            "params": {
                "type": "object",
                "required": ["path", "approval", "entry"],
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the inspected plugin package folder."
                    },
                    "approval": {
                        "type": "string",
                        "description": "Exact SHA-256 content approval hash returned by plugin.inspect."
                    },
                    "entry": {
                        "type": "string",
                        "description": "Name of the declared runtime entry to execute."
                    },
                    "params": {
                        "type": "object",
                        "description": "Optional JSON input object validated against the entry's input_schema."
                    }
                },
                "additionalProperties": false
            }
        }),
    ]
}

/// Compute the deterministic SHA-256 content approval hash binding the exact manifest and
/// WebAssembly component bytes together.
pub fn approval_hash(manifest_bytes: &[u8], component_bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(APPROVAL_HASH_DOMAIN);
    hasher.update((manifest_bytes.len() as u64).to_le_bytes());
    hasher.update(manifest_bytes);
    hasher.update((component_bytes.len() as u64).to_le_bytes());
    hasher.update(component_bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Parse and validate `manifest.json` against `folder` and this PCBCraft host version without
/// instantiating any WebAssembly code.
pub fn parse_manifest(manifest_bytes: &[u8], folder: &str) -> Result<Manifest> {
    if manifest_bytes.len() > MAX_MANIFEST_BYTES {
        return Err(HostError::LimitExceeded { limit: format!("manifest size exceeds {MAX_MANIFEST_BYTES} bytes") });
    }
    craft_plugin::parse_manifest_for_version(manifest_bytes, folder, "PCBCraft", env!("CARGO_PKG_VERSION"))
}

/// Validate a plugin package's manifest and byte bounds and compute its content approval hash
/// without compiling or instantiating any WebAssembly code.
pub fn inspect_package_bytes(folder: &str, manifest_bytes: &[u8], component_bytes: &[u8]) -> Result<InspectedPackage> {
    let manifest = parse_manifest(manifest_bytes, folder)?;
    // This host runs commands, not format converters with larger component budgets.
    if component_bytes.len() > MAX_COMPONENT_BYTES {
        return Err(HostError::LimitExceeded { limit: format!("component size exceeds {MAX_COMPONENT_BYTES} bytes") });
    }
    let host_limits = HostLimits::default();
    let within_host_limits = if let Some(runtime) = &manifest.runtime {
        let max_bytes = runtime.max_component_bytes();
        if component_bytes.is_empty() {
            return Err(HostError::InvalidInput { field: "component".into(), reason: "plugin component module is empty".into() });
        }
        if component_bytes.len() > max_bytes {
            return Err(HostError::LimitExceeded { limit: format!("component size exceeds {max_bytes} bytes") });
        }
        host_limits.check(&runtime.limits).is_ok()
    } else {
        true
    };
    let approval = approval_hash(manifest_bytes, component_bytes);
    Ok(InspectedPackage {
        manifest,
        approval,
        component_bytes: component_bytes.len(),
        host_limits,
        within_host_limits,
        execution_supported: execution_supported(),
    })
}

/// Inspect a plugin package supplied inline in command parameters (used by browser `wasm32`
/// builds and filesystem-free callers).
pub fn inspect_from_inline_params(params: &Value) -> Result<InspectedPackage> {
    let folder = params
        .get("folder")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| HostError::InvalidInput { field: "folder".into(), reason: "requires a non-empty folder name".into() })?;
    let manifest_value = params
        .get("manifest")
        .ok_or_else(|| HostError::InvalidInput { field: "manifest".into(), reason: "requires manifest text or object".into() })?;
    let mut encoded_manifest;
    let manifest_bytes = match manifest_value {
        Value::String(text) => text.as_bytes(),
        Value::Object(_) => {
            // Serialize into a fixed slice so oversized objects never produce an unbounded copy.
            encoded_manifest = vec![0; MAX_MANIFEST_BYTES];
            let mut remaining = encoded_manifest.as_mut_slice();
            serde_json::to_writer(&mut remaining, manifest_value)
                .map_err(|_| HostError::LimitExceeded { limit: format!("manifest size exceeds {MAX_MANIFEST_BYTES} bytes") })?;
            let used = MAX_MANIFEST_BYTES - remaining.len();
            &encoded_manifest[..used]
        }
        _ => return Err(HostError::InvalidInput { field: "manifest".into(), reason: "must be a JSON string or object".into() }),
    };
    let component_bytes = match params.get("component_base64") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(encoded)) => {
            if encoded.len() > MAX_INLINE_COMPONENT_BASE64_BYTES {
                return Err(HostError::LimitExceeded { limit: format!("component_base64 exceeds {MAX_INLINE_COMPONENT_BASE64_BYTES} bytes") });
            }
            base64::engine::general_purpose::STANDARD
                .decode(encoded.as_bytes())
                .map_err(|error| HostError::InvalidInput { field: "component_base64".into(), reason: error.to_string() })?
        }
        Some(_) => return Err(HostError::InvalidInput { field: "component_base64".into(), reason: "must be a base64 string".into() }),
    };
    inspect_package_bytes(folder, manifest_bytes, &component_bytes)
}

/// One invocation's connection to an open electronics session. The caller supplies
/// the approved package hash, never a value taken from command arguments.
pub struct SessionHost {
    live: Arc<Mutex<Session>>,
    origin: &'static str,
    origin_params: Value,
    inspect_edits: bool,
    cancelled: Arc<AtomicBool>,
    dry_run: bool,
    sink: Box<dyn FnMut(Event<'_>) + Send>,
    transaction: Option<Transaction>,
    outcome: CommitOutcome,
    report: RunReport,
}

#[derive(Default)]
struct CommitOutcome {
    revision: u64,
    committed: bool,
    warnings: Vec<Value>,
}

struct Transaction {
    base: Arc<Project>,
    revision: u64,
    generation: u64,
    catalog_identity: Arc<()>,
    scratch: Session,
    model_refusals: Vec<(crate::library::parts::Reference, String)>,
    poisoned: bool,
    last_error: Option<CommandError>,
}

/// A scratch transaction captured on the live session thread so guest execution can run
/// completely off the UI thread and later adopt once on the live session.
pub struct DetachedTransaction {
    #[cfg_attr(not(all(feature = "plugins", any(target_arch = "x86_64", target_arch = "aarch64"))), allow(dead_code))]
    transaction: Transaction,
    begin: Duration,
}

impl DetachedTransaction {
    /// Capture an immutable snapshot and library catalog identity from `live` without running
    /// any guest code.
    pub fn capture(live: &Session) -> Result<Self> {
        let start = Instant::now();
        let transaction = Transaction::capture(live)?;
        Ok(Self { transaction, begin: start.elapsed() })
    }
}

/// A finished off-thread plugin run waiting for its single UI-thread adoption into the live
/// session.
pub struct CompletedPluginRun {
    transaction: Transaction,
    package_hash: String,
    result: Value,
    report: RunReport,
    logs: Vec<(LogLevel, String)>,
}

impl CompletedPluginRun {
    /// Whether the guest modified the scratch project relative to its captured base revision.
    pub fn has_edits(&self) -> bool {
        self.transaction.scratch.revision() != self.transaction.revision
    }

    /// Disjoint phases recorded before adoption.
    pub fn report(&self) -> RunReport {
        self.report
    }

    /// Adopt the completed run into `live` as at most one Undo entry. Fails with
    /// [`HostError::Cancelled`] if `cancelled` was set or [`HostError::StaleRevision`] if the
    /// live session changed while the worker ran.
    pub fn adopt(mut self, live: &mut Session, cancelled: &AtomicBool) -> std::result::Result<PluginRunOutcome, Box<(HostError, RunReport)>> {
        let start = Instant::now();
        if cancelled.load(Ordering::Acquire) {
            self.report.commit += start.elapsed();
            return Err(Box::new((HostError::Cancelled, self.report)));
        }
        let origin_params = json!({"package_hash": self.package_hash});
        let (changed, _warnings) = match self.transaction.adopt(live, cancelled, false, RUN_COMMAND, &origin_params) {
            Ok(outcome) => outcome,
            Err(error) => {
                self.report.commit += start.elapsed();
                return Err(Box::new((error, self.report)));
            }
        };
        self.report.commit += start.elapsed();
        Ok(PluginRunOutcome { result: self.result, report: self.report, revision: live.revision(), changed, logs: self.logs })
    }
}

/// The `actual` document id of a stale adoption whose live project was closed.
const CLOSED: &str = "closed";

fn refused(reason: &str) -> HostError {
    HostError::CommandFailed { command: RUN_COMMAND.into(), reason: reason.into() }
}

fn token(session: &Session) -> Option<DesignToken> {
    Some(DesignToken {
        document_id: format!("{}:{}", session.project()?.id(), session.history_root_revision()),
        revision: session.revision().to_string(),
    })
}

fn build_command_catalog() -> Vec<CommandSchema> {
    COMMANDS
        .iter()
        .chain(benchmark_commands())
        .filter_map(|id| command(id))
        .map(|entry| CommandSchema {
            name: entry.id.into(),
            input_schema: entry.to_json()["params"].take(),
            // Engine contracts describe inputs only. Don't invent restrictions on replies.
            output_schema: json!({}),
            effect: if is_read_command(entry.id) { Effect::Read } else { Effect::Edit },
            group: None,
        })
        .collect()
}

impl Transaction {
    /// Snapshot `live` into an isolated scratch session, capturing its revision, project
    /// snapshot pointer, library catalog generation and catalog identity for adoption checks.
    /// Refuses isolated sheet projections and sessions with no open project.
    fn capture(live: &Session) -> Result<Self> {
        // A temporary sheet projection is missing the outer transaction's final
        // reconciliation. Never treat it as the canonical open project.
        if live.defer_net_reconciliation {
            return Err(refused("cannot start a plugin on an isolated sheet"));
        }
        let base = live.snapshot().ok_or_else(|| refused("open a project first"))?;
        let scratch = Session {
            scope: live.scope(),
            project: Some(base.clone()),
            revision: live.revision(),
            history_root_revision: live.history_root_revision(),
            ..Session::empty_with_libraries(live.libraries.clone())
        };
        Ok(Self {
            base,
            revision: live.revision(),
            generation: live.libraries.generation(),
            catalog_identity: live.libraries.cache_identity(),
            scratch,
            model_refusals: Vec::new(),
            poisoned: false,
            last_error: None,
        })
    }

    /// Retain exact model-embedding refusal reasons generated by a scratch edit step so
    /// final adoption reports the same `model_not_embedded` warning reasons as direct execute.
    fn record_scratch_model_refusals(&mut self) {
        for notice in self.scratch.model_notices() {
            let Some(reason) = notice["reason"].as_str() else { continue };
            let Ok(model) = serde_json::from_value::<crate::library::parts::Reference>(notice["model"].clone()) else { continue };
            if let Some((_, existing)) = self.model_refusals.iter_mut().find(|(m, _)| *m == model) {
                *existing = reason.to_owned();
            } else {
                self.model_refusals.push((model, reason.to_owned()));
            }
        }
    }

    /// Run one allowlisted command against the scratch session, refusing poisoned transactions
    /// and commands outside [`COMMANDS`]. Stores the typed [`CommandError`] on failure.
    fn execute(&mut self, name: &str, args: &Value, inspect_edits: bool) -> Result<Value> {
        self.last_error = None;
        if self.poisoned {
            return Err(refused("an earlier command failed"));
        }
        if !COMMANDS.contains(&name) && !benchmark_commands().contains(&name) {
            return Err(HostError::PermissionDenied { permission: format!("command {name} is not exposed to plugins") });
        }
        let rev_before = self.scratch.revision();
        let result = if inspect_edits || is_read_command(name) || crate::is_document_preview(name, args) {
            self.scratch.execute(name, args)
        } else {
            self.scratch.execute_without_inspection(name, args)
        };
        if result.is_ok() && self.scratch.revision() != rev_before {
            self.record_scratch_model_refusals();
        }
        result.map_err(|error| {
            let mapped = HostError::CommandFailed { command: name.into(), reason: format!("{}: {error}", error.code()) };
            self.last_error = Some(error);
            mapped
        })
    }

    /// Validate scratch integrity, live snapshot/catalog identity and cancellation, then adopt
    /// edits into `live` as one history entry (or discard them in `dry_run` / read-only mode).
    /// Returns `(committed, warnings)`, carrying any `model_not_embedded` notices.
    fn adopt(
        &self,
        live: &mut Session,
        cancelled: &AtomicBool,
        dry_run: bool,
        origin: &'static str,
        origin_params: &Value,
    ) -> Result<(bool, Vec<Value>)> {
        if self.poisoned {
            return Err(refused("a command failed"));
        }
        let candidate = self.scratch.snapshot().ok_or_else(|| refused("missing candidate"))?;
        if !candidate.same_document(&self.base) {
            return Err(refused("a plugin cannot replace the open project"));
        }
        // Read-only results also describe the captured snapshot, not a later live edit.
        // A metadata-only save can swap snapshots without advancing the revision.
        // Independent catalogs can have equal generations; Arc<()> equality is not identity.
        if live.revision() != self.revision
            || !live.project.as_ref().is_some_and(|current| Arc::ptr_eq(current, &self.base))
            || live.libraries.generation() != self.generation
            || !Arc::ptr_eq(&live.libraries.cache_identity(), &self.catalog_identity)
        {
            let expected = DesignToken {
                document_id: format!("{}:{}", self.base.id(), self.scratch.history_root_revision()),
                revision: self.revision.to_string(),
            };
            // A closed project is stale too. Token parts must be non-empty, and "closed"
            // cannot equal a `<project id>:<root revision>` document id.
            let actual = token(live).unwrap_or_else(|| DesignToken { document_id: CLOSED.into(), revision: live.revision().to_string() });
            return Err(HostError::StaleRevision { expected, actual });
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(HostError::Cancelled);
        }
        if self.scratch.revision() == self.revision {
            return Ok((false, Vec::new()));
        }
        if dry_run {
            let warnings = crate::part_instances::model_storage::notices(Some(&self.base), self.scratch.project(), &self.model_refusals);
            return Ok((false, warnings));
        }
        // Keep the adopted revision at least as high as any revision the plugin observed
        // in the scratch session so a later live edit never reuses an observed number.
        let floor = candidate.highest_id().max(self.scratch.revision());
        *live.model_refusals.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = self.model_refusals.clone();
        let published =
            live.publish_change_checked(candidate, floor, |_| if cancelled.load(Ordering::Acquire) { Err(HostError::Cancelled) } else { Ok(()) });
        if let Err(err) = published {
            live.model_refusals.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
            return Err(err);
        }
        let warnings = live.model_notices().to_vec();
        live.report_committed(origin, origin_params);
        Ok((true, warnings))
    }
}

/// Off-thread [`PluginHost`] backed solely by a captured [`DetachedTransaction`].
#[cfg(all(feature = "plugins", any(target_arch = "x86_64", target_arch = "aarch64")))]
struct DetachedHost {
    transaction: Option<Transaction>,
    cancelled: Arc<AtomicBool>,
    sink: Box<dyn FnMut(Event<'_>) + Send>,
    report: RunReport,
    run_started: Instant,
    after_begin: Option<Instant>,
    ready_to_adopt: bool,
    logs: Vec<(LogLevel, String)>,
}

#[cfg(all(feature = "plugins", any(target_arch = "x86_64", target_arch = "aarch64")))]
impl DetachedHost {
    fn new(tx: DetachedTransaction, cancelled: Arc<AtomicBool>, sink: impl FnMut(Event<'_>) + Send + 'static) -> Self {
        Self {
            transaction: Some(tx.transaction),
            cancelled,
            sink: Box::new(sink),
            report: RunReport { begin: tx.begin, ..RunReport::default() },
            run_started: Instant::now(),
            after_begin: None,
            ready_to_adopt: false,
            logs: Vec::new(),
        }
    }

    fn finish_runtime_phase(&mut self) {
        if let Some(after_begin) = self.after_begin.take() {
            self.report.execution = after_begin.elapsed().saturating_sub(self.report.commands);
        } else if self.report.compile.is_zero() {
            self.report.compile = self.run_started.elapsed();
        }
    }
}

#[cfg(all(feature = "plugins", any(target_arch = "x86_64", target_arch = "aarch64")))]
impl PluginHost for DetachedHost {
    fn command_catalog(&self) -> Vec<CommandSchema> {
        build_command_catalog()
    }

    fn begin_transaction(&mut self) -> Result<()> {
        if self.after_begin.is_some() {
            return Err(refused("transaction already active"));
        }
        if self.transaction.is_none() {
            return Err(refused("no captured transaction available"));
        }
        self.report.compile = self.run_started.elapsed();
        self.after_begin = Some(Instant::now());
        Ok(())
    }

    fn run_command(&mut self, name: &str, args: &Value) -> Result<Value> {
        let start = Instant::now();
        if self.report.to_first_command.is_none() {
            self.report.to_first_command = self.after_begin.map(|begin| start.duration_since(begin));
        }
        let transaction = self.transaction.as_mut().ok_or_else(|| refused("no active transaction"))?;
        let result = transaction.execute(name, args, true);
        transaction.poisoned |= result.is_err();
        self.report.commands += start.elapsed();
        result
    }

    fn commit_transaction(&mut self) -> Result<()> {
        self.finish_runtime_phase();
        if self.is_cancelled() {
            self.transaction = None;
            return Err(HostError::Cancelled);
        }
        let transaction = self.transaction.as_ref().ok_or_else(|| refused("no active transaction"))?;
        if transaction.poisoned {
            self.transaction = None;
            return Err(refused("a command failed"));
        }
        self.ready_to_adopt = true;
        Ok(())
    }

    fn rollback_transaction(&mut self) -> Result<()> {
        self.finish_runtime_phase();
        self.transaction = None;
        self.ready_to_adopt = false;
        Ok(())
    }

    fn design_token(&self) -> Result<Option<DesignToken>> {
        Ok(self.transaction.as_ref().and_then(|tx| token(&tx.scratch)))
    }

    fn granted_folders(&self) -> Vec<FileGrant> {
        Vec::new()
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn log(&mut self, message: &str) {
        self.log_level(LogLevel::Info, message);
    }

    fn log_level(&mut self, level: LogLevel, message: &str) {
        self.logs.push((level, message.to_owned()));
        (self.sink)(Event::Log(level, message));
    }

    fn progress(&mut self, fraction: f32, message: &str) {
        (self.sink)(Event::Progress(fraction, message));
    }

    fn run_usage(&mut self, usage: RunUsage) {
        self.report.usage = Some(usage);
    }
}

/// Validate `approval` against the exact package bytes, enforce host limits, and execute `entry`
/// against `tx` off the UI thread. On non-native targets (including `wasm32`), refuses cleanly
/// with [`NO_EXECUTION_HOST`].
pub fn run_package_on_detached(
    tx: DetachedTransaction,
    package: &PackageBytes,
    approval: &str,
    entry: &str,
    params: &Value,
    cancelled: Arc<AtomicBool>,
    sink: impl FnMut(Event<'_>) + Send + 'static,
) -> std::result::Result<CompletedPluginRun, Box<(HostError, RunReport)>> {
    #[cfg(not(all(feature = "plugins", any(target_arch = "x86_64", target_arch = "aarch64"))))]
    {
        let _ = (tx.transaction, package, approval, entry, params, cancelled, sink);
        Err(Box::new((HostError::Unsupported { reason: NO_EXECUTION_HOST.into() }, RunReport { begin: tx.begin, ..RunReport::default() })))
    }
    #[cfg(all(feature = "plugins", any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let base_report = RunReport { begin: tx.begin, ..RunReport::default() };
        let inspected =
            inspect_package_bytes(&package.folder, &package.manifest_bytes, &package.component_bytes).map_err(|e| Box::new((e, base_report)))?;
        if inspected.approval != approval {
            return Err(Box::new((
                HostError::InvalidInput {
                    field: "approval".into(),
                    reason: format!("stale approval hash: package changed after inspect (expected {}, got {approval})", inspected.approval),
                },
                base_report,
            )));
        }
        let runtime = inspected.manifest.runtime.as_ref().ok_or_else(|| {
            Box::new((HostError::InvalidManifest { field: "runtime".into(), reason: "plugin has no executable runtime".into() }, base_report))
        })?;
        HostLimits::default().check(&runtime.limits).map_err(|e| Box::new((e, base_report)))?;
        let entry_decl = runtime.entries.iter().find(|item| item.name == entry).ok_or_else(|| {
            Box::new((HostError::InvalidInput { field: "entry".into(), reason: format!("unknown plugin entry `{entry}`") }, base_report))
        })?;
        let prepared_params = craft_plugin::prepare_input(&entry_decl.input_schema, params).map_err(|e| Box::new((e, base_report)))?;
        if cancelled.load(Ordering::Acquire) {
            return Err(Box::new((HostError::Cancelled, base_report)));
        }

        let host = DetachedHost::new(tx, cancelled, sink);
        let (mut host, outcome) = craft_plugin_wasm::run(host, &inspected.manifest, &package.component_bytes, entry, &prepared_params);
        host.finish_runtime_phase();
        let value = outcome.map_err(|error| Box::new((error, host.report)))?;
        if !host.ready_to_adopt {
            return Err(Box::new((refused("plugin transaction did not commit"), host.report)));
        }
        let transaction = host.transaction.take().ok_or_else(|| Box::new((refused("plugin transaction was rolled back"), host.report)))?;
        Ok(CompletedPluginRun { transaction, package_hash: inspected.approval, result: value, report: host.report, logs: host.logs })
    }
}

/// Synchronously capture, execute and adopt a plugin package against `live` (used by headless
/// MCP and `pcbcraft-cli`). Refuses with [`NO_EXECUTION_HOST`] on `wasm32`.
pub fn run_package_on_session(
    live: &mut Session,
    package: &PackageBytes,
    approval: &str,
    entry: &str,
    params: &Value,
    cancelled: Arc<AtomicBool>,
    sink: impl FnMut(Event<'_>) + Send + 'static,
) -> std::result::Result<PluginRunOutcome, Box<(HostError, RunReport)>> {
    #[cfg(not(all(feature = "plugins", any(target_arch = "x86_64", target_arch = "aarch64"))))]
    {
        let _ = (live, package, approval, entry, params, cancelled, sink);
        Err(Box::new((HostError::Unsupported { reason: NO_EXECUTION_HOST.into() }, RunReport::default())))
    }
    #[cfg(all(feature = "plugins", any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let tx = DetachedTransaction::capture(live).map_err(|error| Box::new((error, RunReport::default())))?;
        let adopt_cancel = Arc::clone(&cancelled);
        let completed = run_package_on_detached(tx, package, approval, entry, params, cancelled, sink)?;
        completed.adopt(live, &adopt_cancel)
    }
}

impl SessionHost {
    /// Create a host bound to `live`, defaulting to `plugin.run` journal attribution,
    /// full edit inspections, and non-dry-run publication.
    pub fn new(
        live: Arc<Mutex<Session>>,
        package_hash: impl Into<String>,
        cancelled: Arc<AtomicBool>,
        sink: impl FnMut(Event<'_>) + Send + 'static,
    ) -> Self {
        let package_hash = package_hash.into();
        Self {
            live,
            origin: "plugin.run",
            origin_params: json!({"package_hash": package_hash}),
            inspect_edits: true,
            cancelled,
            dry_run: false,
            sink: Box::new(sink),
            transaction: None,
            outcome: CommitOutcome::default(),
            report: RunReport::default(),
        }
    }

    /// Omit full project inspections on edit commands so bounded callers receive compact replies.
    pub(crate) fn without_step_inspection(mut self) -> Self {
        self.inspect_edits = false;
        self
    }

    /// Label the recovery journal entry produced when this run adopts edits.
    pub(crate) fn with_origin(mut self, command: &'static str, params: Value) -> Self {
        self.origin = command;
        self.origin_params = params;
        self
    }

    /// Revision captured when the active transaction began.
    pub(crate) fn base_revision(&self) -> Option<u64> {
        self.transaction.as_ref().map(|tx| tx.revision)
    }

    /// Current revision of the active scratch session.
    pub(crate) fn scratch_revision(&self) -> Option<u64> {
        self.transaction.as_ref().map(|tx| tx.scratch.revision())
    }

    /// Current revision of the live session.
    pub(crate) fn live_revision(&self) -> Option<u64> {
        self.session().ok().map(|live| live.revision())
    }

    /// Take the typed engine error from the most recent failed `run_command`.
    pub(crate) fn take_last_error(&mut self) -> Option<CommandError> {
        self.transaction.as_mut().and_then(|tx| tx.last_error.take())
    }

    /// Most recent run, retained through commit or rollback until the next begin.
    pub fn report(&self) -> RunReport {
        self.report
    }

    fn session(&self) -> Result<MutexGuard<'_, Session>> {
        self.live.lock().map_err(|_| refused("live session lock poisoned"))
    }

    /// Take and adopt the active transaction under the live session lock, checking
    /// cancellation before adoption and recording the committed revision and warnings.
    fn commit(&mut self) -> Result<()> {
        let transaction = self.transaction.take().ok_or_else(|| refused("no active transaction"))?;
        self.outcome = {
            let mut live = self.session()?;
            if self.is_cancelled() {
                return Err(HostError::Cancelled);
            }
            let (committed, warnings) = transaction.adopt(&mut live, &self.cancelled, self.dry_run, self.origin, &self.origin_params)?;
            // Sample under the adoption guard: another editor may acquire it immediately after us.
            CommitOutcome { revision: live.revision(), committed, warnings }
        };
        Ok(())
    }
}

impl PluginHost for SessionHost {
    fn command_catalog(&self) -> Vec<CommandSchema> {
        build_command_catalog()
    }

    /// Start a new scratch transaction from `live` and reset `outcome` and `report`.
    /// Refuses nested transactions when one is already active.
    fn begin_transaction(&mut self) -> Result<()> {
        if self.transaction.is_some() {
            return Err(refused("transaction already active"));
        }
        self.outcome = CommitOutcome::default();
        let start = Instant::now();
        let transaction = self.session().and_then(|live| Transaction::capture(&live));
        self.report = RunReport { begin: start.elapsed(), ..RunReport::default() };
        self.transaction = Some(transaction?);
        Ok(())
    }

    fn run_command(&mut self, name: &str, args: &Value) -> Result<Value> {
        let start = Instant::now();
        let inspect_edits = self.inspect_edits;
        let transaction = self.transaction.as_mut().ok_or_else(|| refused("no active transaction"))?;
        let result = transaction.execute(name, args, inspect_edits);
        transaction.poisoned |= result.is_err();
        self.report.commands += start.elapsed();
        result
    }

    fn commit_transaction(&mut self) -> Result<()> {
        let start = Instant::now();
        let result = self.commit();
        self.report.commit += start.elapsed();
        result
    }

    fn rollback_transaction(&mut self) -> Result<()> {
        self.transaction = None;
        Ok(())
    }

    fn design_token(&self) -> Result<Option<DesignToken>> {
        self.session().map(|live| token(&live))
    }

    fn granted_folders(&self) -> Vec<FileGrant> {
        Vec::new()
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn log(&mut self, message: &str) {
        self.log_level(LogLevel::Info, message);
    }

    fn log_level(&mut self, level: LogLevel, message: &str) {
        (self.sink)(Event::Log(level, message));
    }

    fn progress(&mut self, fraction: f32, message: &str) {
        (self.sink)(Event::Progress(fraction, message));
    }

    fn run_usage(&mut self, usage: RunUsage) {
        self.report.usage = Some(usage);
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "plugins", any(target_arch = "x86_64", target_arch = "aarch64")))]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod runtime_tests;
