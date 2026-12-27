//! Part-to-footprint ERC: verify every board-eligible placed part has a footprint assigned
//! and that the assigned footprint can be resolved from the project's pinned copies, bundled
//! built-in footprints, or the active library catalog.
//!
//! Checking is strictly read-only: it never modifies project data, history, revision or
//! library state. Findings use stable machine keys (`<rule>/<part>`) and deterministic
//! component-ID ordering so two runs on the same revision and library catalog serialize to
//! identical bytes.

use super::waivers::{self, Screen};
use crate::{
    PartInstance, Project, SheetTarget,
    board::{FOOTPRINT_DEFINITION, FOOTPRINT_REVISION, assignment::Assignment},
    library::sources::Catalog,
    schematic::Point,
};
use serde::Serialize;
use std::{collections::BTreeMap, ops::Bound, sync::Arc};

/// Bound detailed query allocation independently of total component count.
const MAX_FINDINGS: usize = 256;

/// One current drawing of a placed part unit, suitable for navigation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Appearance {
    pub sheet: SheetTarget,
    pub symbol: String,
    pub at: Point,
}

/// The assigned footprint identity that could not be resolved from pinned copies, built-ins,
/// or active libraries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FootprintRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
    pub definition: String,
    pub revision: u32,
}

impl FootprintRef {
    /// Plain footprint label for editor rows.
    pub fn display_name(&self) -> String {
        match &self.library {
            Some(library) => format!("{library}/{} (r{})", self.definition, self.revision),
            None => format!("{} (r{})", self.definition, self.revision),
        }
    }
}

/// Logical identity of the placed part a footprint finding belongs to.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Target {
    pub part: String,
    pub reference: String,
}

/// One part-footprint finding. Keys use rule and stable logical identity, never report ordering.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub target: Target,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footprint: Option<FootprintRef>,
    pub appearances: Vec<Appearance>,
}

/// Snapshot-qualified part-footprint results.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

impl Report {
    /// Count every finding while retaining a bounded detailed prefix for UI/MCP consumers.
    fn finding(&mut self, rule: &'static str, target: Target, footprint: Option<FootprintRef>, appearances: Vec<Appearance>) {
        self.total_findings += 1;
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(Finding { key: format!("{rule}/{}", target.part), rule, severity: "error", target, footprint, appearances });
        }
        self.truncated = self.total_findings > self.findings.len();
    }

    /// Count one finding beyond [`MAX_FINDINGS`] without allocating detailed fields.
    fn record_truncated(&mut self) {
        self.total_findings += 1;
        self.truncated = self.total_findings > self.findings.len();
    }
}

/// Resolved footprint assignment on a placed part, before checking footprint availability.
enum Assigned<'a> {
    None,
    Catalog { library: &'a str, definition: &'a str, revision: u32 },
    Legacy { definition: &'a str, revision: u32 },
}

/// Resolve a catalog-qualified footprint identity in the same order as `pcb.assign_footprint`:
/// the project's pinned copy first, then bundled built-in definitions, then the active library catalog.
fn is_footprint_resolved(project: &Project, libraries: &Catalog, library: &str, definition: &str, revision: u32) -> bool {
    let key = (library.to_owned(), definition.to_owned(), revision);
    project.assignment_definition(&key).is_some()
        || crate::board::definition::basic_components(definition).is_some_and(|d| d.key() == key)
        || libraries.footprint(library, definition, revision).is_some()
}

/// Materialize owned appearances only for retained findings within [`MAX_FINDINGS`].
fn materialize_appearances(project: &Project, units: &[(usize, usize)]) -> Vec<Appearance> {
    let project_id = project.id();
    units
        .iter()
        .filter_map(|&(sheet_index, symbol_index)| {
            let sheet = project.sheets.get(sheet_index)?;
            let symbol = sheet.symbols.get(symbol_index)?;
            Some(Appearance { sheet: SheetTarget { project: project_id, sheet: sheet.sheet_id }, symbol: symbol.id(), at: symbol.position })
        })
        .collect()
}

/// Evaluate one logical component's footprint assignment and resolution.
/// Shared by [`screen`] and [`CheckJob`] so synchronous and resumable runs emit identical bytes.
fn check_component(
    project: &Project,
    libraries: &Catalog,
    assignments: &BTreeMap<u64, Assignment>,
    part: &PartInstance,
    units: &[(usize, usize)],
    report: &mut Report,
    screen: &mut Screen,
) {
    if part.metadata.attributes.exclude_from_board || units.is_empty() {
        return;
    }
    let assigned = if let Some(assignment) = assignments.get(&part.ordinal) {
        Assigned::Catalog { library: &assignment.library, definition: &assignment.definition, revision: assignment.definition_revision }
    } else if let Some(placed) = project.board.footprint_for_part_instance(part.ordinal) {
        match placed.library.as_deref() {
            Some(library) => Assigned::Catalog { library, definition: &placed.definition, revision: placed.definition_revision },
            None => Assigned::Legacy { definition: &placed.definition, revision: placed.definition_revision },
        }
    } else {
        Assigned::None
    };

    let (rule, footprint, circuit): (&'static str, Option<FootprintRef>, Vec<String>) = match assigned {
        Assigned::None => ("missing_footprint", None, vec!["missing_footprint".into()]),
        Assigned::Catalog { library, definition, revision } => {
            if is_footprint_resolved(project, libraries, library, definition, revision) {
                return;
            }
            (
                "footprint_not_found",
                Some(FootprintRef { library: Some(library.to_owned()), definition: definition.to_owned(), revision }),
                vec![library.to_owned(), definition.to_owned(), revision.to_string()],
            )
        }
        Assigned::Legacy { definition, revision } => {
            if definition == FOOTPRINT_DEFINITION && revision == FOOTPRINT_REVISION {
                return;
            }
            (
                "footprint_not_found",
                Some(FootprintRef { library: None, definition: definition.to_owned(), revision }),
                vec![String::new(), definition.to_owned(), revision.to_string()],
            )
        }
    };

    let listed = report.findings.len() < MAX_FINDINGS;
    if !listed && !screen.watches() {
        report.record_truncated();
        return;
    }
    let part_id = part.id();
    let key = format!("{rule}/{part_id}");
    if screen.covers(
        &key,
        None,
        || circuit,
        || {
            let target = Target { part: part_id.clone(), reference: part.reference().to_owned() };
            let appearances = materialize_appearances(project, units);
            waivers::Finding::Footprint(Finding { key: key.clone(), rule, severity: "error", target, footprint: footprint.clone(), appearances })
        },
    ) {
        return;
    }
    if listed {
        let target = Target { part: part_id, reference: part.reference().to_owned() };
        let appearances = materialize_appearances(project, units);
        report.finding(rule, target, footprint, appearances);
    } else {
        report.record_truncated();
    }
}

