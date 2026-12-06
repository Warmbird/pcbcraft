//! Net name conflicts: one connected net that carries more than one authored name.
//!
//! Connectivity picks the UTF-8 bytewise smallest name (see `docs/schematic/net-labels.md`).
//! This rule reports conflicts without changing the net's name or connectivity. It counts
//! local and global text labels and definition-declared power terminals. A hierarchical
//! interface name can still win in the graph without counting as a conflict name.

use crate::{
    Project, SheetTarget,
    net_labels::Style,
    schematic::{Connectivity, Point, WireEndpoint},
};
use serde::Serialize;
use std::collections::BTreeMap;

/// Finding rule for a net with two or more different authored names.
pub const MULTIPLE_NAMES: &str = "multiple_net_names";
/// How the connectivity graph picks the underlying name for a net's display.
pub const RESOLUTION: &str = "bytewise_smallest_name";
/// Detailed findings kept per report; the totals still count every finding.
pub(super) const MAX_FINDINGS: usize = 256;
/// Distinct names listed per finding.
pub(super) const MAX_NAMES: usize = 64;
/// Placements listed per name.
const MAX_PLACEMENTS: usize = 16;

/// Where an authored name comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A sheet-scoped text label.
    Local,
    /// A global text label.
    Global,
    /// A power symbol's declared terminal, named by the component's Value.
    Power,
}

/// One drawing of an authored name: its sheet, object and electrical anchor.
#[derive(Clone, Debug, Serialize)]
pub struct Placement {
    pub source: Source,
    pub sheet: SheetTarget,
    /// The net label (`net-label-N`) or power symbol identity to select.
    pub object: String,
    pub at: Point,
}

/// One authored name on the net and where it is placed.
#[derive(Clone, Debug, Serialize)]
pub struct NameUse {
    pub name: String,
    pub placements: Vec<Placement>,
    pub total_placements: usize,
}

/// A net with more than one authored name. Keys use the net's qualified display name, which
/// is unique in the project, never report ordering.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    /// The net's qualified display name, as the Net Inspector shows it.
    pub net: String,
    /// The name connectivity chose for the net, before display qualification.
    pub resolved_name: String,
    /// The rule that chose `resolved_name`.
    pub resolution: &'static str,
    pub names: Vec<NameUse>,
    pub total_names: usize,
}

/// The net-name rule's results, in key order.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    /// Whether any list (findings, names or placements) omits entries its total counts.
    pub truncated: bool,
}

/// Every authored name anchor in the project, keyed by its graph endpoint. Labels and power
/// terminals are read sheet by sheet so each placement keeps its own sheet address.
pub(super) fn authored_names(project: &Project) -> BTreeMap<WireEndpoint, (String, Placement)> {
    let mut names = BTreeMap::new();
    for sheet in project.sheets() {
        let Some(own) = project.for_sheet(sheet.target) else { continue };
        for label in own.net_labels() {
            let source = match label.style {
                Style::Local => Source::Local,
                Style::Global => Source::Global,
                Style::Bus => continue,
            };
            let placement = Placement { source, sheet: sheet.target, object: label.object_id(), at: label.at };
            names.insert(WireEndpoint::NetLabel(label.id), (label.name.clone(), placement));
        }
        for (end, name, at) in own.power_terminals() {
            let WireEndpoint::Terminal(terminal) = end else { continue };
            let Some(symbol) = own.terminal_symbol(terminal) else { continue };
            let placement = Placement { source: Source::Power, sheet: sheet.target, object: symbol.id(), at };
            names.insert(end, (name.to_owned(), placement));
        }
    }
    names
}

/// One name's placements in a fixed order (source, sheet, then y, x and object), cut to the
/// placement bound; `truncated` is set when the cut drops any.
pub(super) fn name_use(name: &str, mut placements: Vec<&Placement>, truncated: &mut bool) -> NameUse {
    placements
        .sort_by(|a, b| (a.source, a.sheet.id(), a.at.y_nm, a.at.x_nm, &a.object).cmp(&(b.source, b.sheet.id(), b.at.y_nm, b.at.x_nm, &b.object)));
    let total_placements = placements.len();
    *truncated |= total_placements > MAX_PLACEMENTS;
    NameUse { name: name.to_owned(), placements: placements.into_iter().take(MAX_PLACEMENTS).cloned().collect(), total_placements }
}

/// Report every net of `graph` whose authored names differ, sorted by key. Nets with one
/// name, or only port names, are skipped. Read-only; lists are bounded and `truncated` says
/// when any list was cut.
fn evaluate(project: &Project, graph: &Connectivity) -> Report {
    let anchors = authored_names(project);
    let mut findings = Vec::new();
    let mut truncated = false;
    for index in 0..graph.nets.len() {
        let mut uses = BTreeMap::<&str, Vec<&Placement>>::new();
        for end in graph.endpoints(index) {
            if let Some((name, placement)) = anchors.get(&end) {
                uses.entry(name.as_str()).or_default().push(placement);
            }
        }
        if uses.len() < 2 {
            continue;
        }
        let total_names = uses.len();
        let names = uses.into_iter().take(MAX_NAMES).map(|(name, placements)| name_use(name, placements, &mut truncated)).collect::<Vec<_>>();
        truncated |= total_names > names.len();
        let resolved_name = graph.net_names(index).first().cloned().unwrap_or_default();
        let net = graph.display_names.get(index).cloned().flatten().unwrap_or_else(|| resolved_name.clone());
        findings.push(Finding {
            key: format!("{MULTIPLE_NAMES}/{}", crate::nets::display::token(&net)),
            rule: MULTIPLE_NAMES,
            severity: "warning",
            net,
            resolved_name,
            resolution: RESOLUTION,
            names,
            total_names,
        });
    }
    findings.sort_by(|a, b| a.key.cmp(&b.key));
    let total_findings = findings.len();
    truncated |= total_findings > MAX_FINDINGS;
    findings.truncate(MAX_FINDINGS);
    Report { findings, total_findings, truncated }
}

impl Project {
    /// Report nets that carry more than one authored name, over the whole project. The
    /// display name connectivity resolved is reported with each finding and left unchanged.
    pub fn check_net_names(&self) -> Report {
        evaluate(self, self.borrowed_electrical_connectivity())
    }
}

#[cfg(test)]
mod tests;
