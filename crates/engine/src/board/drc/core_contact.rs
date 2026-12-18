//! Project authored core contacts onto accepted or live intended net membership, not copper islands.
mod digest;
mod prepare;
pub(super) use prepare::Preparation;

use super::{Item, Land, ShortNet, Violation};
use crate::{
    board::{setup::BoardSetup, update::TerminalKey, view::BoardView},
    schematic::{Connectivity, PinNumber, Point},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct Contacts {
    terminals: BTreeMap<usize, BTreeSet<TerminalKey>>,
    items: BTreeSet<String>,
    terminal_count: usize,
    at: Option<Point>,
}

/// Membership owned by the existing copper-short pass. The job reuses it in bounded batches.
pub(super) struct Projection {
    pub(super) intrinsic: std::vec::IntoIter<Option<usize>>,
    pub(super) terminals: std::vec::IntoIter<Option<TerminalKey>>,
}

impl Contacts {
    /// Fold only the supplied range of placed lands into the pending finding.
    pub(super) fn add_lands(&mut self, lands: &[Land], items: &[Item], projection: &mut Projection) {
        let memberships = (&mut projection.intrinsic).zip(&mut projection.terminals);
        for ((land, item), (net, terminal)) in lands.iter().zip(items).zip(memberships) {
            if land.core_contact
                && let Some(net) = net
            {
                self.at.get_or_insert(item.at);
                self.items.insert(item.name.clone());
                let row = self.terminals.entry(net).or_default();
                if let Some(terminal) = terminal {
                    self.terminal_count += usize::from(row.insert(terminal));
                }
            }
        }
    }

    /// Label participating identities and construct the single result after accumulation.
    pub(super) fn short(self, view: BoardView<'_>) -> Option<Violation> {
        Preparation::new(self).short(view)
    }
}

/// Label snapshot memberships without reducing them to display names.
fn net_rows(terminals: BTreeMap<usize, BTreeSet<TerminalKey>>, view: BoardView<'_>, graph: Option<&Connectivity>) -> Vec<ShortNet> {
    let baseline = view.project().board.baseline.as_ref();
    terminals
        .into_iter()
        .map(|(net, terminals)| ShortNet {
            net,
            name: view
                .project()
                .board
                .local_nets
                .name(net)
                .map(str::to_owned)
                .or_else(|| baseline.and_then(|baseline| baseline.net_name(net)))
                .or_else(|| graph.map(|graph| graph.net_name(net)))
                .unwrap_or_default(),
            terminals: terminals.into_iter().collect(),
        })
        .collect()
}

impl BoardView<'_> {
    /// Inspect numbered intended memberships that physically meet at this board's metal base.
    /// No metal base or no assigned contacts yields an empty list. Indices are snapshot-local.
    pub fn core_connected_nets(self) -> Vec<ShortNet> {
        if !self.setup().is_some_and(BoardSetup::has_metal_base) {
            return Vec::new();
        }
        let project = self.project();
        let board = &project.board;
        let mut pads = board
            .footprints()
            .iter()
            .filter_map(|footprint| Some((footprint, board.definition_for(footprint)?)))
            .flat_map(|(footprint, definition)| definition.pads.iter().filter(|pad| pad.core_contact).map(move |pad| (footprint, pad)))
            .peekable();
        if pads.peek().is_none() {
            return Vec::new();
        }
        let baseline = board.baseline.as_ref();
        let accepted = baseline.map(|board| board.terminal_net_index());
        let graph = baseline.is_none().then(|| project.electrical_connectivity());
        let jumpers = crate::board::pad_groups::accepted_jumpers(self);
        let mut terminals = BTreeMap::<usize, BTreeSet<TerminalKey>>::new();
        for (footprint, pad) in pads {
            let Some(number) = PinNumber::new(&pad.number) else { continue };
            let address = crate::board::Pad { board: None, footprint: footprint.id, number };
            let pin = footprint.component_pin(number);
            let assigned = pin.and_then(|(component, terminal)| {
                if let Some(accepted) = &accepted {
                    accepted.get(&(component, terminal)).copied()
                } else {
                    graph.as_ref()?.net_index_for(project.component_terminal(component, terminal)?)
                }
            });
            let net = board
                .local_nets
                .pad(address)
                .map(|(net, _)| net)
                .or(assigned)
                .or_else(|| jumpers.get(&footprint.id)?.iter().find(|set| set.pads.contains(number.as_str())).map(|set| set.net));
            let Some(net) = net else { continue };
            let row = terminals.entry(net).or_default();
            if let Some((component, terminal)) = pin {
                row.insert(TerminalKey { component, terminal: terminal.to_owned() });
            }
        }
        net_rows(terminals, self, graph.as_ref())
    }
}

#[cfg(test)]
mod tests;
