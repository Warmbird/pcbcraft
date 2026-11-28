//! Prepare one all-or-nothing edit for a selection of non-geometric library updates.
use super::{Catalog, Inventory, Key, Kind, inspect_revision, latest_key};
use crate::library::sources::{APPLY_ADOPTION, PREVIEW_ADOPTION};
use crate::{CommandError, Project, Session, board::assignment::component_ids, part_instances::Selection, schematic::SymbolDefinition};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

/// A generic part keeps its exact dependency closure; a plain symbol replaces its drawing pin.
enum Replacement {
    Part(Selection),
    Symbol(Arc<SymbolDefinition>),
}

/// Bounded confirmation state for the latest review in this session, not part of an authored snapshot.
#[derive(Debug)]
pub(crate) struct Preview {
    token: String,
    project: Weak<Project>,
    revision: u64,
    generation: u64,
    instances: Vec<u64>,
    content: String,
}

impl Preview {
    /// Reject lost/superseded authority and changed inputs before evaluating new candidate content.
    fn check(&self, token: &Value, project: &Arc<Project>, revision: u64, generation: u64, instances: &[u64]) -> Result<(), CommandError> {
        if token.as_str() != Some(self.token.as_str()) {
            return Err(stale("confirmation belongs to a different or superseded review"));
        }
        // Completed saves can replace the authored baseline without a revision increment.
        if self.revision != revision || !self.project.ptr_eq(&Arc::downgrade(project)) {
            return Err(stale("project changed after review"));
        }
        if self.generation != generation {
            return Err(stale("library sources changed after review"));
        }
        if self.instances.as_slice() != instances {
            return Err(stale("selected instances changed after review"));
        }
        Ok(())
    }
}

/// Explain a stale review without presenting an updated plan as the reviewed one.
fn stale(reason: &str) -> CommandError {
    CommandError::InvalidParams(format!("Stale library adoption preview: {reason}; preview again."))
}

/// A captured session and proposal. Creating it does not visit any project records.
pub struct AdoptionJob {
    project: Arc<Project>,
    catalog: Arc<Catalog>,
    session: Arc<()>,
    opening: u64,
    revision: u64,
    previous_review: Option<Arc<Preview>>,
    defer_nets: bool,
    params: Value,
    apply: bool,
}

/// Opaque output: only the session that captured it can publish it.
pub struct PreparedAdoption {
    job: AdoptionJob,
    update: Update,
    report: Value,
}

enum Update {
    Review(Arc<Preview>),
    Edit { project: Arc<Project>, highest: u64 },
}

impl Session {
    /// Capture the input without scanning project or catalog records. The worker validates
    /// the command parameters and prepares the report and replacement project.
    pub fn prepare_library_adoption(&self, id: &str, params: Value) -> Result<AdoptionJob, CommandError> {
        if !matches!(id, PREVIEW_ADOPTION | APPLY_ADOPTION) {
            return Err(CommandError::Unknown(id.into()));
        }
        self.authorize_command(id)?;
        self.refuse_stale(id, &params)?;
        let project = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        Ok(AdoptionJob {
            project,
            catalog: self.libraries.clone(),
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            previous_review: self.adoption_preview.clone(),
            defer_nets: self.defer_net_reconciliation,
            params,
            apply: id == APPLY_ADOPTION,
        })
    }

    /// Recheck scope and snapshot/review identity before asking the host for publication
    /// authority. A refused grant neither installs a new review nor spends the old one.
    pub fn commit_library_adoption<E: From<CommandError>>(
        &mut self,
        prepared: PreparedAdoption,
        authorize: impl FnOnce() -> Result<(), E>,
    ) -> Result<Value, E> {
        self.install_library_adoption(prepared, authorize, true)
    }

    fn install_library_adoption<E: From<CommandError>>(
        &mut self,
        prepared: PreparedAdoption,
        authorize: impl FnOnce() -> Result<(), E>,
        notify: bool,
    ) -> Result<Value, E> {
        let job = &prepared.job;
        let id = job.command();
        self.authorize_command(id)?;
        if !Arc::ptr_eq(&job.session, &self.clearance_identity)
            || job.opening != self.history_root_revision()
            || self.project.as_ref().is_none_or(|project| !Arc::ptr_eq(project, &job.project))
            || self.revision() != job.revision
        {
            return Err(stale("project changed during preparation").into());
        }
        if !Arc::ptr_eq(&job.catalog, &self.libraries) {
            return Err(stale("library sources changed during preparation").into());
        }
        let same_review = match (&job.previous_review, &self.adoption_preview) {
            (None, None) => true,
            (Some(before), Some(now)) => Arc::ptr_eq(before, now),
            _ => false,
        };
        if !same_review {
            return Err(stale("review changed during preparation").into());
        }
        authorize()?;
        match prepared.update {
            Update::Review(review) => self.adoption_preview = Some(review),
            Update::Edit { project, highest } => {
                self.publish_change(project, highest);
                self.adoption_preview = None;
                if notify {
                    self.report_committed(id, &job.params);
                }
            }
        }
        Ok(prepared.report)
    }
}

