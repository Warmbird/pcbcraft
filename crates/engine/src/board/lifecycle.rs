//! Board-scoped lifecycle warnings derived from exact project pins, not from a source check.

use super::{
    view::{BoardTarget, BoardView},
    work::{Progress, Source, yield_unit},
};
use crate::library::{
    parts::Reference,
    sources::{
        Key, Kind,
        lifecycle::{Disposition, PlacedRevisionState},
    },
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::{Pin, pin},
    task::{Context, Poll, Waker},
};

/// A board check or output preflight can advise but cannot prohibit an edit or export.
pub use crate::library::sources::lifecycle::Severity;

/// How the instance reaches this exact target. Current intent and physically retained use are
/// separate: a pending board change must not hide the previous revision.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "via", rename_all = "snake_case")]
pub enum DependencyPath {
    DesiredSymbol,
    DesiredPart,
    DesiredPartSymbol { part: Key },
    DesiredFootprint,
    DesiredPartPackage { part: Key, package: String },
    AcceptedSymbol,
    AcceptedFootprint { footprint: String },
}

/// Exact adopted assertion identification and the scheme revision used as the policy key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Assessment {
    pub assertion: Reference,
    pub scheme: Reference,
    pub state: String,
    pub disposition: Option<Disposition>,
}

/// One advisory for an addressed instance and exact target under the captured policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    #[serde(skip_serializing)]
    pub severity: Severity,
    pub paths: Vec<DependencyPath>,
    #[serde(flatten)]
    details: Details,
}

/// Missing or unmapped data is diagnostic, not evidence of a non-released state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
enum Details {
    PlacedRevisionState {
        #[serde(flatten)]
        finding: PlacedRevisionState,
        assessment: Assessment,
    },
    AssessmentDiagnostic {
        severity: Severity,
        rule_id: &'static str,
        instance: String,
        reference: String,
        target: Key,
        assessment: Option<Assessment>,
    },
}

impl Finding {
    /// The shared finding kind, or the diagnostic ID when no state could be classified.
    pub fn code(&self) -> &'static str {
        match &self.details {
            Details::PlacedRevisionState { finding, .. } => finding.kind,
            Details::AssessmentDiagnostic { rule_id, .. } => rule_id,
        }
    }

    /// The stable part-instance or board-only placement ID, including for physically retained use.
    pub fn instance(&self) -> &str {
        match &self.details {
            Details::PlacedRevisionState { finding, .. } => &finding.instance,
            Details::AssessmentDiagnostic { instance, .. } => instance,
        }
    }

    /// The display reference from the same capture as the instance ID.
    pub fn reference(&self) -> &str {
        match &self.details {
            Details::PlacedRevisionState { finding, .. } => &finding.reference,
            Details::AssessmentDiagnostic { reference, .. } => reference,
        }
    }

    /// The exact library item revision, never a label or the newest source revision.
    pub fn target(&self) -> &Key {
        match &self.details {
            Details::PlacedRevisionState { finding, .. } => &finding.revision,
            Details::AssessmentDiagnostic { target, .. } => target,
        }
    }

    /// The captured assessment, if one was adopted for this revision.
    pub fn assessment(&self) -> Option<&Assessment> {
        match &self.details {
            Details::PlacedRevisionState { assessment, .. } => Some(assessment),
            Details::AssessmentDiagnostic { assessment, .. } => assessment.as_ref(),
        }
    }
}

/// A disposable result; neither findings nor the routes to their targets are project records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub board: BoardTarget,
    pub warnings: Vec<Finding>,
}

/// Collect usage by stable part-instance identity, not reference text or schematic unit.
#[derive(Default)]
struct Usage<'a> {
    reference: &'a str,
    targets: BTreeMap<Key, BTreeSet<DependencyPath>>,
}

impl Usage<'_> {
    /// Attach an independent path without emitting another row for the same exact target.
    fn add(&mut self, target: Key, path: DependencyPath) {
        self.targets.entry(target).or_default().insert(path);
    }
}

/// Qualify a native revision with its kind; different kinds may share source IDs.
fn key(kind: Kind, library: &str, id: &str, revision: u32) -> Key {
    Key { kind, library: library.into(), id: id.into(), revision }
}

