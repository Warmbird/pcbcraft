//! The shared electrical rules check (ERC): a fixed rule registry and its on-demand report.
//!
//! A run evaluates every registered rule, in registry order, on one immutable project snapshot
//! and stamps the result with that project's identity and revision. Running never changes the
//! project, its history or its revision. The session keeps the latest run so the schematic
//! editor and MCP read the same results; once the project changes, that run is reported as
//! stale and only a new run produces current results. The first rule reuses the existing
//! no-connect evaluator ([`Project::check_no_connects`]) unchanged, so its finding keys and the
//! `schematic.check_no_connects` response stay as they were. The second rule checks bus
//! names and bus entry assignments ([`Project::check_buses`]). The third rule reports
//! hierarchical labels on sheets without a parent sheet-symbol placement ([`hierarchy_pairing::check`]).
//! Two driver rules check undriven inputs and conflicting drivers. The last rule checks part footprints against pinned copies, built-ins and active libraries.

use crate::{CommandError, Project, Session, buses, library::sources::Catalog, no_connect};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub mod conflict_table;
pub mod footprint;
pub mod hierarchy_pairing;
pub mod multiply_driven;
mod net_pins;
pub mod undriven_input;
pub use conflict_table::{ConflictPair, ConflictSeverity, ConflictTable, ConnectionKind, DefaultCell};

/// Run every registered rule on the current revision and keep the result as the session's report.
pub const RUN: &str = "schematic.run_erc";
/// Read the session's latest report and whether it still matches the current revision.
pub const REPORT: &str = "schematic.erc_report";

/// One registered rule: a stable machine identity, a display title and its evaluator.
pub struct Rule {
    /// Stable rule identity; never reused for a different check.
    pub id: &'static str,
    /// Plain label for reports and the editor.
    pub title: &'static str,
    evaluate: fn(&Project, &Catalog, u64) -> RuleResult,
}

impl Rule {
    /// Evaluate only this rule on `project` against `libraries`, stamped with `revision`. Read-only.
    pub fn evaluate(&self, project: &Project, libraries: &Catalog, revision: u64) -> RuleResult {
        (self.evaluate)(project, libraries, revision)
    }
}

/// The no-connect rule. `schematic.check_no_connects` evaluates it alone through the registry.
pub const NO_CONNECT: Rule = Rule { id: "no_connect", title: "No-connect and unconnected pins", evaluate: no_connect_rule };

/// The bus rule: unnamed buses, buses whose labels disagree, and entries that reach no single
/// member of their bus.
pub const BUS: Rule = Rule { id: "bus", title: "Bus names and entries", evaluate: bus_rule };

/// The hierarchy pairing rule: unmatched hierarchical labels on sheets without a parent placement.
pub const HIERARCHY_PAIRING: Rule = Rule { id: "hierarchy_pairing", title: "Unmatched hierarchical labels", evaluate: hierarchy_pairing_rule };

/// Warn once per resolved net containing inputs but no driver.
pub const UNDRIVEN_INPUT: Rule = Rule { id: undriven_input::RULE_ID, title: "Undriven input nets", evaluate: undriven_input_rule };

/// Report conflicting physical drivers once per resolved net.
pub const MULTIPLY_DRIVEN: Rule = Rule { id: multiply_driven::RULE_ID, title: "Conflicting drivers", evaluate: multiply_driven_rule };

/// Check that every board-eligible placed part has an assigned footprint that resolves from
/// pinned copies, built-in definitions or active libraries.
pub const FOOTPRINT: Rule = Rule { id: "footprint", title: "Part footprints", evaluate: footprint_rule };

/// The registry, in evaluation and report order. Later rules append here.
static RULES: &[Rule] = &[NO_CONNECT, BUS, HIERARCHY_PAIRING, UNDRIVEN_INPUT, MULTIPLY_DRIVEN, FOOTPRINT];

/// Every registered rule, in the order a run evaluates and reports them.
pub fn rules() -> &'static [Rule] {
    RULES
}

/// Reuse the existing focused evaluator; its report, keys and limits are unchanged.
fn no_connect_rule(project: &Project, _libraries: &Catalog, revision: u64) -> RuleResult {
    RuleResult::NoConnectCheck(project.check_no_connects(revision))
}

