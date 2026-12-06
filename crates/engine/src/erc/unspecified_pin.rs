//! Per-pin ERC rule reporting one "electrical type not set" warning for each connected
//! component pin whose effective electrical type is `unspecified`.
//!
//! Per issue #47, `unspecified` carries no pairwise warnings in the pin-conflict matrix.
//! Instead, each connected `unspecified` pin produces one warning here: never one per peer,
//! never one per part definition, and never for unconnected `unspecified` pins. Repeated
//! appearances of the same logical pin across units of a multi-unit part count once while
//! preserving every navigable appearance. Ordinary power symbols (whose definition declares
//! a power-behavior terminal) act as net labels rather than component pins and are skipped.

use crate::{
    Project,
    erc::ConflictSeverity,
    no_connect::{Appearance, Target},
    schematic::{ElectricalType, WireEndpoint},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Stable rule identity in the shared ERC registry.
pub const RULE_ID: &str = "unspecified_pin";
/// Maximum number of detailed findings retained in one report.
pub const MAX_FINDINGS: usize = 256;
/// Standard human-readable explanation carried by every connected `unspecified` pin warning.
pub const REASON: &str = "Connected pin electrical type is not set (unspecified).";

/// One connected component pin whose effective electrical type is `unspecified`.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    /// Stable finding key derived only from rule identity, part identity and terminal token:
    /// `unspecified_pin/<part>/<terminal>`.
    pub key: String,
    /// Stable rule identity (`"unspecified_pin"`).
    pub rule: &'static str,
    /// Warning severity (`"warning"`).
    pub severity: ConflictSeverity,
    /// Logical component pin target (`part` + `terminal`).
    pub target: Target,
    /// Current schematic reference designator of the owning part.
    pub reference: String,
    /// Effective pin name (respecting selected alternate pin functions), when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Persistent net UUID when the net registry assigns one; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_id: Option<Uuid>,
    /// Net display name (same name the Net Inspector and netlist show).
    pub net: String,
    /// Human-readable explanation of the warning.
    pub reason: &'static str,
    /// Every placed appearance of this logical pin, in deterministic sheet/symbol order.
    pub appearances: Vec<Appearance>,
}

/// Bounded report of connected component pins whose effective electrical type is `unspecified`.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    /// Detailed findings, ordered deterministically by logical pin and capped at [`MAX_FINDINGS`].
    pub findings: Vec<Finding>,
    /// Exact total number of connected `unspecified` pins across the project.
    pub total_findings: usize,
    /// Exact number of warning-severity findings across the project (equals `total_findings`).
    pub warning_count: usize,
    /// Whether `findings` omits findings counted in `total_findings`.
    pub truncated: bool,
}

impl Project {
    /// Evaluate the connected-unspecified-pin rule on this immutable project snapshot.
    ///
    /// A component pin counts as connected under the same external-connectivity rule as
    /// [`Project::check_no_connects`]: it belongs to a net with at least one attached wire
    /// endpoint or named contact (local/global/hierarchical label or power symbol). Bare pins,
    /// unmarked or no-connect-marked unconnected pins, repeated bare multi-unit appearances,
    /// and internal shared symbol contacts with no external wire or label yield no warning.
    /// Read-only and deterministic.
    pub fn check_unspecified_pins(&self, revision: u64) -> Report {
        let electrical = self.borrowed_electrical_connectivity();
        let mut wired_nets: Option<BTreeSet<usize>> = None;
        let mut unspecified_by_part: BTreeMap<u64, BTreeMap<&str, usize>> = BTreeMap::new();
        let mut connected: BTreeMap<(u64, usize), (usize, Vec<Appearance>)> = BTreeMap::new();

        for sheet in self.sheets() {
            let sheet_target = sheet.target;
            let Some(view) = self.for_sheet(sheet_target) else {
                continue;
            };
            for symbol in view.symbols() {
                let Some(part) = self.components.get(&symbol.component) else {
                    continue;
                };
                let power_terminal = symbol.definition.power_terminal();
                let unspecified = unspecified_by_part.entry(symbol.component).or_insert_with(|| {
                    part.definition
                        .pins()
                        .iter()
                        .enumerate()
                        .filter(|(_, pin)| self.effective_pin(part, pin).1 == ElectricalType::Unspecified)
                        .map(|(index, pin)| (pin.number.as_str(), index))
                        .collect()
                });
                if unspecified.is_empty() {
                    continue;
                }
                for (terminal, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                    if power_terminal == Some(terminal.number()) {
                        continue;
                    }
                    let Some(&pin_index) = unspecified.get(terminal.number()) else {
                        continue;
                    };
                    let Some(net_index) = electrical.net_index_for(terminal) else {
                        continue;
                    };
                    if electrical.net_names(net_index).is_empty() {
                        let wired = wired_nets.get_or_insert_with(|| {
                            self.sheets
                                .iter()
                                .flat_map(|sheet| sheet.wires.iter())
                                .flat_map(|wire| wire.endpoints())
                                .filter_map(|endpoint| match endpoint {
                                    WireEndpoint::Terminal(pin) => electrical.net_index_for(pin),
                                    _ => None,
                                })
                                .collect()
                        });
                        if !wired.contains(&net_index) {
                            continue;
                        }
                    }
                    let appearance = Appearance { sheet: sheet_target, symbol: symbol.id(), at };
                    connected.entry((symbol.component, pin_index)).or_insert_with(|| (net_index, Vec::new())).1.push(appearance);
                }
            }
        }

        let total_findings = connected.len();
        let mut findings = Vec::with_capacity(total_findings.min(MAX_FINDINGS));
        if !connected.is_empty() {
            let net_ids = self.persistent_net_ids().unwrap_or_default();
            for ((part_ordinal, pin_index), (net_index, appearances)) in connected.into_iter().take(MAX_FINDINGS) {
                let Some(part) = self.components.get(&part_ordinal) else {
                    continue;
                };
                let Some(pin) = part.definition.pins().get(pin_index) else {
                    continue;
                };
                let (name, _) = self.effective_pin(part, pin);
                let target = Target { part: part.id(), terminal: pin.number.clone() };
                findings.push(Finding {
                    key: format!("{RULE_ID}/{}/{}", target.part, target.terminal),
                    rule: RULE_ID,
                    severity: ConflictSeverity::Warning,
                    target,
                    reference: part.reference().to_owned(),
                    name: name.map(str::to_owned),
                    net_id: net_ids.get(net_index).copied().flatten(),
                    net: electrical.net_name(net_index),
                    reason: REASON,
                    appearances,
                });
            }
        }
        let truncated = total_findings > findings.len();
        Report { project: self.id(), revision, findings, total_findings, warning_count: total_findings, truncated }
    }
}

#[cfg(test)]
mod tests;
