//! Part-to-footprint ERC: verify every board-eligible placed part has a footprint assigned
//! and that the assigned footprint exists in the active library catalog.
//!
//! Checking is strictly read-only: it never modifies project data, history, revision or
//! library state. Findings use stable machine keys (`<rule>/<part>`) and deterministic
//! component-ID ordering so two runs on the same revision and library catalog serialize to
//! identical bytes.

use crate::{
    Project, SheetTarget,
    board::{FOOTPRINT_DEFINITION, FOOTPRINT_REVISION},
    library::sources::Catalog,
    schematic::Point,
};
use serde::Serialize;
use std::collections::BTreeMap;

/// Bound detailed query allocation independently of total component count.
const MAX_FINDINGS: usize = 256;

/// One current drawing of a placed part unit, suitable for navigation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Appearance {
    pub sheet: SheetTarget,
    pub symbol: String,
    pub at: Point,
}

/// The assigned footprint identity that could not be resolved in the active libraries.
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
}

/// Resolved footprint assignment on a placed part, before checking library presence.
enum Assigned<'a> {
    None,
    Catalog { library: &'a str, definition: &'a str, revision: u32 },
    Legacy { definition: &'a str, revision: u32 },
}

/// Check every board-eligible placed part in `project` against `libraries`, stamped with `revision`.
pub(crate) fn check(project: &Project, libraries: &Catalog, revision: u64) -> Report {
    let mut appearances_by_component: BTreeMap<u64, Vec<Appearance>> = BTreeMap::new();
    for sheet in project.sheets.iter() {
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let Some(view) = project.for_sheet(target) else { continue };
        for symbol in view.symbols() {
            appearances_by_component.entry(symbol.component).or_default().push(Appearance {
                sheet: target,
                symbol: symbol.id(),
                at: symbol.position,
            });
        }
    }

    let assignments = project.package_assignments();
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };

    for part in project.components() {
        if !project.component_is_board_eligible(part.ordinal) {
            continue;
        }
        let appearances = appearances_by_component.remove(&part.ordinal).unwrap_or_default();
        if appearances.is_empty() {
            continue;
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

        let target = Target { part: part.id(), reference: part.reference().to_owned() };
        match assigned {
            Assigned::None => {
                report.finding("missing_footprint", target, None, appearances);
            }
            Assigned::Catalog { library, definition, revision } => {
                if libraries.footprint(library, definition, revision).is_none() {
                    report.finding(
                        "footprint_not_found",
                        target,
                        Some(FootprintRef { library: Some(library.to_owned()), definition: definition.to_owned(), revision }),
                        appearances,
                    );
                }
            }
            Assigned::Legacy { definition, revision } => {
                if definition != FOOTPRINT_DEFINITION || revision != FOOTPRINT_REVISION {
                    report.finding(
                        "footprint_not_found",
                        target,
                        Some(FootprintRef { library: None, definition: definition.to_owned(), revision }),
                        appearances,
                    );
                }
            }
        }
    }

    report
}