/// Headless commands drain preparation inline and their existing dispatcher reports edits.
pub(in crate::library::sources) fn run(session: &mut Session, id: &str, params: &Value) -> Result<Value, CommandError> {
    let prepared = session.prepare_library_adoption(id, params.clone())?.run(&AtomicBool::new(false))?;
    session.install_library_adoption(prepared, || Ok(()), false)
}

impl PreparedAdoption {
    /// Inspect the proposed transport response before granting publication.
    pub fn report(&self) -> &Value {
        &self.report
    }
}

impl AdoptionJob {
    fn command(&self) -> &'static str {
        if self.apply { APPLY_ADOPTION } else { PREVIEW_ADOPTION }
    }

    /// Run only against captured immutable data. A canceled job can never publish.
    pub fn run(self, cancel: &AtomicBool) -> Result<PreparedAdoption, CommandError> {
        let check = || {
            if cancel.load(Ordering::Relaxed) { Err("Library adoption preparation canceled.") } else { Ok(()) }
        };
        let canceled = |reason: &str| CommandError::Unavailable(reason.into());
        check().map_err(canceled)?;
        let id = self.command();
        crate::check_params(crate::command(id).ok_or_else(|| CommandError::Unknown(id.into()))?, &self.params)?;
        if self.params["expected_revision"].as_u64() != Some(self.revision) {
            return Err(CommandError::StaleRevision { current: self.revision });
        }
        let mut ids = component_ids(&self.params["instances"]).ok_or_else(|| CommandError::InvalidParams("Select unique component IDs.".into()))?;
        ids.sort_unstable();
        let generation = self.catalog.generation();
        let reviewed = if self.apply {
            let preview = self.previous_review.as_ref().ok_or_else(|| stale("no review is pending in this session"))?;
            preview.check(&self.params["preview"], &self.project, self.revision, generation, &ids)?;
            Some(preview)
        } else {
            None
        };
        let (candidate, changes) = prepare(&self.project, &self.catalog, &ids, &check).map_err(CommandError::InvalidParams)?;
        let changes = Value::Array(changes);
        let content = format!("{:x}", Sha256::digest(changes.to_string()));
        check().map_err(canceled)?;
        let (token, update, revision) = if let Some(preview) = reviewed {
            if preview.content != content {
                return Err(stale("candidate content changed after review"));
            }
            let (project, highest) = Session::prepare_change_from_snapshot(Some(&self.project), self.defer_nets, candidate, |project, before| {
                check().map_err(canceled)?;
                project.reconcile_nets(before)
            })?;
            let project = Project::with_allocation_watermark(Arc::new(project), self.project.numeric_id_high_water);
            let revision = (self.revision + 1).max(highest);
            (preview.token.clone(), Update::Edit { project, highest }, revision)
        } else {
            let token = format!("{:x}", Sha256::digest(crate::fresh_id()?.as_bytes()));
            let preview = Preview {
                token: token.clone(),
                project: Arc::downgrade(&self.project),
                revision: self.revision,
                generation,
                instances: ids,
                content,
            };
            (token, Update::Review(Arc::new(preview)), self.revision)
        };
        check().map_err(canceled)?;
        let report = json!({"project":self.project.id(),"revision":revision,"catalog_generation":generation,"preview":token,"applied":self.apply,"changes":changes});
        Ok(PreparedAdoption { job: self, update, report })
    }
}

