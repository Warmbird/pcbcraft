//! Stream the compact serde_json encoding of a CoreShort in Violation/ShortNet field order.
//! Only individual labels, item IDs and terminals go through the serializer, never a whole list.
use super::Violation;
use crate::board::drc::Findings;
use sha2::{Digest, Sha256};

#[derive(Default)]
pub(super) struct Stream {
    hash: Sha256,
    item: usize,
    net: usize,
    terminal: Option<usize>,
}

impl Stream {
    /// Serialize one scalar or fixed-size record with the same escaping as synchronous DRC.
    fn value(&mut self, value: &impl serde::Serialize) {
        self.hash.update(serde_json::to_vec(value).unwrap_or_default());
    }

    /// Feed the newly written message row, omitting the JSON string's outer quotes.
    pub(super) fn message(&mut self, finding: &Violation, start: usize) {
        if start == 0 {
            self.hash.update(br#"{"kind":"#);
            self.value(&finding.kind);
            self.hash.update(br#","message":""#);
        }
        if let Ok(bytes) = serde_json::to_vec(&finding.message[start..]) {
            self.hash.update(&bytes[1..bytes.len() - 1]);
        }
    }

    /// Whether the item or net row that the next [`Self::step`] encodes satisfies the report's
    /// net criterion, so filtering inspects no more than one record per unit.
    pub(super) fn selects(&self, finding: &Violation, found: &Findings) -> bool {
        match finding.items.get(self.item) {
            Some(item) => found.selects_item(item),
            None => self.terminal.is_none() && finding.nets.get(self.net).is_some_and(|net| found.selects_net(&net.name)),
        }
    }

    /// One item, net opening, terminal, net closing, or final fixed-size digest.
    pub(super) fn step(&mut self, finding: &Violation) -> Option<[u8; 32]> {
        if self.item == 0 {
            self.hash.update(br#"","at":"#);
            self.value(&finding.at);
            self.hash.update(br#","items":["#);
        }
        if let Some(item) = finding.items.get(self.item) {
            if self.item != 0 {
                self.hash.update(b",");
            }
            self.value(item);
            self.item += 1;
            return None;
        }
        let Some(net) = finding.nets.get(self.net) else {
            self.hash.update(b"]}");
            return Some(std::mem::take(&mut self.hash).finalize().into());
        };
        if let Some(index) = self.terminal {
            if let Some(terminal) = net.terminals.get(index) {
                if index != 0 {
                    self.hash.update(b",");
                }
                self.value(terminal);
                self.terminal = Some(index + 1);
            } else {
                self.hash.update(b"]}");
                self.terminal = None;
                self.net += 1;
            }
        } else {
            if self.net == 0 {
                self.hash.update(br#"],"nets":["#);
            } else {
                self.hash.update(b",");
            }
            self.hash.update(br#"{"net":"#);
            self.value(&net.net);
            self.hash.update(br#","name":"#);
            self.value(&net.name);
            self.hash.update(br#","terminals":["#);
            self.terminal = Some(0);
        }
        None
    }
}
