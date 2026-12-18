//! Bounded ERC execution and dialog row caching for the schematic editor.
use super::{Navigation, Row, rule_label};
use pcbcraft_engine::{
    Session, erc,
    no_connect::{Appearance, Attachment, Report},
};
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, Ordering};

/// No-connect and footprint units per batch. Synchronous finalization ignores this budget.
const BATCH_BUDGET: usize = 256;

/// Cached dialog rows keyed by the exact immutable report snapshot and project revision.
struct CachedRows {
    report: Arc<erc::Report>,
    revision: u64,
    rows: Vec<Row>,
}

struct Request {
    id: u64,
    job: erc::RunJob,
}

struct Completion {
    id: u64,
    source: erc::Source,
    report: Option<erc::Report>,
    error: Option<String>,
}

/// One in-flight ERC run: incremental in tests/WASM, background worker thread on native desktop.
enum Running {
    Incremental {
        request: Option<Box<Request>>,
        canceled: bool,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Native {
        id: u64,
        source: erc::Source,
        cancel: Arc<AtomicBool>,
        progress: Arc<std::sync::Mutex<erc::Progress>>,
        receiver: std::sync::mpsc::Receiver<Completion>,
    },
}

impl Running {
    fn id(&self) -> u64 {
        match self {
            Self::Incremental { request, .. } => request.as_ref().map_or(0, |r| r.id),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Native { id, .. } => *id,
        }
    }

    fn source(&self) -> Option<&erc::Source> {
        match self {
            Self::Incremental { request, .. } => request.as_ref().map(|r| r.job.source()),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Native { source, .. } => Some(source),
        }
    }

    fn is_canceled(&self) -> bool {
        match self {
            Self::Incremental { canceled, .. } => *canceled,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Native { cancel, .. } => cancel.load(Ordering::Acquire),
        }
    }

    fn is_native(&self) -> bool {
        match self {
            Self::Incremental { .. } => false,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Native { .. } => true,
        }
    }

    fn cancel(&mut self) {
        match self {
            Self::Incremental { canceled, .. } => *canceled = true,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Native { cancel, .. } => cancel.store(true, Ordering::Release),
        }
    }

    fn progress(&self) -> Option<erc::Progress> {
        match self {
            Self::Incremental { request, .. } => request.as_ref().map(|r| r.job.progress()),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Native { progress, .. } => progress.try_lock().ok().map(|guard| *guard),
        }
    }

    fn poll(&mut self) -> Option<Completion> {
        match self {
            Self::Incremental { request, canceled } => {
                let req = request.as_mut()?;
                if !*canceled && !req.job.step(BATCH_BUDGET) {
                    return None;
                }
                let mut req = request.take()?;
                Some(Completion {
                    id: req.id,
                    source: req.job.source().clone(),
                    report: if *canceled { None } else { req.job.take_report() },
                    error: None,
                })
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::Native { id, source, receiver, .. } => match receiver.try_recv() {
                Ok(completion) => Some(completion),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Completion {
                    id: *id,
                    source: source.clone(),
                    report: None,
                    error: Some("Electrical rules check stopped unexpectedly.".into()),
                }),
            },
        }
    }
}

impl Drop for Running {
    /// Never block the UI thread by joining a worker thread on drop.
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_native(request: Request, wake: Option<egui::Context>) -> Result<Running, String> {
    let id = request.id;
    let source = request.job.source().clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(std::sync::Mutex::new(request.job.progress()));
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let worker_cancel = cancel.clone();
    let worker_progress = progress.clone();
    let mut job = request.job;
    std::thread::Builder::new()
        .name("pcbcraft-erc".into())
        .spawn(move || {
            let mut canceled = false;
            loop {
                if worker_cancel.load(Ordering::Acquire) {
                    canceled = true;
                    break;
                }
                let done = job.step(BATCH_BUDGET);
                if let Ok(mut slot) = worker_progress.lock() {
                    *slot = job.progress();
                }
                if done {
                    break;
                }
            }
            let completion = Completion {
                id,
                source: job.source().clone(),
                report: if canceled || worker_cancel.load(Ordering::Acquire) { None } else { job.take_report() },
                error: None,
            };
            let _ = tx.send(completion);
            if let Some(ctx) = wake {
                ctx.request_repaint();
            }
        })
        .map_err(|err| format!("Could not start electrical rules check: {err}"))?;
    Ok(Running::Native { id, source, cancel, progress, receiver: rx })
}

/// Result of one non-blocking poll of [`ErcRunner`].
pub(crate) enum PollOutcome {
    Idle,
    RunningIncremental,
    RunningNative,
    Published,
    Failed(String),
}

/// Bounded editor ERC coordinator: at most one active job and one replaceable pending request,
/// plus a per-report dialog row cache so redraws never rescan project components.
#[derive(Default)]
pub(crate) struct ErcRunner {
    generation: u64,
    active: Option<Running>,
    pending: Option<Request>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) use_native: bool,
    notice: Option<String>,
    cached_rows: Option<CachedRows>,
    #[cfg(test)]
    row_builds: usize,
}

impl std::fmt::Debug for ErcRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ErcRunner")
            .field("generation", &self.generation)
            .field("active", &self.active.is_some())
            .field("pending", &self.pending.is_some())
            .field("notice", &self.notice)
            .finish()
    }
}

