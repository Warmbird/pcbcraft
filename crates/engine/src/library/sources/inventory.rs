//! Read-only inventory of the exact native dependencies carried by one project.
use super::{
    Catalog, Definition, Item, Key, Kind, ResolvedPart, WorkMeter, matches_pinned, same_definition_cooperative, same_part_cooperative,
    same_saved_symbol_cooperative,
};
use crate::{Project, board::definition::FootprintDefinition, library::parts::Reference};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
#[cfg(test)]
mod tests;

/// One row per immutable address, with logical references deduplicated across units and uses.
#[derive(Clone, Debug)]
pub struct Entry {
    pub item: Item,
    pub used_by: BTreeSet<String>,
}

/// A disposable projection; it never loads sources or changes the project's pinned definitions.
#[derive(Debug, Default)]
pub struct Inventory {
    entries: BTreeMap<Key, Entry>,
    parts: BTreeMap<Reference, Arc<ResolvedPart>>,
    names: BTreeMap<String, String>,
    imported_collections: BTreeMap<String, &'static str>,
}

impl Inventory {
    /// Collect the same dependency closure as native Save, including unselected packages and
    /// accepted board history. Unreferenced definition-cache entries are deliberately excluded.
    pub fn from_project(project: &Project) -> Result<Self, String> {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        let meter = WorkMeter::unlimited();
        let mut collect = std::pin::pin!(Self::collect_cooperative(project, &meter));
        match collect.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(result) => result,
            Poll::Pending => Err("Synchronous library inventory did not complete".into()),
        }
    }

    /// The same pin validation can be drained synchronously or yield in work-metered chunks
    /// without eagerly canonicalizing large definitions into JSON trees.
    pub(super) async fn collect_cooperative(project: &Project, meter: &WorkMeter) -> Result<Self, String> {
        let mut inventory = Self::default();
        for component in project.components() {
            meter.charge(1).await;
            let used_by = component.reference();
            inventory.insert_cooperative(Definition::Symbol(component.definition.clone()), used_by, meter).await?;
            if let Some(selection) = &component.part {
                let resolved = &selection.resolved;
                inventory.parts.insert(resolved.definition.reference(), resolved.clone());
                inventory.insert_cooperative(Definition::Part(resolved.definition.clone()), used_by, meter).await?;
                if let Some(category) = &resolved.category {
                    inventory.insert_cooperative(Definition::Category(category.clone()), used_by, meter).await?;
                }
                for footprint in resolved.footprints.values() {
                    meter.charge(1).await;
                    inventory.insert_cooperative(Definition::Footprint(footprint.clone()), used_by, meter).await?;
                }
                if let Some(manufacturer) = &selection.manufacturer {
                    inventory.insert_cooperative(Definition::ManufacturerPart(manufacturer.clone()), used_by, meter).await?;
                }
            }
        }
        for (assignments, definitions) in [
            (&project.schematic_packages.assignments, &project.schematic_packages.definitions),
            (&project.board.assignments, &project.board.definitions),
        ] {
            for assignment in assignments.values() {
                meter.charge(1).await;
                let definition = definitions.get(&assignment.key()).ok_or("Missing pinned package definition")?;
                let reference = project.components.get(&assignment.component).map(|component| component.reference()).unwrap_or("Board");
                inventory.insert_cooperative(Definition::Footprint(definition.clone()), reference, meter).await?;
            }
        }
        for footprint in project.board.footprints() {
            meter.charge(1).await;
            if let Some(key) = footprint.key() {
                let definition = project.board.definitions.get(&key).ok_or("Missing pinned board footprint")?;
                let reference = footprint.reference_on(project).unwrap_or("Retained on board");
                inventory.insert_cooperative(Definition::Footprint(definition.clone()), reference, meter).await?;
            }
        }
        if let Some(baseline) = &project.board.baseline {
            for key in baseline.package_keys() {
                meter.charge(1).await;
                let definition = project.board.definitions.get(&key).ok_or("Missing accepted board package")?;
                inventory.insert_cooperative(Definition::Footprint(definition.clone()), "Accepted board history", meter).await?;
            }
        }
        Ok(inventory)
    }

    /// Iterate exact revisions in stable address order, without collapsing older project pins.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
    }

    /// Resolve only this project's saved record, even if a registered source conflicts or is offline.
    pub fn item(&self, key: &Key) -> Option<&Item> {
        self.entries.get(key).map(|entry| &entry.item)
    }

    /// Saved collection names are presentation metadata; missing sources never imply Project-only.
    pub fn library_name<'a>(&'a self, library: &'a str) -> &'a str {
        self.names.get(library).map(String::as_str).unwrap_or(library)
    }

    /// Group imported dependencies for project browsing, preserving their exact native addresses.
    pub fn project_collection<'a>(&self, library: &'a str) -> &'a str {
        match self.imported_collections.get(library) {
            Some(name) => name,
            None if library.starts_with("project-") => "project-only",
            None => library,
        }
    }

    /// Use the exact dependency graph captured with the placed generic part.
    pub fn resolve_part(&self, reference: &Reference) -> Result<&ResolvedPart, String> {
        self.parts.get(reference).map(Arc::as_ref).ok_or_else(|| "Generic part is not pinned in this project".into())
    }

    /// Resolve package geometry from the project's closure rather than from current source content.
    pub fn footprint(&self, reference: &Reference) -> Option<Arc<FootprintDefinition>> {
        self.item(&Key { library: reference.library.clone(), kind: Kind::Footprint, id: reference.id.clone(), revision: reference.revision })?
            .footprint()
    }

    /// Distinguish deliberate project variants, source absence and same-address content conflicts.
    /// Newer source revisions are information only; this method never adopts an update.
    /// Exact and latest-revision lookups use the catalog index without scanning unrelated records.
    pub fn status(&self, item: &Item, catalog: &Catalog) -> &'static str {
        if item.key.library.starts_with("project-") || self.imported_collections.contains_key(&item.key.library) {
            return "Project-only";
        }
        if catalog.conflicting(&item.key) {
            return "Conflict";
        }
        let mut first = item.key.clone();
        first.revision = 0;
        let mut last = item.key.clone();
        last.revision = u32::MAX;
        let highest = catalog.index.range(first..=last).next_back().map_or(0, |(key, _)| key.revision);
        let exact = catalog.index.get(&item.key).and_then(|(source, index)| catalog.sources.get(source)?.items.get(*index));
        if let Some(candidate) = exact {
            let matches = match (&item.definition, &candidate.definition) {
                (Definition::Symbol(pinned), Definition::Symbol(source)) => matches_pinned(pinned, source),
                (Definition::Part(pinned), Definition::Part(source)) => {
                    pinned == source || catalog.resolve_part(&source.reference()).is_ok_and(|resolved| &resolved.definition == pinned)
                }
                _ => item.definition == candidate.definition,
            };
            if !matches {
                return "Conflict";
            }
        }
        if highest > item.key.revision {
            "Update available"
        } else if exact.is_some() {
            "Matches source"
        } else {
            "Source unavailable"
        }
    }

    /// Cooperative equivalent of [`Self::status`]: compares large definitions and resolves parts
    /// in work-metered chunks so browser frames and cancellation stay responsive.
    pub(super) async fn status_cooperative(&self, item: &Item, catalog: &Catalog, meter: &WorkMeter) -> &'static str {
        meter.charge(1).await;
        if item.key.library.starts_with("project-") || self.imported_collections.contains_key(&item.key.library) {
            return "Project-only";
        }
        if catalog.conflicting(&item.key) {
            return "Conflict";
        }
        let mut first = item.key.clone();
        first.revision = 0;
        let mut last = item.key.clone();
        last.revision = u32::MAX;
        let highest = catalog.index.range(first..=last).next_back().map_or(0, |(key, _)| key.revision);
        let exact = catalog.index.get(&item.key).and_then(|(source, index)| catalog.sources.get(source)?.items.get(*index));
        if let Some(candidate) = exact {
            let matches = match (&item.definition, &candidate.definition) {
                (Definition::Symbol(pinned), Definition::Symbol(source)) => {
                    same_saved_symbol_cooperative(pinned, source, pinned.provenance.is_some(), meter).await
                }
                (Definition::Part(pinned), Definition::Part(source)) => {
                    if same_part_cooperative(pinned, source, false, meter).await {
                        true
                    } else if let Ok(resolved) = catalog.resolve_part_cooperative(&source.reference(), meter).await {
                        same_part_cooperative(&resolved.definition, pinned, false, meter).await
                    } else {
                        false
                    }
                }
                _ => same_definition_cooperative(&item.definition, &candidate.definition, false, meter).await,
            };
            if !matches {
                return "Conflict";
            }
        }
        if highest > item.key.revision {
            "Update available"
        } else if exact.is_some() {
            "Matches source"
        } else {
            "Source unavailable"
        }
    }

    /// Record each unique address once; reject ambiguous pins without eager JSON canonicalization.
    #[cfg(test)]
    fn insert(&mut self, definition: Definition, used_by: &str) -> Result<(), String> {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        let meter = WorkMeter::unlimited();
        let mut future = std::pin::pin!(self.insert_cooperative(definition, used_by, &meter));
        match future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(result) => result,
            Poll::Pending => Err("Synchronous inventory insert did not complete".into()),
        }
    }

    async fn insert_cooperative(&mut self, definition: Definition, used_by: &str, meter: &WorkMeter) -> Result<(), String> {
        let key = match &definition {
            Definition::Symbol(value) => Key { library: value.library.clone(), kind: Kind::Symbol, id: value.id.clone(), revision: value.revision() },
            Definition::Footprint(value) => {
                Key { library: value.library.clone(), kind: Kind::Footprint, id: value.id.clone(), revision: value.revision }
            }
            Definition::Part(value) => Key { library: value.library.clone(), kind: Kind::Part, id: value.id.clone(), revision: value.revision },
            Definition::Category(value) => {
                Key { library: value.library.clone(), kind: Kind::Category, id: value.id.clone(), revision: value.revision }
            }
            Definition::ManufacturerPart(value) => {
                Key { library: value.library.clone(), kind: Kind::ManufacturerPart, id: value.id.clone(), revision: value.revision }
            }
            Definition::Model(value) => Key { library: value.library.clone(), kind: Kind::Model, id: value.id.clone(), revision: value.revision },
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            if !same_definition_cooperative(&entry.item.definition, &definition, false, meter).await {
                return Err("Conflicting definitions in project inventory".into());
            }
            entry.used_by.insert(used_by.into());
            return Ok(());
        }
        let (name, license) = match &definition {
            Definition::Symbol(value) => {
                if let Some(provenance) = &value.provenance {
                    self.names.entry(value.library.clone()).or_insert_with(|| provenance.library_name.clone());
                    if value.library.starts_with("kicad-") && provenance.library_name == "Imported from KiCad" {
                        self.imported_collections.insert(value.library.clone(), "Schematic symbols");
                    }
                }
                (&value.name, value.provenance.as_ref().map(|p| p.license.clone()).unwrap_or_default())
            }
            Definition::Footprint(value) => {
                if value.library.starts_with("kicad-") && value.source.kind == "kicad-board" {
                    self.imported_collections.insert(value.library.clone(), "Board footprints");
                }
                (&value.name, value.license.clone())
            }
            Definition::Part(value) => (&value.name, value.license.clone()),
            Definition::Category(value) => (&value.name, value.license.clone()),
            Definition::ManufacturerPart(value) => (&value.name, value.license.clone()),
            Definition::Model(value) => (&value.name, value.license.clone()),
        };
        let item = Item::lazy(key.clone(), name.clone(), license, definition);
        self.entries.insert(key, Entry { item, used_by: BTreeSet::from([used_by.into()]) });
        Ok(())
    }
}
