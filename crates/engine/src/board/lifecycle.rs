//! Board-scoped lifecycle warnings derived from exact project pins, not from a source check.

use super::view::{BoardTarget, BoardView};
use crate::library::{
    parts::Reference,
    sources::{
        Key, Kind,
        lifecycle::{Disposition, PlacedRevisionState},
    },
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// A board check or output preflight can advise but cannot prohibit an edit or export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Warning,
}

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

    /// The stable part-instance ID, including for physically retained use.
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

impl BoardView<'_> {
    /// Project desired and physically retained symbol/part/footprint usage without resolving
    /// geometry, reading a library source, or affecting DRC, the project revision or history.
    pub fn lifecycle_report(self) -> Report {
        let project = self.project();
        let mut uses = BTreeMap::<u64, Usage<'_>>::new();
        for part in project.components().filter(|part| project.component_is_board_eligible(part.ordinal)) {
            let usage = uses.entry(part.ordinal).or_default();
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
        for footprint in project.board.footprints() {
            let historical = project.board.baseline.as_ref().and_then(|baseline| baseline.components.get(&footprint.component));
            let live = project.components.get(&footprint.component);
            let usage = uses.entry(footprint.component).or_default();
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
        // A snapshot has one adopted assertion per exact target and one policy per exact scheme;
        // within it, (instance, target) therefore also partitions by assessment and policy.
        let assessments = project.lifecycle();
        let mut warnings = Vec::new();
        for (instance, usage) in uses {
            for (target, paths) in usage.targets {
                let disposition = assessments.disposition(&target);
                if disposition == Some(Disposition::Released) {
                    continue;
                }
                let assessment = assessments.assertion(&target).map(|pin| Assessment {
                    assertion: pin.address.clone(),
                    scheme: pin.scheme.clone(),
                    state: pin.state.clone(),
                    disposition,
                });
                let instance = format!("component-{instance}");
                let reference = usage.reference.into();
                let details = match assessment {
                    Some(assessment) if assessment.disposition.is_some() => {
                        let finding = PlacedRevisionState::from_revision_state(
                            instance,
                            reference,
                            target,
                            assessment.state.clone(),
                            assessment.assertion.clone(),
                        );
                        Details::PlacedRevisionState { finding, assessment }
                    }
                    assessment => Details::AssessmentDiagnostic {
                        rule_id: if assessment.is_some() { "library.lifecycle.unavailable" } else { "library.lifecycle.unknown" },
                        instance,
                        reference,
                        target,
                        assessment,
                    },
                };
                warnings.push(Finding { severity: Severity::Warning, paths: paths.into_iter().collect(), details });
            }
        }
        Report { board: self.target, warnings }
    }
}

#[cfg(test)]
mod tests;