impl ErcRunner {
    fn launch(&mut self, request: Request, wake: Option<egui::Context>) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        let native = {
            #[cfg(test)]
            {
                self.use_native
            }
            #[cfg(not(test))]
            {
                true
            }
        };
        #[cfg(target_arch = "wasm32")]
        let native = false;
        #[cfg(target_arch = "wasm32")]
        let _ = wake;

        if native {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.active = Some(spawn_native(request, wake)?);
            }
        } else {
            self.active = Some(Running::Incremental { request: Some(Box::new(request)), canceled: false });
        }
        Ok(())
    }

    /// Capture the current immutable project and catalog snapshots in O(1) and schedule a check.
    /// Any earlier in-flight check is cooperatively canceled and replaced without spawning a second worker.
    pub(crate) fn start(&mut self, session: &Session, wake: Option<egui::Context>) -> Result<(), String> {
        let job = session.erc_run_job().map_err(|err| err.to_string())?;
        self.generation = self.generation.wrapping_add(1);
        self.notice = None;
        let request = Request { id: self.generation, job };
        if let Some(active) = self.active.as_mut() {
            active.cancel();
            self.pending = Some(request);
        } else {
            self.launch(request, wake)?;
        }
        Ok(())
    }

    /// Cooperatively cancel any active or queued ERC job without blocking.
    pub(crate) fn cancel(&mut self, notice: Option<&str>) {
        let was_busy = self.pending();
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
        if let Some(active) = self.active.as_mut() {
            active.cancel();
        }
        if notice.is_none() || was_busy {
            self.notice = notice.map(str::to_owned);
        }
    }

    /// Whether a non-canceled ERC run is currently active or queued for the latest generation.
    pub(crate) fn pending(&self) -> bool {
        self.pending.is_some() || self.active.as_ref().is_some_and(|active| active.id() == self.generation && !active.is_canceled())
    }

    /// Current coarse progress while a check is running.
    pub(crate) fn progress(&self) -> Option<erc::Progress> {
        if let Some(pending) = &self.pending {
            return Some(pending.job.progress());
        }
        let active = self.active.as_ref()?;
        (active.id() == self.generation && !active.is_canceled()).then(|| active.progress()).flatten()
    }

    /// Status note from a canceled, superseded or failed run.
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Poll active work without blocking and publish only while the captured source is still current.
    pub(crate) fn poll(&mut self, session: &mut Session, wake: Option<egui::Context>) -> PollOutcome {
        if let Some(pending) = &self.pending
            && !pending.job.source().is_current(session)
        {
            self.pending = None;
            self.notice = Some("The schematic or libraries changed before the check finished.".into());
        }
        if let Some(active) = self.active.as_mut()
            && active.id() == self.generation
            && !active.is_canceled()
            && active.source().is_some_and(|source| !source.is_current(session))
        {
            active.cancel();
            self.generation = self.generation.wrapping_add(1);
            self.notice = Some("The schematic or libraries changed before the check finished.".into());
        }
        if let Some(active) = self.active.as_mut() {
            let is_native = active.is_native();
            match active.poll() {
                None => return if is_native { PollOutcome::RunningNative } else { PollOutcome::RunningIncremental },
                Some(completion) => {
                    self.active = None;
                    if let Some(next) = self.pending.take() {
                        if next.job.source().is_current(session) {
                            if let Err(err) = self.launch(next, wake) {
                                self.notice = Some(err.clone());
                                return PollOutcome::Failed(err);
                            }
                            return if self.active.as_ref().is_some_and(Running::is_native) {
                                PollOutcome::RunningNative
                            } else {
                                PollOutcome::RunningIncremental
                            };
                        }
                        self.notice = Some("The schematic or libraries changed before the check finished.".into());
                        return PollOutcome::Idle;
                    }
                    if completion.id == self.generation {
                        if let Some(err) = completion.error {
                            self.notice = Some(err.clone());
                            return PollOutcome::Failed(err);
                        }
                        if let Some(report) = completion.report {
                            if session.publish_erc_report(&completion.source, report) {
                                self.notice = None;
                                return PollOutcome::Published;
                            }
                            self.notice = Some("The schematic or libraries changed before the check finished.".into());
                        }
                    }
                    return PollOutcome::Idle;
                }
            }
        }
        if let Some(next) = self.pending.take() {
            if next.job.source().is_current(session) {
                if let Err(err) = self.launch(next, wake) {
                    self.notice = Some(err.clone());
                    return PollOutcome::Failed(err);
                }
                return if self.active.as_ref().is_some_and(Running::is_native) {
                    PollOutcome::RunningNative
                } else {
                    PollOutcome::RunningIncremental
                };
            }
            self.notice = Some("The schematic or libraries changed before the check finished.".into());
        }
        PollOutcome::Idle
    }

    /// Populate cached dialog rows once per published report snapshot and revision.
    pub(crate) fn ensure_rows(&mut self, session: &Session, report: &Arc<erc::Report>) {
        let revision = session.revision();
        let hit = self.cached_rows.as_ref().is_some_and(|cached| Arc::ptr_eq(&cached.report, report) && cached.revision == revision);
        if !hit {
            let rows = build_rows(session, report);
            #[cfg(test)]
            {
                self.row_builds += 1;
            }
            self.cached_rows = Some(CachedRows { report: Arc::clone(report), revision, rows });
        }
    }

    /// Borrow the currently cached dialog rows without reallocating or scanning components.
    pub(super) fn cached_rows(&self) -> &[Row] {
        self.cached_rows.as_ref().map_or(&[], |cached| cached.rows.as_slice())
    }

    /// Drop cached dialog rows when the dialog closes or the report becomes stale.
    pub(crate) fn clear_rows(&mut self) {
        self.cached_rows = None;
    }

    #[cfg(test)]
    pub(crate) fn row_build_count(&self) -> usize {
        self.row_builds
    }

    #[cfg(test)]
    pub(crate) fn has_cached_rows(&self) -> bool {
        self.cached_rows.is_some()
    }
}