/// Evaluate part footprint assignment and resolution.
fn footprint_rule(project: &Project, libraries: &Catalog, revision: u64) -> RuleResult {
    RuleResult::FootprintCheck(footprint::check(project, libraries, revision))
}

/// Evaluate every sheet's buses and entries; the revision is stamped by the report.
fn bus_rule(project: &Project, _libraries: &Catalog, _revision: u64) -> RuleResult {
    RuleResult::BusCheck(project.check_buses())
}

/// Report hierarchical labels on sheets without a parent placement across the project.
fn hierarchy_pairing_rule(project: &Project, _libraries: &Catalog, revision: u64) -> RuleResult {
    RuleResult::HierarchyPairing(hierarchy_pairing::check(project, revision))
}

fn undriven_input_rule(project: &Project, _libraries: &Catalog, revision: u64) -> RuleResult {
    RuleResult::UndrivenInputCheck(undriven_input::check(project, revision))
}

fn multiply_driven_rule(project: &Project, _libraries: &Catalog, revision: u64) -> RuleResult {
    RuleResult::MultiplyDrivenCheck(multiply_driven::check(project, revision))
}

/// The output of one rule, in that rule's existing result shape.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleResult {
    /// The no-connect evaluator's report, exactly as `schematic.check_no_connects` returns it.
    NoConnectCheck(no_connect::Report),
    /// The bus rule's findings.
    BusCheck(buses::Report),
    /// Unmatched hierarchical label findings for sheets without a parent placement.
    HierarchyPairing(hierarchy_pairing::Report),
    /// Input nets without a driving terminal.
    UndrivenInputCheck(undriven_input::Report),
    /// Conflicting physical drivers.
    MultiplyDrivenCheck(multiply_driven::Report),
    /// Missing or unresolved part footprints.
    FootprintCheck(footprint::Report),
}

impl RuleResult {
    /// Exact finding count for this rule, including findings beyond the detailed list.
    pub fn total_findings(&self) -> usize {
        match self {
            Self::NoConnectCheck(report) => report.total_findings,
            Self::BusCheck(report) => report.total_findings,
            Self::HierarchyPairing(report) => report.total_findings,
            Self::UndrivenInputCheck(report) => report.total_findings,
            Self::MultiplyDrivenCheck(report) => report.total_findings,
            Self::FootprintCheck(report) => report.total_findings,
        }
    }

    /// How many of [`Self::total_findings`] are errors rather than warnings, including findings
    /// beyond the detailed list. Every unmatched hierarchical label is an error.
    pub fn total_errors(&self) -> usize {
        match self {
            Self::NoConnectCheck(report) => report.total_errors,
            Self::BusCheck(report) => report.total_errors,
            Self::HierarchyPairing(report) => report.total_findings,
            Self::UndrivenInputCheck(_) => 0,
            Self::MultiplyDrivenCheck(report) => report.total_errors,
            Self::FootprintCheck(report) => report.total_findings,
        }
    }

    /// Whether the detailed lists omit findings or markers that the totals count.
    pub fn truncated(&self) -> bool {
        match self {
            Self::NoConnectCheck(report) => report.truncated,
            Self::BusCheck(report) => report.truncated,
            Self::HierarchyPairing(report) => report.truncated,
            Self::UndrivenInputCheck(report) => report.truncated,
            Self::MultiplyDrivenCheck(report) => report.truncated,
            Self::FootprintCheck(report) => report.truncated,
        }
    }