impl crate::Session {
    /// Capture the addressed board without scanning components or resolving library sources.
    pub fn lifecycle_job(&self, target: BoardTarget) -> Option<Job> {
        let snapshot = self.snapshot()?;
        let effective = snapshot.board_view(target)?.effective_rules();
        Some(Job::new(Source {
            fill_authority: snapshot.fill_authority(),
            fill_slot_stamp: None,
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            target,
            effective,
        }))
    }
}

type Scan = Pin<Box<dyn Future<Output = Option<Report>> + Send>>;

/// A captured advisory scan. Desktop hosts step it on a worker; web hosts can step it in
/// bounded frame slices. Discarding the job never publishes a partial report.
pub struct Job {
    source: Source,
    scan: Option<Scan>,
    completed: usize,
    total: usize,
    report: Option<Report>,
}

impl Job {
    /// Use the same board snapshot and revision as the operation that requested preflight.
    pub fn new(source: Source) -> Self {
        let snapshot = source.snapshot.clone();
        let target = source.target;
        let total = snapshot.components.len() + snapshot.board.footprints().len();
        let scan = Box::pin(async move { Some(scan(snapshot.board_view(target)?).await) });
        Self { source, scan: Some(scan), completed: 0, total, report: None }
    }

    /// Source, revision and opening that must still own the publication slot.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Settled scan units; the upper bound includes both sides of the ordered merge.
    pub fn progress(&self) -> Progress {
        Progress { stage: "Checking library lifecycle", completed: self.completed, total: self.total }
    }

    /// Spend at most one unit per component/placement pair, retained-only placement, or board-only
    /// placement.
    pub fn step(&mut self, budget: usize) -> bool {
        let Some(scan) = &mut self.scan else { return true };
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if let Poll::Ready(report) = scan.as_mut().poll(&mut cx) {
                self.report = report;
                self.scan = None;
                self.completed = self.total;
                return true;
            }
            self.completed += 1;
        }
        false
    }

    /// Consume the complete result exactly once.
    pub fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }
}

impl BoardView<'_> {
    /// Run the same scan to completion for synchronous engine callers.
    pub fn lifecycle_report(self) -> Report {
        let mut scan = pin!(scan(self));
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(report) = scan.as_mut().poll(&mut cx) {
                return report;
            }
        }
    }
}

/// Per-scan classification cache shared across schematic-owned, retained, and board-only entries.
struct Scanner<'a> {
    project: &'a crate::Project,
    assessments: BTreeMap<Key, Option<Assessment>>,
    warnings: Vec<Finding>,
}

impl<'a> Scanner<'a> {
    fn new(project: &'a crate::Project) -> Self {
        Self { project, assessments: BTreeMap::new(), warnings: Vec::new() }
    }

    /// Classify one exact target through the per-scan cache and record non-released findings.
    fn push(&mut self, instance: String, reference: &str, target: Key, paths: Vec<DependencyPath>) {
        // Use the full kind/library/item/revision key, including misses and released targets.
        let assessment = self.assessments.entry(target.clone()).or_insert_with(|| {
            #[cfg(test)]
            tests::CLASSIFICATIONS.with(|count| count.set(count.get() + 1));
            let pins = self.project.lifecycle();
            pins.assertion(&target).map(|pin| Assessment {
                assertion: pin.address.clone(),
                scheme: pin.scheme.clone(),
                state: pin.state.clone(),
                disposition: pins.disposition(&target),
            })
        });
        if assessment.as_ref().is_some_and(|pin| pin.disposition == Some(Disposition::Released)) {
            return;
        }
        let assessment = assessment.clone();
        let reference = reference.into();
        let severity = match assessment.as_ref().and_then(|pin| pin.disposition) {
            Some(Disposition::Draft) => Severity::Info,
            _ => Severity::Warning,
        };
        let details = match assessment {
            Some(assessment) if assessment.disposition.is_some() => {
                let finding = PlacedRevisionState::from_revision_state(
                    severity,
                    instance,
                    reference,
                    target,
                    assessment.state.clone(),
                    assessment.assertion.clone(),
                );
                Details::PlacedRevisionState { finding, assessment }
            }
            assessment => Details::AssessmentDiagnostic {
                severity,
                rule_id: if assessment.is_some() { "library.lifecycle.unavailable" } else { "library.lifecycle.unknown" },
                instance,
                reference,
                target,
                assessment,
            },
        };
        self.warnings.push(Finding { severity, paths, details });
    }
}