/// Build all dialog rows once for one published ERC report using indexed component lookups.
fn build_rows(session: &Session, report: &erc::Report) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some(no_connect) = report.no_connect() {
        extend_no_connect_rows(session, no_connect, &mut rows);
    }
    if let Some(pairing) = report.hierarchy_pairing() {
        rows.extend(pairing.findings.iter().map(|finding| {
            let label = format!("{} ({})", finding.name, finding.child.sheet.path);
            Row {
                target: None,
                summary: format!("{label} · {}", rule_label(finding.rule)),
                show_label: format!("Show {label}"),
                position: Some(Navigation::from(&finding.appearance)),
                removable: false,
            }
        }));
    }
    if let Some(check) = report.undriven_input() {
        rows.extend(check.findings.iter().map(|finding| {
            let label = &finding.net_name;
            Row {
                target: None,
                summary: format!("{label} · No driver for {} input pin(s) (warning)", finding.total_receivers),
                show_label: format!("Show {label}"),
                position: finding.receivers.iter().flat_map(|pin| &pin.appearances).next().map(Navigation::from),
                removable: false,
            }
        }));
    }
    if let Some(check) = report.multiply_driven() {
        rows.extend(check.findings.iter().map(|finding| {
            let label = &finding.net_name;
            Row {
                target: None,
                summary: format!("{label} · {} conflicting drivers ({})", finding.total_drivers, finding.severity.as_str()),
                show_label: format!("Show {label}"),
                position: finding.drivers.iter().flat_map(|pin| &pin.appearances).next().map(Navigation::from),
                removable: false,
            }
        }));
    }
    if let Some(footprint) = report.footprint() {
        extend_footprint_rows(footprint, &mut rows);
    }
    rows
}