    /// This result as the no-connect report, when it is the no-connect rule's result.
    pub fn no_connect(&self) -> Option<&no_connect::Report> {
        match self {
            Self::NoConnectCheck(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the bus report, when it is the bus rule's result.
    pub fn bus(&self) -> Option<&buses::Report> {
        match self {
            Self::BusCheck(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the hierarchy pairing report, when it is that rule's result.
    pub fn hierarchy_pairing(&self) -> Option<&hierarchy_pairing::Report> {
        match self {
            Self::HierarchyPairing(report) => Some(report),
            _ => None,
        }
    }

    /// Return the driver contention report for this rule only.
    pub fn multiply_driven(&self) -> Option<&multiply_driven::Report> {
        match self {
            Self::MultiplyDrivenCheck(report) => Some(report),
            _ => None,
        }
    }

    /// Return the undriven-input report for this rule only.
    pub fn undriven_input(&self) -> Option<&undriven_input::Report> {
        match self {
            Self::UndrivenInputCheck(report) => Some(report),
            _ => None,
        }
    }

    /// This result as the footprint report, when it is the footprint rule's result.
    pub fn footprint(&self) -> Option<&footprint::Report> {
        match self {
            Self::FootprintCheck(report) => Some(report),
            _ => None,
        }
    }
}

/// One rule's entry in a report.
#[derive(Clone, Debug, Serialize)]
pub struct RuleRun {
    pub rule: &'static str,
    pub title: &'static str,
    pub total_findings: usize,
    pub truncated: bool,
    pub result: RuleResult,
}

/// One on-demand run over a single project snapshot. Two runs on the same revision serialize
/// to identical bytes: rules follow registry order and each rule orders its own findings.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub rules: Vec<RuleRun>,
    pub total_findings: usize,
}

/// Whether a report describes the project as it is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The report ran on the current project and revision.
    Current,
    /// The project changed after the run; its findings must not be used until a rerun.
    Stale,
}

impl Report {
    /// Current only for the same project at the same revision. Session revisions never repeat,
    /// so a project edit, or an Undo or Redo of one, after the run always makes it stale.
    pub fn status(&self, project: uuid::Uuid, revision: u64) -> Status {
        if self.project == project && self.revision == revision { Status::Current } else { Status::Stale }
    }

    /// How many findings of every rule are errors; the rest of `total_findings` are warnings.
    pub fn total_errors(&self) -> usize {
        self.rules.iter().map(|run| run.result.total_errors()).sum()
    }

    /// The no-connect rule's report, which the schematic findings list navigates.
    pub fn no_connect(&self) -> Option<&no_connect::Report> {
        self.rules.iter().find_map(|run| run.result.no_connect())
    }

    /// The bus rule's report.
    pub fn bus(&self) -> Option<&buses::Report> {
        self.rules.iter().find_map(|run| run.result.bus())
    }

    /// The hierarchy pairing rule's report, which the schematic findings list navigates.
    pub fn hierarchy_pairing(&self) -> Option<&hierarchy_pairing::Report> {
        self.rules.iter().find_map(|run| run.result.hierarchy_pairing())
    }

    /// The driver contention report, if present in this run.
    pub fn multiply_driven(&self) -> Option<&multiply_driven::Report> {
        self.rules.iter().find_map(|run| run.result.multiply_driven())
    }

    /// The undriven-input rule's report, if present in this run.
    pub fn undriven_input(&self) -> Option<&undriven_input::Report> {
        self.rules.iter().find_map(|run| run.result.undriven_input())
    }

    /// The footprint rule's report, which lists missing or unresolved part footprints.
    pub fn footprint(&self) -> Option<&footprint::Report> {
        self.rules.iter().find_map(|run| run.result.footprint())
    }
}

/// Session-side cache pairing the immutable report with the library catalog generation it ran against.
#[derive(Clone, Debug)]
pub(crate) struct Cached {
    report: Arc<Report>,
    library_identity: Arc<()>,
    library_generation: u64,
}

/// Immutable project and library catalog authority captured when an ERC job starts.
/// A background result may publish only while [`Self::is_current`] still holds.
#[derive(Clone, Debug)]
pub struct Source {
    snapshot: Arc<Project>,
    session: Arc<()>,
    opening: u64,
    revision: u64,
    library_identity: Arc<()>,
    library_generation: u64,
}

impl Source {
    /// Revision of the project snapshot this ERC run evaluates.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// True only while `session` still holds the exact same opening, project snapshot,
    /// revision, and library catalog identity and generation.
    pub fn is_current(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && session.project.as_ref().is_some_and(|project| Arc::ptr_eq(&self.snapshot, project))
            && Arc::ptr_eq(&self.library_identity, &session.libraries.cache_identity())
            && self.library_generation == session.libraries.generation()
    }
}

/// Bounded progress snapshot for interactive ERC scheduling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub stage: &'static str,
    pub completed: usize,
    pub total: usize,
}

/// Resumable ERC evaluation over one immutable project and catalog snapshot.
/// Reports every registered rule in registry order and emits bytes identical to [`run`].
pub struct RunJob {
    source: Source,
    phase: u8,
    no_connect: no_connect::CheckJob,
    footprint: footprint::CheckJob,
    no_connect_report: Option<no_connect::Report>,
    report: Option<Report>,
}

impl RunJob {
    /// Immutable project and catalog authority captured when this job was created.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Coarse progress across all registered rules.
    pub fn progress(&self) -> Progress {
        let (nc_done, nc_total) = self.no_connect.progress();
        let (fp_done, fp_total) = self.footprint.progress();
        let total = (nc_total + fp_total).max(1);
        let completed = (nc_done + fp_done).min(total);
        let stage = match self.phase {
            0 => NO_CONNECT.title,
            1 => FOOTPRINT.title,
            _ => "Finishing electrical rules check",
        };
        Progress { stage, completed, total }
    }

    /// Advance no-connect or footprint work by `budget` units (at least one). Yield once
    /// more before finalization so callers can cancel by dropping the job. The final call
    /// ignores `budget`: bus entries can initialize the entire named connectivity graph,
    /// hierarchy pairing sorts unmatched labels, and driver checks scan the nets. None yields.
    pub fn step(&mut self, budget: usize) -> bool {
        let budget = budget.max(1);
        match self.phase {
            0 => {
                if self.no_connect.step(budget) {
                    self.no_connect_report = self.no_connect.take_report();
                    self.phase = 1;
                }
                false
            }
            1 => {
                if self.footprint.step(budget) {
                    self.phase = 2;
                }
                false
            }
            2 => {
                if let (Some(nc), Some(fp)) = (self.no_connect_report.take(), self.footprint.take_report()) {
                    let project = &self.source.snapshot;
                    let bus = project.check_buses();
                    let pairing = hierarchy_pairing::check(project, self.source.revision);
                    let inputs = undriven_input::check(project, self.source.revision);
                    let drivers = multiply_driven::check(project, self.source.revision);
                    let rules = vec![
                        RuleRun {
                            rule: NO_CONNECT.id,
                            title: NO_CONNECT.title,
                            total_findings: nc.total_findings,
                            truncated: nc.truncated,
                            result: RuleResult::NoConnectCheck(nc),
                        },
                        RuleRun {
                            rule: BUS.id,
                            title: BUS.title,
                            total_findings: bus.total_findings,
                            truncated: bus.truncated,
                            result: RuleResult::BusCheck(bus),
                        },
                        RuleRun {
                            rule: HIERARCHY_PAIRING.id,
                            title: HIERARCHY_PAIRING.title,
                            total_findings: pairing.total_findings,
                            truncated: pairing.truncated,
                            result: RuleResult::HierarchyPairing(pairing),
                        },
                        RuleRun {
                            rule: UNDRIVEN_INPUT.id,
                            title: UNDRIVEN_INPUT.title,
                            total_findings: inputs.total_findings,
                            truncated: inputs.truncated,
                            result: RuleResult::UndrivenInputCheck(inputs),
                        },
                        RuleRun {
                            rule: MULTIPLY_DRIVEN.id,
                            title: MULTIPLY_DRIVEN.title,
                            total_findings: drivers.total_findings,
                            truncated: drivers.truncated,
                            result: RuleResult::MultiplyDrivenCheck(drivers),
                        },
                        RuleRun {
                            rule: FOOTPRINT.id,
                            title: FOOTPRINT.title,
                            total_findings: fp.total_findings,
                            truncated: fp.truncated,
                            result: RuleResult::FootprintCheck(fp),
                        },
                    ];
                    let total_findings = rules.iter().map(|run| run.total_findings).sum();
                    self.report = Some(Report { project: self.source.snapshot.id(), revision: self.source.revision, rules, total_findings });
                }
                self.phase = 3;
                true
            }
            _ => true,
        }
    }

    /// Take the completed report once [`Self::step`] has returned `true`.
    pub fn take_report(&mut self) -> Option<Report> {
        self.report.take()
    }
}

/// Evaluate every registered rule on `project` against `libraries`, stamped with `revision`. Read-only.
pub fn run(project: &Project, libraries: &Catalog, revision: u64) -> Report {
    let rules = RULES
        .iter()
        .map(|rule| {
            let result = rule.evaluate(project, libraries, revision);
            RuleRun { rule: rule.id, title: rule.title, total_findings: result.total_findings(), truncated: result.truncated(), result }
        })
        .collect::<Vec<_>>();
    let total_findings = rules.iter().map(|run| run.total_findings).sum();
    Report { project: project.id(), revision, rules, total_findings }
}

impl Session {
    /// The latest report of this project and its status against the current revision and
    /// libraries, if any. Opening, creating, importing or undoing into another project hides any
    /// other project's report as not run; edits to the same project or library changes keep its
    /// last run as stale.
    pub fn erc_report(&self) -> Option<(Arc<Report>, Status)> {
        let cached = self.erc.as_ref()?;
        let project = self.project()?;
        if cached.report.project != project.id() {
            return None;
        }
        let status = if cached.report.status(project.id(), self.revision()) == Status::Current
            && Arc::ptr_eq(&cached.library_identity, &self.libraries.cache_identity())
            && cached.library_generation == self.libraries.generation()
        {
            Status::Current
        } else {
            Status::Stale
        };
        Some((cached.report.clone(), status))
    }

    /// Capture the current immutable project and catalog snapshots in O(1). Callers can
    /// cancel between steps, not during synchronous bus, hierarchy and driver finalization (see
    /// [`RunJob::step`]). Never mutates authored project data, history or revision.
    pub fn erc_run_job(&self) -> Result<RunJob, CommandError> {
        self.open_project()?;
        let snapshot = self.project.clone().ok_or_else(|| CommandError::Unavailable("No open project".into()))?;
        let libraries = self.libraries.clone();
        let revision = self.revision();
        let source = Source {
            snapshot: snapshot.clone(),
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision,
            library_identity: libraries.cache_identity(),
            library_generation: libraries.generation(),
        };
        Ok(RunJob {
            source,
            phase: 0,
            no_connect: no_connect::CheckJob::new(snapshot.clone(), revision),
            footprint: footprint::CheckJob::new(snapshot, libraries, revision),
            no_connect_report: None,
            report: None,
        })
    }

    /// Publish a completed background ERC report only while its captured project and library
    /// authority remain current. Returns `false` and leaves the session cache untouched if any
    /// edit, reopen, undo/redo or library change intervened.
    pub fn publish_erc_report(&mut self, source: &Source, report: Report) -> bool {
        if !source.is_current(self) {
            return false;
        }
        self.erc = Some(Cached {
            report: Arc::new(report),
            library_identity: source.library_identity.clone(),
            library_generation: source.library_generation,
        });
        true
    }

    /// Run the registry on the current revision and libraries and keep the result. Changes no
    /// project state, history or revision; the caller has already checked scope and parameters.
    pub(crate) fn run_erc(&mut self) -> Result<(), CommandError> {
        let report = run(self.open_project()?, &self.libraries, self.revision());
        self.erc = Some(Cached {
            report: Arc::new(report),
            library_identity: self.libraries.cache_identity(),
            library_generation: self.libraries.generation(),
        });
        Ok(())
    }

    /// Answer both ERC commands from the kept report. Only a current report carries findings;
    /// a stale one names the revision it ran on and the rerun command, and nothing else.
    pub(crate) fn erc_reply(&self) -> Result<Value, CommandError> {
        self.open_project()?;
        Ok(match self.erc_report() {
            None => json!({"revision": self.revision(), "status": "not_run", "rerun": RUN}),
            Some((report, Status::Stale)) => {
                json!({"revision": self.revision(), "status": Status::Stale, "report_revision": report.revision, "rerun": RUN})
            }
            Some((report, Status::Current)) => json!({"revision": self.revision(), "status": Status::Current, "erc_report": report}),
        })
    }
}

#[cfg(test)]
mod tests;
