//! Drain accumulated contacts into an owned finding without a board-sized final step.
use super::{Contacts, ShortNet, Violation};
use crate::{
    board::{
        drc::Kind,
        update::{Baseline, NetState, TerminalKey},
        view::BoardView,
    },
    schematic::Connectivity,
};
use std::{collections::BTreeSet, fmt::Write};

const PREFIX: &str = "Metal base connects intended nets ";

pub(in crate::board::drc) struct Preparation {
    contacts: Contacts,
    active: Option<NetRow>,
    finding: Option<Violation>,
    remaining: usize,
    completed: usize,
    message_size: usize,
    message_cursor: usize,
}

struct NetRow {
    row: ShortNet,
    pending: BTreeSet<TerminalKey>,
    legacy: NameSearch,
}

#[derive(Default)]
struct NameSearch {
    next: usize,
    best: Option<usize>,
}

impl NameSearch {
    /// Legacy net labels use the smallest authored alias, otherwise a frozen terminal label.
    fn candidates(state: &NetState) -> usize {
        if state.display_name.is_some() {
            0
        } else if state.names.is_empty() {
            state.terminals.len()
        } else {
            state.names.len()
        }
    }

    /// Compare at most one legacy candidate, then return the same display label as inspection.
    fn step(&mut self, baseline: &Baseline, state: &NetState) -> Option<String> {
        if let Some(label) = &state.display_name {
            return Some(label.clone());
        }
        if self.next < Self::candidates(state) {
            let i = self.next;
            let before_best = self.best.is_none_or(|best| {
                if state.names.is_empty() {
                    let key = |j: usize| state.terminals.get(j).map(|t| (t.component, t.terminal.len(), &t.terminal));
                    key(i) < key(best)
                } else {
                    state.names.get(i) < state.names.get(best)
                }
            });
            if before_best {
                self.best = Some(i);
            }
            self.next += 1;
            return None;
        }
        Some(if let Some(label) = self.best.and_then(|best| state.names.get(best)) {
            label.clone()
        } else {
            self.best
                .and_then(|best| state.terminals.get(best))
                .and_then(|key| {
                    baseline
                        .components
                        .get(&key.component)
                        .map(|part| format!("{}.{}", crate::nets::display::token(&part.reference), crate::nets::display::token(&key.terminal)))
                })
                .unwrap_or_else(|| "Unresolved net".into())
        })
    }
}

impl Preparation {
    /// Reserve item/net slots once so a single late push never copies the preceding rows.
    pub(in crate::board::drc) fn new(contacts: Contacts) -> Self {
        let nets = contacts.terminals.len();
        let items = contacts.items.len();
        let finding = contacts.at.filter(|_| nets >= 2).map(|at| Violation {
            kind: Kind::CoreShort,
            at,
            message: String::new(),
            items: Vec::with_capacity(items),
            nets: Vec::with_capacity(nets),
        });
        let remaining = items + contacts.terminal_count + nets * if finding.is_some() { 3 } else { 2 };
        Self { contacts, active: None, finding, remaining, completed: 0, message_size: PREFIX.len(), message_cursor: 0 }
    }

    /// Progress includes additional legacy candidates once their net row is reached.
    pub(in crate::board::drc) fn progress(&self) -> (usize, usize) {
        (self.completed, self.completed + self.remaining)
    }

    /// Consume at most `budget` items, terminals, net transitions, or message/name units.
    pub(in crate::board::drc) fn step(&mut self, view: BoardView<'_>, budget: usize) -> bool {
        let project = view.project();
        let baseline = project.board.baseline.as_deref();
        let graph = (self.finding.is_some() && baseline.is_none()).then(|| project.borrowed_electrical_connectivity());
        for _ in 0..budget.min(self.remaining) {
            self.unit(baseline, graph);
            self.remaining -= 1;
            self.completed += 1;
        }
        self.remaining == 0
    }

    /// Consume exactly one unit; every record enters the final vectors in sorted order.
    fn unit(&mut self, baseline: Option<&Baseline>, graph: Option<&Connectivity>) {
        if let Some(item) = self.contacts.items.pop_first() {
            if let Some(finding) = &mut self.finding {
                finding.items.push(item);
            }
            return;
        }
        if let Some(mut active) = self.active.take() {
            if let Some(terminal) = active.pending.pop_first() {
                if self.finding.is_some() {
                    active.row.terminals.push(terminal);
                }
                self.active = Some(active);
                return;
            }
            if let Some(finding) = &mut self.finding {
                let net = active.row.net;
                let label = if let Some((base, state)) = baseline.and_then(|base| Some((base, base.nets.get(net)?))) {
                    active.legacy.step(base, state)
                } else {
                    Some(graph.map(|g| g.net_name(net)).unwrap_or_default())
                };
                let Some(label) = label else {
                    self.active = Some(active);
                    return;
                };
                active.row.name = label;
                self.message_size += active.row.name.len() + " (net )".len() + (net + 1).ilog10() as usize + 1;
                self.message_size += if finding.nets.is_empty() { 0 } else { ", ".len() };
                finding.nets.push(active.row);
            }
            return;
        }
        if let Some((net, pending)) = self.contacts.terminals.pop_first() {
            let terminal_slots = if self.finding.is_some() {
                self.remaining += baseline.and_then(|base| base.nets.get(net)).map_or(0, NameSearch::candidates);
                pending.len()
            } else {
                0
            };
            self.active = Some(NetRow {
                row: ShortNet { net, name: String::new(), terminals: Vec::with_capacity(terminal_slots) },
                pending,
                legacy: NameSearch::default(),
            });
            return;
        }
        if let Some(finding) = &mut self.finding {
            if self.message_cursor == 0 {
                finding.message = String::with_capacity(self.message_size);
                finding.message.push_str(PREFIX);
            } else {
                finding.message.push_str(", ");
            }
            let row = &finding.nets[self.message_cursor];
            let _ = write!(finding.message, "{} (net {})", row.name, row.net + 1);
            self.message_cursor += 1;
        }
    }

    /// Move the completed detail out without cloning a board-sized sort key or message.
    pub(in crate::board::drc) fn into_short(self) -> Option<Violation> {
        debug_assert_eq!(self.remaining, 0);
        self.finding
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::update::INITIALIZE_BASELINE;
    use serde_json::json;

    /// Historical aliases may be unsorted; preserve inspection's minimum without scanning ahead.
    #[test]
    fn core_contact_legacy_name_search_yields() -> Result<(), Box<dyn std::error::Error>> {
        let mut session = super::super::tests::fixture("VOUT", true)?;
        session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()}))?;
        let mut baseline = session.project().and_then(|p| p.board.baseline.as_deref()).ok_or("missing baseline")?.clone();
        baseline.nets[0].display_name = None;
        baseline.nets[0].names = (0..128).rev().map(|n| format!("Alias-{n:03}")).collect();
        let net = &baseline.nets[0];
        let mut search = NameSearch::default();
        for expected in 1..=net.names.len() {
            assert!(search.step(&baseline, net).is_none());
            assert_eq!(search.next, expected);
        }
        assert_eq!(search.step(&baseline, net), baseline.net_name(0));
        baseline.nets[0].names.clear();
        let net = &baseline.nets[0];
        let mut search = NameSearch::default();
        for expected in 1..=net.terminals.len() {
            assert!(search.step(&baseline, net).is_none());
            assert_eq!(search.next, expected);
        }
        assert_eq!(search.step(&baseline, net), baseline.net_name(0));
        Ok(())
    }
}
