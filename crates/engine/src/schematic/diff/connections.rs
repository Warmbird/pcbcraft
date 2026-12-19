use super::{ByteBudget, Diff, LIMIT_ERROR, MAX_REPORT_BYTES, MAX_REPORT_ROWS, Netlist, PartRow};
use crate::netlist::{
    self,
    compare::{Kind, Place, places},
};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ConnectionRow {
    pub component: String,
    pub reference: String,
    pub terminal: String,
    pub old: PinState,
    pub new: PinState,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PinState {
    Absent,
    Unplaced,
    Unconnected,
    Net { name: String, side: &'static str, index: usize },
}

impl PinState {
    fn display(&self) -> String {
        match self {
            Self::Absent => "(absent)".into(),
            Self::Unplaced => "(unplaced)".into(),
            Self::Unconnected => "(unconnected)".into(),
            Self::Net { name, side, index } => format!("{name:?} [{side} #{index}]"),
        }
    }
}

/// Each candidate identifies a net in the corresponding version's export.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct NetTie {
    pub old: PinState,
    pub new: PinState,
    pub other_old: Vec<PinState>,
    pub other_new: Vec<PinState>,
}

type Key<'a> = (&'a str, &'a str);

fn net(list: &Netlist, side: &'static str, index: usize) -> PinState {
    PinState::Net { name: list.nets[index].name.clone(), side, index }
}

// Index only addresses, not repeated copies of potentially long net names.
fn states(list: &Netlist, side: &'static str) -> impl Fn(Key<'_>) -> PinState {
    let locations = places(list);
    let pins: BTreeSet<_> =
        list.components.iter().flat_map(|part| part.terminals.iter().map(move |pin| (part.id.as_str(), pin.terminal.as_str()))).collect();
    move |key| match locations.get(&key) {
        Some(&Place::Net(index)) => net(list, side, index),
        Some(Place::Unconnected) => PinState::Unconnected,
        _ if pins.contains(&key) => PinState::Unplaced,
        _ => PinState::Absent,
    }
}

impl Diff {
    pub(super) fn compare_connections(&mut self, old: &mut Netlist, new: &mut Netlist) -> Result<(), String> {
        let mut bytes = ByteBudget(MAX_REPORT_BYTES - 1);
        serde_json::to_writer(&mut bytes, &self).map_err(|_| LIMIT_ERROR)?;
        let mut remaining = MAX_REPORT_ROWS - self.parts.len() - self.ambiguous.len();
        let excluded: BTreeSet<_> = self
            .ambiguous
            .iter()
            .filter_map(|row| match row {
                PartRow::Ambiguous { component, .. } => Some(component.as_str()),
                _ => None,
            })
            .collect();
        for list in [&mut *old, &mut *new] {
            list.components.retain(|p| !excluded.contains(p.id.as_str()));
            list.unconnected.retain(|p| !excluded.contains(p.part.as_str()));
            for net in &mut list.nets {
                net.terminals.retain(|p| !excluded.contains(p.part.as_str()));
            }
        }
        // The expected (design) side is NEW: gained means present only in NEW.
        let report = netlist::compare(new, old).map_err(|error| error.to_string())?;
        let mut changed = BTreeSet::new();
        for change in report.net_changes {
            for pin in change.gained.into_iter().chain(change.lost) {
                changed.insert((pin.part, pin.terminal));
            }
        }
        // Unpaired nets, open pins, unplaced units and terminal inventory changes
        // need not have a paired-net membership row.
        for row in report.differences {
            if matches!(row.kind, Kind::TerminalMoved | Kind::TerminalMissing | Kind::TerminalExtra)
                && let (Some(part), Some(pin)) = (row.part, row.terminal)
            {
                changed.insert((part, pin));
            }
        }
        let before = states(old, "old");
        let after = states(new, "new");
        let existing: BTreeSet<_> = old.components.iter().map(|p| p.id.as_str()).collect();
        for part in &new.components {
            let id = part.id.as_str();
            if !existing.contains(id) {
                continue;
            }
            for &key in changed.range((id, "")..).take_while(|key| key.0 == id) {
                let row = ConnectionRow {
                    component: part.id.clone(),
                    reference: part.reference.clone(),
                    terminal: key.1.into(),
                    old: before(key),
                    new: after(key),
                };
                append(&mut self.connections, row, &mut bytes, &mut remaining)?;
            }
        }
        for tie in report.overlap_ties {
            let row = NetTie {
                old: net(old, "old", tie.found),
                new: net(new, "new", tie.expected),
                other_old: tie.other_found.into_iter().map(|i| net(old, "old", i)).collect(),
                other_new: tie.other_expected.into_iter().map(|i| net(new, "new", i)).collect(),
            };
            append(&mut self.net_ties, row, &mut bytes, &mut remaining)?;
        }
        if self.to_text().len() > MAX_REPORT_BYTES {
            return Err(LIMIT_ERROR.into());
        }
        Ok(())
    }

    pub(super) fn write_connections(&self, text: &mut String) {
        for row in &self.connections {
            text.push_str(&format!(
                "Connection {:<8} {:<14} Pin {}: {} -> {}\n",
                row.reference,
                row.component,
                row.terminal,
                row.old.display(),
                row.new.display()
            ));
        }
    }

    pub(super) fn write_ties(&self, text: &mut String) {
        for tie in &self.net_ties {
            let alternatives = tie.other_old.iter().chain(&tie.other_new).map(PinState::display).collect::<Vec<_>>();
            text.push_str(&format!(
                "Ambiguous net pairing: {} -> {}; equal overlap: {}\n",
                tie.old.display(),
                tie.new.display(),
                alternatives.join(", ")
            ));
        }
    }
}

fn append<T: Serialize>(rows: &mut Vec<T>, row: T, bytes: &mut ByteBudget, remaining: &mut usize) -> Result<(), String> {
    *remaining = remaining.checked_sub(1).ok_or(LIMIT_ERROR)?;
    bytes.0 = bytes.0.checked_sub(usize::from(!rows.is_empty())).ok_or(LIMIT_ERROR)?;
    serde_json::to_writer(bytes, &row).map_err(|_| LIMIT_ERROR)?;
    rows.push(row);
    Ok(())
}
