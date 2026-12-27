//! Borrow the channel model for ERC. Never copy a sheet or rewrite a symbol's definition ID.
use super::{Batch, references::Appearance};
use crate::{PartInstance, Project, SheetTarget, instances::Instances, schematic::SymbolPlacement};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(super) struct Claimant<'a> {
    pub source: &'a PartInstance,
    pub ordinal: u64,
    pub reference: &'a str,
    pub circuit: Option<Uuid>,
}

impl Claimant<'_> {
    pub fn id(&self) -> String {
        format!("component-{}", self.ordinal)
    }
}

pub(super) struct Placed<'a> {
    pub symbol: &'a SymbolPlacement,
    pub sheet: SheetTarget,
    occurrence: Option<Uuid>,
    part: u64,
}

impl Placed<'_> {
    pub fn appearance(&self) -> Appearance {
        Appearance {
            part: format!("component-{}", self.part),
            sheet: self.sheet,
            occurrence: self.occurrence,
            symbol: self.symbol.id(),
            unit: self.symbol.unit_id().to_owned(),
            at: self.symbol.position,
        }
    }
}

/// A validated expansion is indexed by identity, not serialized row order. Native projects
/// need neither a component index nor a synthesized set of instance records.
#[derive(Default)]
pub(super) struct Scope<'a> {
    parts: BTreeMap<u64, Claimant<'a>>,
    by_definition: BTreeMap<u64, Vec<(u64, Uuid)>>,
    occurrences: BTreeMap<(Uuid, Uuid), Uuid>,
}

impl<'a> Scope<'a> {
    pub async fn new(project: &'a Project, records: Option<&'a Instances>, batch: &mut Batch) -> Self {
        let mut scope = Self::default();
        if let Some(records) = records {
            for row in &records.component_instances {
                batch.item().await;
                let source = &project.components[&row.definition];
                scope.parts.insert(row.id, Claimant { source, ordinal: row.id, reference: &row.reference, circuit: Some(row.circuit_use) });
                scope.by_definition.entry(row.definition).or_default().push((row.id, row.circuit_use));
            }
            for sheet in &records.sheet_occurrences {
                batch.item().await;
                scope.occurrences.insert((sheet.circuit_use, sheet.definition), sheet.id);
            }
        }
        scope
    }

    pub fn parts(&self, project: &'a Project) -> impl Iterator<Item = Claimant<'a>> + '_ {
        let native = self.parts.is_empty().then_some(project);
        self.parts.values().copied().chain(native.into_iter().flat_map(|p| p.components.values()).map(|source| Claimant {
            source,
            ordinal: source.ordinal,
            reference: source.reference(),
            circuit: None,
        }))
    }

    pub async fn placements(&self, project: &'a Project, keep: impl Fn(u64) -> bool, batch: &mut Batch) -> BTreeMap<u64, Vec<Placed<'a>>> {
        let mut by_part = BTreeMap::<u64, Vec<Placed<'a>>>::new();
        for sheet in project.sheets.iter() {
            batch.item().await;
            let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            let mut symbols = Vec::new();
            for symbol in sheet.symbols.iter() {
                batch.item().await;
                if let Some(bindings) = self.by_definition.get(&symbol.component) {
                    for &(part, circuit) in bindings {
                        batch.item().await;
                        if keep(part) {
                            let occurrence = Some(self.occurrences[&(circuit, sheet.sheet_id)]);
                            symbols.push(Placed { symbol, sheet: target, occurrence, part });
                        }
                    }
                } else if keep(symbol.component) {
                    symbols.push(Placed { symbol, sheet: target, occurrence: None, part: symbol.component });
                }
            }
            symbols.sort_unstable_by_key(|at| at.symbol.ordinal);
            for at in symbols {
                batch.item().await;
                by_part.entry(at.part).or_default().push(at);
            }
        }
        by_part
    }

    /// Collect placed appearances for a single waived finding, in part, sheet and symbol order.
    pub fn appearances_for(&self, project: &'a Project, ordinals: &[u64]) -> Vec<Appearance> {
        let mut by_part = BTreeMap::<u64, Vec<Placed<'a>>>::new();
        for sheet in project.sheets.iter() {
            let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            let mut symbols = Vec::new();
            for symbol in sheet.symbols.iter() {
                if let Some(bindings) = self.by_definition.get(&symbol.component) {
                    for &(part, circuit) in bindings {
                        if ordinals.contains(&part) {
                            let occurrence = Some(self.occurrences[&(circuit, sheet.sheet_id)]);
                            symbols.push(Placed { symbol, sheet: target, occurrence, part });
                        }
                    }
                } else if ordinals.contains(&symbol.component) {
                    symbols.push(Placed { symbol, sheet: target, occurrence: None, part: symbol.component });
                }
            }
            symbols.sort_unstable_by_key(|at| at.symbol.ordinal);
            for at in symbols {
                by_part.entry(at.part).or_default().push(at);
            }
        }
        by_part.into_values().flat_map(|list| list.into_iter().map(|at| at.appearance())).collect()
    }
}
