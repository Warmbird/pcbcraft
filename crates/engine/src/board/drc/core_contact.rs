//! Project authored core contacts onto accepted or live intended net membership, not copper islands.
mod digest;
mod prepare;
pub(super) use prepare::Preparation;

use super::{ShortNet, Violation};
use crate::{
    board::{
        Board, Footprint,
        definition::{FootprintDefinition, RectPad},
        setup::BoardSetup,
        update::{TerminalKey, TerminalNets},
        view::{BoardView, ProjectionIndex},
    },
    schematic::{Connectivity, PinNumber, Point},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct Contacts {
    terminals: BTreeMap<usize, BTreeSet<TerminalKey>>,
    items: BTreeSet<String>,
    terminal_count: usize,
    at: Option<Point>,
}

/// Bounded scan over placed footprint pads shared by inspection, sync DRC, and resumable DRC.
pub(super) struct Scan {
    contacts: Contacts,
    accepted: Option<Arc<TerminalNets>>,
    footprint: usize,
    pad: usize,
    completed: usize,
    total: usize,
    jumpers: Option<BTreeMap<String, usize>>,
}

fn footprint_units(board: &Board, footprint: &Footprint) -> usize {
    board.definition_for(footprint).map_or(1, |definition| definition.pads.len().max(1))
}

impl Scan {
    /// Start a bounded pad scan over placed footprints, reusing any captured accepted-net index.
    pub(super) fn new(view: BoardView<'_>, projection: &ProjectionIndex) -> Option<Self> {
        let board = &view.project().board;
        let footprints = board.footprints();
        if footprints.is_empty() {
            return None;
        }
        let total = footprints.iter().map(|footprint| footprint_units(board, footprint)).sum();
        let accepted = board.baseline.as_ref().and_then(|baseline| projection.existing(baseline));
        Some(Self { contacts: Contacts::default(), accepted, footprint: 0, pad: 0, completed: 0, total, jumpers: None })
    }

    /// Units completed and total pad/empty-footprint units for this scan.
    pub(super) fn progress(&self) -> (usize, usize) {
        (self.completed.min(self.total), self.total)
    }

    /// Inspect at most `budget` pads (or empty/definitionless placements), returning true when done.
    pub(super) fn step(&mut self, view: BoardView<'_>, budget: usize) -> bool {
        let footprints = view.project().board.footprints();
        for _ in 0..budget {
            if self.footprint >= footprints.len() {
                break;
            }
            self.step_one(view, footprints);
        }
        self.footprint >= footprints.len()
    }

    /// Consume the finished scan and hand its accumulated contacts to report preparation.
    pub(super) fn into_contacts(self) -> Contacts {
        self.contacts
    }

    /// Inspect exactly one pad or advance past one placement that carries no pads.
    fn step_one(&mut self, view: BoardView<'_>, footprints: &[Footprint]) {
        let Some(footprint) = footprints.get(self.footprint) else { return };
        let board = &view.project().board;
        let definition = board.definition_for(footprint);
        let pads = definition.map_or(&[][..], |definition| definition.pads.as_slice());
        let Some((definition, pad)) = definition.zip(pads.get(self.pad)) else {
            self.footprint += 1;
            self.pad = 0;
            self.completed += 1;
            self.jumpers = None;
            return;
        };
        if pad.core_contact
            && let Some((net, terminal)) = self.resolve_pad(view, footprint, definition, pad)
        {
            self.contacts.record(footprint.point(pad.center), format!("footprint-{}:{}", footprint.id, pad.number), net, terminal);
        }
        self.pad += 1;
        self.completed += 1;
        if self.pad >= pads.len() {
            self.footprint += 1;
            self.pad = 0;
            self.jumpers = None;
        }
    }

    /// Resolve one marked pad's intended net membership and optional logical terminal identity.
    fn resolve_pad(
        &mut self,
        view: BoardView<'_>,
        footprint: &Footprint,
        definition: &FootprintDefinition,
        pad: &RectPad,
    ) -> Option<(usize, Option<TerminalKey>)> {
        let project = view.project();
        let board = &project.board;
        let number = PinNumber::new(&pad.number)?;
        let address = crate::board::Pad { board: None, footprint: footprint.id, number };
        let pin = footprint.component_pin(number);
        let net = board
            .local_nets
            .pad(address)
            .map(|(net, _)| net)
            .or_else(|| {
                let (component, terminal) = pin?;
                if let Some(baseline) = &board.baseline {
                    let accepted = self.accepted.get_or_insert_with(|| Arc::new(baseline.terminal_nets()));
                    accepted.get(component, terminal)
                } else {
                    project.borrowed_electrical_connectivity().net_index_for(project.component_terminal(component, terminal)?)
                }
            })
            .or_else(|| self.jumper_net(view, footprint, definition, number.as_str()))?;
        let terminal = pin.map(|(component, terminal)| TerminalKey { component, terminal: terminal.to_owned() });
        Some((net, terminal))
    }

    /// Resolve an accepted internal jumper net for the active footprint, cached per placement.
    fn jumper_net(&mut self, view: BoardView<'_>, footprint: &Footprint, definition: &FootprintDefinition, pad: &str) -> Option<usize> {
        if definition.jumper_groups.is_empty() || !view.has_accepted_connectivity() {
            return None;
        }
        let baseline = view.project().board.baseline.as_ref()?;
        let accepted = self.accepted.get_or_insert_with(|| Arc::new(baseline.terminal_nets()));
        let jumpers = self.jumpers.get_or_insert_with(|| {
            let terminals = footprint.terminals_by_pad();
            crate::board::pad_groups::jumper_sets(&definition.jumper_groups, |member| accepted.get(footprint.component, terminals.get(member)?))
                .into_iter()
                .flat_map(|set| set.pads.into_iter().map(move |member| (member.to_owned(), set.net)))
                .collect()
        });
        jumpers.get(pad).copied()
    }
}

impl Contacts {
    /// Collect every assigned core-contact pad on the board using the shared bounded scanner.
    pub(super) fn collect(view: BoardView<'_>) -> Self {
        let projection = ProjectionIndex::default();
        let Some(mut scan) = Scan::new(view, &projection) else { return Self::default() };
        while !scan.step(view, 1024) {}
        scan.into_contacts()
    }

    /// Whether no assigned marked pad touched the metal base.
    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty() && self.terminals.is_empty()
    }

    /// Record one assigned core-contact pad.
    fn record(&mut self, at: Point, item: String, net: usize, terminal: Option<TerminalKey>) {
        self.at.get_or_insert(at);
        self.items.insert(item);
        let row = self.terminals.entry(net).or_default();
        if let Some(terminal) = terminal {
            self.terminal_count += usize::from(row.insert(terminal));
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
            pads: Vec::new(),
            network: None,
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
        let contacts = Contacts::collect(self);
        if contacts.terminals.is_empty() {
            return Vec::new();
        }
        let project = self.project();
        let graph = project.board.baseline.is_none().then(|| project.borrowed_electrical_connectivity());
        net_rows(contacts.terminals, self, graph)
    }
}

#[cfg(test)]
pub(super) mod tests;