/// Merge the component and existing one-placement-per-instance index in stable ID order, then scan
/// board-only placements in ascending footprint ID order. This retains only one instance's path
/// set at a time, with at most five paths per instance.
async fn scan(view: BoardView<'_>) -> Report {
    let project = view.project();
    let board = &project.board;
    let mut parts = project.components.iter().peekable();
    let mut placed = board.by_component.iter().peekable();
    let mut scanner = Scanner::new(project);
    loop {
        let instance = match (parts.peek(), placed.peek()) {
            (Some((part, _)), Some((placed, _))) => **part.min(placed),
            (Some((id, _)), None) | (None, Some((id, _))) => **id,
            (None, None) => break,
        };
        let live = parts.next_if(|entry| *entry.0 == instance).map(|(_, part)| part);
        let footprint = placed.next_if(|entry| *entry.0 == instance).and_then(|(_, &index)| board.footprints().get(index));
        let mut usage = Usage::default();
        if let Some(part) = live.filter(|part| !part.metadata.attributes.exclude_from_board) {
            usage.reference = part.reference();
            let symbol = &part.definition;
            let symbol_key = key(Kind::Symbol, &symbol.library, &symbol.id, symbol.revision());
            if let Some(selection) = &part.part {
                let definition = &selection.resolved.definition;
                let part_key = key(Kind::Part, &definition.library, &definition.id, definition.revision);
                usage.add(part_key.clone(), DependencyPath::DesiredPart);
                usage.add(symbol_key, DependencyPath::DesiredPartSymbol { part: part_key });
            } else {
                usage.add(symbol_key, DependencyPath::DesiredSymbol);
            }
            if let Some(assignment) = project.package_assignments().get(&part.ordinal) {
                let target = key(Kind::Footprint, &assignment.library, &assignment.definition, assignment.definition_revision);
                let path = part.part.as_ref().and_then(|selection| {
                    let definition = &selection.resolved.definition;
                    let package = selection.package.as_ref()?;
                    let bound = &definition.packages.get(package)?.footprint;
                    (bound.library == target.library && bound.id == target.id && bound.revision == target.revision).then(|| {
                        let part = key(Kind::Part, &definition.library, &definition.id, definition.revision);
                        DependencyPath::DesiredPartPackage { part, package: package.clone() }
                    })
                });
                usage.add(target, path.unwrap_or(DependencyPath::DesiredFootprint));
            }
        }
        if let Some(footprint) = footprint {
            let historical = board.baseline.as_ref().and_then(|baseline| baseline.components.get(&instance));
            if usage.reference.is_empty() {
                usage.reference = historical.map(|record| record.reference.as_str()).or_else(|| live.map(|part| part.reference())).unwrap_or("");
            }
            if let Some(historical) = historical {
                usage.add(key(Kind::Symbol, &historical.library, &historical.definition, historical.revision), DependencyPath::AcceptedSymbol);
            }
            if let Some(library) = &footprint.library {
                usage.add(
                    key(Kind::Footprint, library, &footprint.definition, footprint.definition_revision),
                    DependencyPath::AcceptedFootprint { footprint: format!("footprint-{}", footprint.id) },
                );
            }
        }
        for (target, paths) in usage.targets {
            scanner.push(format!("component-{instance}"), usage.reference, target, paths.into_iter().collect());
        }
        yield_unit().await;
    }
    for footprint in board.footprints().iter().filter(|footprint| footprint.schematic_owner().is_none()) {
        if let Some(library) = &footprint.library {
            let placement = format!("footprint-{}", footprint.id);
            let target = key(Kind::Footprint, library, &footprint.definition, footprint.definition_revision);
            let reference = footprint.board_reference.as_deref().unwrap_or("");
            let paths = vec![DependencyPath::AcceptedFootprint { footprint: placement.clone() }];
            scanner.push(placement, reference, target, paths);
        }
        yield_unit().await;
    }
    Report { board: view.target, warnings: scanner.warnings }
}

#[cfg(test)]
mod tests;