/// Derive an immutable replacement plan before touching even a candidate snapshot. Reject the
/// entire batch if a selection cannot be adopted or if its final project pins disagree.
fn prepare(
    project: &Project,
    catalog: &Catalog,
    ids: &[u64],
    check: &impl Fn() -> Result<(), &'static str>,
) -> Result<(Project, Vec<Value>), String> {
    let inventory = Inventory::from_project_checked(project, check)?;
    let mut replacements = BTreeMap::new();
    let mut changes = Vec::new();
    // Many instances usually share a few pinned roots; discover each root once, as `inspect` does.
    let mut discoveries: BTreeMap<Key, Value> = BTreeMap::new();
    for &id in ids {
        check()?;
        let instance = project.components.get(&id).ok_or_else(|| format!("No part instance component-{id}."))?;
        let key = if let Some(selection) = &instance.part {
            let part = &selection.resolved.definition;
            Key { library: part.library.clone(), kind: Kind::Part, id: part.id.clone(), revision: part.revision }
        } else {
            let symbol = &instance.definition;
            Key { library: symbol.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: symbol.revision() }
        };
        let discovery: &Value = match discoveries.entry(key.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let pinned = inventory.item(entry.key()).ok_or("Missing pinned update root.")?;
                entry.insert(inspect_revision(&inventory, pinned, catalog))
            }
        };
        let invalid = |reason: &str| format!("{} ({}): {reason}", instance.reference(), instance.id());
        if discovery["status"] != "Update available" {
            return Err(invalid(discovery["diagnostic"].as_str().or_else(|| discovery["status"].as_str()).unwrap_or("No update available.")));
        }
        let target = latest_key(&key, catalog).ok_or("No loaded revision to adopt.")?;
        let loaded = catalog.item(target)?;
        if let Some(existing) = inventory.item(target)
            && existing.canonical != loaded.canonical
        {
            return Err(invalid("Candidate content conflicts with another project pin at that address."));
        }
        let (replacement, fields) = if let Some(selection) = &instance.part {
            let part = loaded.part().ok_or("The candidate is not a generic part.")?;
            let resolved = catalog.resolve_part(&part.reference())?;
            let old = &selection.resolved;
            let mut comparable = (*part).clone();
            comparable.name.clone_from(&old.definition.name);
            comparable.revision = old.definition.revision;
            if comparable != *old.definition
                || resolved.symbol != old.symbol
                || resolved.category != old.category
                || resolved.footprints != old.footprints
            {
                return Err(invalid("The update changes part semantics or exact dependencies; only a name change is supported."));
            }
            if selection.manufacturer.is_some() {
                return Err(invalid("The orderable selection names the old exact generic part revision; it cannot be carried forward."));
            }
            let mut next = selection.clone();
            next.resolved = Arc::new(resolved.clone());
            next.validate().map_err(|reason| invalid(&reason))?;
            (Replacement::Part(next), changed_text([("name", &old.definition.name, &part.name)]))
        } else {
            let next = loaded.symbol().ok_or("The candidate is not a symbol.")?;
            let old = &instance.definition;
            if !same_symbol_structure(old, &next) {
                return Err(invalid("The update changes symbol structure or electrical semantics; only name and default value are supported."));
            }
            let fields = changed_text([("name", &old.name, &next.name), ("default_value", &old.value, &next.value)]);
            (Replacement::Symbol(next), fields)
        };
        changes.push(json!({"part_instance":instance.id(),"reference":instance.reference(),"from":key,"to":target,
            "digest":discovery["latest_digest"],"fields":fields}));
        replacements.insert(id, replacement);
    }

    check()?;
    let mut candidate = project.clone();
    let components = Arc::make_mut(&mut candidate.components);
    let mut drawings = BTreeMap::new();
    for (id, replacement) in replacements {
        check()?;
        let component = components.get_mut(&id).ok_or("Part instance disappeared during preparation.")?;
        match replacement {
            Replacement::Part(selection) => component.part = Some(selection),
            Replacement::Symbol(symbol) => {
                component.definition = symbol.clone();
                drawings.insert(id, symbol);
            }
        }
    }
    if !drawings.is_empty() {
        for sheet in Arc::make_mut(&mut candidate.sheets) {
            check()?;
            let mut hits = Vec::new();
            for (index, placement) in sheet.symbols.iter().enumerate() {
                check()?;
                if let Some(symbol) = drawings.get(&placement.component) {
                    hits.push((index, symbol));
                }
            }
            if !hits.is_empty() {
                let symbols = Arc::make_mut(&mut sheet.symbols);
                for (index, symbol) in hits {
                    check()?;
                    symbols[index].definition = symbol.clone();
                }
            }
        }
    }
    Inventory::from_project_checked(&candidate, check)?;
    Ok((candidate, changes))
}

/// Require structural and semantic equality aside from the revision, name and default value.
/// Even a default change leaves the instance's already-authored value alone.
fn same_symbol_structure(old: &SymbolDefinition, next: &SymbolDefinition) -> bool {
    old.format_version == next.format_version
        && old.provenance == next.provenance
        && old.behavior == next.behavior
        && old.defaults == next.defaults
        && old.category == next.category
        && old.reference_prefix == next.reference_prefix
        && old.pins == next.pins
        && old.units == next.units
}

/// Include only text that actually changes; exact from/to pins describe a revision-only update.
fn changed_text<const N: usize>(fields: [(&str, &String, &String); N]) -> Vec<Value> {
    fields
        .into_iter()
        .filter(|(_, before, after)| before != after)
        .map(|(field, before, after)| json!({"field":field,"before":before,"after":after}))
        .collect()
}
