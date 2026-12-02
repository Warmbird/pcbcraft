//! First pair class on a legacy snapshot: materialize the *same* compatibility identities
//! already used by inspection. Only storage metadata changes; there is no graph to reconcile.

use crate::{
    Project,
    instances::{CircuitUse, Instances, SheetOccurrence},
    persistence::layout::Layout,
    sheets::SchematicSheet,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// One step accounts for a sheet header, label, slot, or output occurrence. No parent or
/// definition is found by walking all sheets. Original geometry stays shared until publication.
pub(super) struct LegacyAdoption {
    next: Project,
    preview: Value,
    circuit: Uuid,
    highest: u64,
    sheets: Vec<SchematicSheet>,
    used: BTreeSet<Uuid>,
    definitions: BTreeSet<Uuid>,
    pending: BTreeMap<Uuid, Uuid>,
    parents: BTreeMap<Uuid, (Uuid, u64)>,
    records: Vec<SheetOccurrence>,
    sheet: usize,
    offset: usize,
}

impl LegacyAdoption {
    /// Legacy storage cannot own a registry or explicit memberships before adopting occurrences.
    pub(super) fn new(mut next: Project, preview: Value) -> Result<Self, String> {
        if !next.net_registry.records.is_empty() || next.net_registry.has_pairs() || !next.part_group_memberships.is_empty() {
            return Err("Instance-owned records require adopted occurrences.".into());
        }
        let circuit = next.resolved_circuit_use();
        let mut used = BTreeSet::from([next.id]);
        if let Some(board) = next.board_target() {
            used.insert(board.board);
        }
        if circuit.is_nil() || !used.insert(circuit) {
            return Err("Invalid or colliding circuit-use identity.".into());
        }
        if next.layout.is_none() {
            next.layout = Some(Layout::default());
            next.refresh_board_folder();
        }
        // Same maxima as Project::allocation_high_water; the registry is empty and the
        // unindexed per-sheet label/slot maxima are accumulated across subsequent steps.
        let highest = next
            .numeric_id_high_water
            .unwrap_or(0)
            .max(next.components.last_key_value().map_or(0, |(&id, _)| id))
            .max(next.board.footprints().last().map_or(0, |f| f.id))
            .max(next.board.baseline.as_ref().and_then(|b| b.components.keys().next_back().copied()).unwrap_or(0));
        let count = next.sheets.len();
        Ok(Self {
            next,
            preview,
            circuit,
            highest,
            sheets: Vec::with_capacity(count),
            used,
            definitions: BTreeSet::new(),
            pending: BTreeMap::new(),
            parents: BTreeMap::new(),
            records: Vec::with_capacity(count),
            sheet: 0,
            offset: 0,
        })
    }

    /// Build canonical records directly from the captured, validated hierarchy. A slot can
    /// precede its child's sheet or follow it; parents are joined only after reading all slots.
    pub(super) fn step(&mut self, budget: usize) -> Result<bool, String> {
        for _ in 0..budget {
            let Some(sheet) = self.next.sheets.get(self.sheet) else {
                let Some((id, definition)) = self.pending.pop_first() else {
                    return if self.parents.is_empty() { Ok(true) } else { Err("Unknown child sheet.".into()) };
                };
                let parent = self.parents.remove(&definition);
                self.records.push(SheetOccurrence {
                    id,
                    definition,
                    circuit_use: self.circuit,
                    parent: parent.map(|p| p.0),
                    parent_slot: parent.map(|p| p.1),
                });
                continue;
            };
            if self.offset == 0 {
                let id = self.next.occurrence_id(sheet);
                // A legacy board and sheet may share a typed ID, but an occurrence or a
                // circuit use must not collide with any sheet (including a later definition).
                if sheet.sheet_id == self.circuit
                    || self.pending.contains_key(&sheet.sheet_id)
                    || !self.definitions.insert(sheet.sheet_id)
                    || id == sheet.sheet_id
                    || self.definitions.contains(&id)
                    || id.is_nil()
                    || !self.used.insert(id)
                {
                    return Err("Invalid or colliding sheet occurrence.".into());
                }
                self.pending.insert(id, sheet.sheet_id);
                let mut adopted = sheet.clone();
                adopted.occurrence_id = Some(id);
                self.sheets.push(adopted);
                self.highest = self
                    .highest
                    .max(sheet.texts.last().map_or(0, |t| t.id))
                    .max(sheet.symbols.last().map_or(0, |s| s.ordinal))
                    .max(sheet.wires.last().map_or(0, |w| w.ordinal))
                    .max(sheet.junctions.last_key_value().map_or(0, |(&id, _)| id));
            } else {
                let i = self.offset - 1;
                if let Some(label) = sheet.labels.get(i) {
                    self.highest = self.highest.max(label.id);
                } else if let Some(label) = sheet.net_labels.get(i - sheet.labels.len()) {
                    self.highest = self.highest.max(label.id);
                } else if let Some(slot) = sheet.subsheets.get(i - sheet.labels.len() - sheet.net_labels.len()) {
                    self.highest = self.highest.max(slot.id);
                    if self.parents.insert(slot.child, (self.next.occurrence_id(sheet), slot.id)).is_some() {
                        return Err("Ambiguous child occurrence.".into());
                    }
                } else {
                    self.sheet += 1;
                    self.offset = 0;
                    continue;
                }
            }
            self.offset += 1;
        }
        Ok(false)
    }

    /// Transfer the checked rows directly to the size probe, not through a second migration.
    pub(super) fn finish(mut self) -> (Arc<Project>, Value, Instances) {
        self.next.circuit_use = Some(self.circuit);
        self.next.numeric_id_high_water = Some(self.highest);
        self.next.sheets = Arc::new(self.sheets);
        (
            Arc::new(self.next),
            self.preview,
            Instances {
                circuit_uses: vec![CircuitUse { id: self.circuit }],
                sheet_occurrences: self.records,
                net_registry: None,
                part_group_memberships: None,
            },
        )
    }
}