fn extend_no_connect_rows(session: &Session, report: &Report, rows: &mut Vec<Row>) {
    let project = session.project();
    let pin_row = |target: &pcbcraft_engine::no_connect::Target, appearances: &[Appearance], issue: Option<&'static str>| {
        let name = project.and_then(|p| p.component_by_id(&target.part)).map_or(target.part.as_str(), |part| part.reference());
        let label = format!("{name} pin {}", target.terminal);
        let detail = issue.map_or("Intentionally unconnected", rule_label);
        Row {
            target: Some(Attachment::Pin(target.clone())),
            summary: format!("{label} · {detail}"),
            show_label: format!("Show {label}"),
            position: appearances.first().map(Navigation::from),
            removable: !matches!(issue, Some("unconnected_pin" | "dangling_wire")),
        }
    };
    rows.extend(report.findings.iter().map(|finding| pin_row(&finding.target, &finding.appearances, Some(finding.rule))));
    rows.extend(report.markers.iter().filter(|marker| marker.issues.is_empty()).map(|marker| pin_row(&marker.target, &marker.appearances, None)));
    rows.extend(report.wire_findings.iter().map(|finding| {
        let detail = rule_label(finding.rule);
        Row {
            target: Some(Attachment::WireEnd(finding.target.clone())),
            summary: format!("wire end · {detail}"),
            show_label: "Show wire end".into(),
            position: Some(Navigation::from(&finding.appearance)),
            removable: finding.rule != "dangling_wire",
        }
    }));
    rows.extend(report.wire_markers.iter().filter(|marker| marker.issues.is_empty()).map(|marker| Row {
        target: Some(Attachment::WireEnd(marker.target.clone())),
        summary: "wire end · Intentionally unconnected".into(),
        show_label: "Show wire end".into(),
        position: Some(Navigation::from(&marker.appearance)),
        removable: true,
    }));
}

fn extend_footprint_rows(report: &erc::footprint::Report, rows: &mut Vec<Row>) {
    rows.extend(report.findings.iter().map(|finding| {
        let label = if finding.target.reference.is_empty() { finding.target.part.as_str() } else { finding.target.reference.as_str() };
        let detail = match finding.rule {
            "missing_footprint" => "No footprint assigned".into(),
            "footprint_not_found" => match &finding.footprint {
                Some(footprint) => format!("Footprint {} could not be resolved", footprint.display_name()),
                None => "Footprint could not be resolved".into(),
            },
            _ => "Footprint issue".into(),
        };
        Row {
            target: None,
            summary: format!("{label} · {detail}"),
            show_label: format!("Show {label}"),
            position: finding.appearances.first().map(Navigation::from),
            removable: false,
        }
    }));
}