/// Check every board-eligible placed part in `project` against `libraries`, stamped with `revision`,
/// leaving out findings `screen` covers.
pub(crate) fn screen(project: &Project, libraries: &Catalog, revision: u64, screen: &mut Screen) -> Report {
    let mut appearances_by_component: BTreeMap<u64, Vec<(usize, usize)>> = BTreeMap::new();
    for (sheet_index, sheet) in project.sheets.iter().enumerate() {
        for (symbol_index, symbol) in sheet.symbols.iter().enumerate() {
            appearances_by_component.entry(symbol.component).or_default().push((sheet_index, symbol_index));
        }
    }

    let assignments = project.package_assignments();
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };

    for part in project.components() {
        let Some(units) = appearances_by_component.remove(&part.ordinal) else { continue };
        check_component(project, libraries, assignments, part, &units, &mut report, screen);
    }

    report
}

/// Resumable, bounded part-footprint evaluation over immutable project and catalog snapshots.
pub(crate) struct CheckJob {
    project: Arc<Project>,
    pub(super) libraries: Arc<Catalog>,
    phase: u8,
    sheet_index: usize,
    symbol_index: usize,
    appearances_by_component: BTreeMap<u64, Vec<(usize, usize)>>,
    last_component: Option<u64>,
    completed: usize,
    total: usize,
    report: Option<Report>,
}

impl CheckJob {
    pub(crate) fn new(project: Arc<Project>, libraries: Arc<Catalog>, revision: u64) -> Self {
        let total = project.sheets.iter().map(|sheet| sheet.symbols.len() + 1).sum::<usize>() + project.components.len();
        let report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };
        Self {
            project,
            libraries,
            phase: 0,
            sheet_index: 0,
            symbol_index: 0,
            appearances_by_component: BTreeMap::new(),
            last_component: None,
            completed: 0,
            total,
            report: Some(report),
        }
    }

    pub(crate) fn progress(&self) -> (usize, usize) {
        (self.completed.min(self.total), self.total)
    }

    pub(crate) fn step(&mut self, budget: usize, screen: &mut Screen) -> bool {
        let budget = budget.max(1);
        match self.phase {
            0 => {
                let mut remaining = budget;
                while remaining > 0 && self.sheet_index < self.project.sheets.len() {
                    let symbols = &self.project.sheets[self.sheet_index].symbols;
                    if self.symbol_index < symbols.len() {
                        let end = self.symbol_index.saturating_add(remaining).min(symbols.len());
                        for (offset, symbol) in symbols[self.symbol_index..end].iter().enumerate() {
                            self.appearances_by_component.entry(symbol.component).or_default().push((self.sheet_index, self.symbol_index + offset));
                        }
                        let processed = end - self.symbol_index;
                        self.symbol_index = end;
                        self.completed += processed;
                        remaining -= processed;
                        continue;
                    }
                    self.sheet_index += 1;
                    self.symbol_index = 0;
                    self.completed += 1;
                    remaining -= 1;
                }
                if self.sheet_index >= self.project.sheets.len() {
                    self.phase = 1;
                }
                false
            }
            1 => {
                let Some(report) = self.report.as_mut() else {
                    self.phase = 2;
                    return true;
                };
                let assignments = self.project.package_assignments();
                let range = match self.last_component {
                    None => self.project.components.range(..),
                    Some(last) => self.project.components.range((Bound::Excluded(last), Bound::Unbounded)),
                };
                let mut processed = 0;
                for (&ordinal, part) in range.take(budget) {
                    self.last_component = Some(ordinal);
                    processed += 1;
                    self.completed += 1;
                    if let Some(units) = self.appearances_by_component.remove(&ordinal) {
                        check_component(&self.project, &self.libraries, assignments, part, &units, report, screen);
                    }
                }
                let more = processed == budget
                    && self
                        .last_component
                        .is_some_and(|last| self.project.components.range((Bound::Excluded(last), Bound::Unbounded)).next().is_some());
                if !more {
                    self.phase = 2;
                    return true;
                }
                false
            }
            _ => true,
        }
    }

    pub(crate) fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }
}
