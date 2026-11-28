//! Prepare one all-or-nothing edit for a selection of non-geometric library updates.
use super::{Catalog, Inventory, Key, Kind, inspect_revision, latest_key};
use crate::library::sources::{APPLY_ADOPTION, PREVIEW_ADOPTION};
use crate::{CommandError, ParamKind, Project, Session, board::assignment::component_id, part_instances::Selection, schematic::SymbolDefinition};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    future::{Future, poll_fn},
    pin::Pin,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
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
    project: Option<Arc<Project>>,
    catalog: Arc<Catalog>,
    session: Arc<()>,
    opening: u64,
    revision: u64,
    previous_review: Option<Arc<Preview>>,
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
    Edit(Arc<Project>),
}

type PreparationFuture = Pin<Box<dyn Future<Output = Result<PreparedAdoption, CommandError>> + Send>>;

/// A resumable adoption consumed by either a native worker or the browser frame loop.
/// Every suspension is a work boundary, not a wait on I/O or an executor.
pub struct AdoptionPreparation {
    future: Option<PreparationFuture>,
}

impl AdoptionPreparation {
    /// Run at most `budget` work units. The owner never gets a publishable result after cancel.
    pub fn step(&mut self, budget: usize, cancel: &AtomicBool) -> Poll<Result<PreparedAdoption, CommandError>> {
        let mut cx = Context::from_waker(Waker::noop());
        let canceled = || CommandError::Unavailable("Library adoption preparation canceled.".into());
        for _ in 0..budget {
            if cancel.load(Ordering::Relaxed) {
                self.future = None;
                return Poll::Ready(Err(canceled()));
            }
            let Some(future) = &mut self.future else {
                return Poll::Ready(Err(CommandError::Unavailable("Library adoption preparation already ended.".into())));
            };
            if let Poll::Ready(result) = future.as_mut().poll(&mut cx) {
                self.future = None;
                return Poll::Ready(if cancel.load(Ordering::Relaxed) { Err(canceled()) } else { result });
            }
        }
        Poll::Pending
    }
}

async fn checkpoint() {
    let mut yielded = false;
    poll_fn(|_| if std::mem::replace(&mut yielded, true) { Poll::Ready(()) } else { Poll::Pending }).await;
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
        Ok(AdoptionJob {
            project: self.snapshot(),
            catalog: self.libraries.clone(),
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            previous_review: self.adoption_preview.clone(),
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
            || !self.project.as_ref().zip(job.project.as_ref()).is_some_and(|(now, then)| Arc::ptr_eq(now, then))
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
            Update::Edit(project) => {
                // No numeric identity was introduced; the source revision already covers them.
                self.publish_change(project, job.revision);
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

    /// Set up a continuation without visiting any input records.
    pub fn into_preparation(self) -> AdoptionPreparation {
        AdoptionPreparation { future: Some(Box::pin(self.prepare())) }
    }

    /// Native and headless callers drain the same bounded preparation as browser frames.
    pub fn run(self, cancel: &AtomicBool) -> Result<PreparedAdoption, CommandError> {
        let mut preparation = self.into_preparation();
        loop {
            if let Poll::Ready(result) = preparation.step(64, cancel) {
                return result;
            }
        }
    }

    async fn prepare(self) -> Result<PreparedAdoption, CommandError> {
        checkpoint().await;
        let id = self.command();
        let command = crate::command(id).ok_or_else(|| CommandError::Unknown(id.into()))?;
        let empty = serde_json::Map::new();
        let given = crate::check_param_object(command, &self.params, &empty)?;
        let mut unique = BTreeSet::new();
        for param in command.params {
            let Some(value) = crate::declared_value(command, param, given)? else { continue };
            if matches!(param.kind, ParamKind::AdoptionIds) {
                let invalid = || CommandError::InvalidParams("`instances` must contain unique component IDs within the symbol limit".into());
                let rows = value.as_array().filter(|rows| (1..=crate::MAX_SYMBOLS).contains(&rows.len())).ok_or_else(invalid)?;
                for row in rows {
                    checkpoint().await;
                    if !unique.insert(component_id(row).ok_or_else(invalid)?) {
                        return Err(invalid());
                    }
                }
            } else {
                crate::check_param_value(command, param, value)?;
            }
        }
        let project = self.project.as_ref().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let mut ids = Vec::with_capacity(unique.len());
        for id in unique {
            checkpoint().await;
            ids.push(id);
        }
        let generation = self.catalog.generation();
        let reviewed = if self.apply {
            let preview = self.previous_review.as_ref().ok_or_else(|| stale("no review is pending in this session"))?;
            preview.check(&self.params["preview"], project, self.revision, generation, &ids)?;
            Some(preview)
        } else {
            None
        };
        let (candidate, changes, content) = prepare_project(project, &self.catalog, &ids).await.map_err(CommandError::InvalidParams)?;
        checkpoint().await;
        let (token, update, revision) = if let Some(preview) = reviewed {
            if preview.content != content {
                return Err(stale("candidate content changed after review"));
            }
            (preview.token.clone(), Update::Edit(Arc::new(candidate)), self.revision + 1)
        } else {
            let token = format!("{:x}", Sha256::digest(crate::fresh_id()?.as_bytes()));
            let preview =
                Preview { token: token.clone(), project: Arc::downgrade(project), revision: self.revision, generation, instances: ids, content };
            (token, Update::Review(Arc::new(preview)), self.revision)
        };
        let mut report = json!({"project":project.id(),"revision":revision,"catalog_generation":generation,"preview":token,"applied":self.apply});
        report["changes"] = Value::Array(changes);
        Ok(PreparedAdoption { job: self, update, report })
    }
}

/// Derive an immutable replacement plan before touching even a candidate snapshot. Reject the
/// entire batch if a selection cannot be adopted or if its final project pins disagree.
async fn prepare_project(project: &Project, catalog: &Catalog, ids: &[u64]) -> Result<(Project, Vec<Value>, String), String> {
    let inventory = Inventory::collect(project, async || checkpoint().await).await?;
    let mut replacements = BTreeMap::new();
    let mut changes = Vec::with_capacity(ids.len());
    let mut digest = Sha256::new();
    digest.update(b"[");
    // Many instances usually share a few pinned roots; discover each root once, as `inspect` does.
    let mut discoveries: BTreeMap<Key, Value> = BTreeMap::new();
    for &id in ids {
        checkpoint().await;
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
        let change = json!({"part_instance":instance.id(),"reference":instance.reference(),"from":key,"to":target,
            "digest":discovery["latest_digest"],"fields":fields});
        if !changes.is_empty() {
            digest.update(b",");
        }
        digest.update(change.to_string());
        changes.push(change);
        replacements.insert(id, replacement);
    }
    digest.update(b"]");
    let content = format!("{:x}", digest.finalize());

    // An adoption can only change definitions whose placements, terminal bindings and exact
    // electrical dependencies were proven equal above. No board, zone, teardrop, group, marker,
    // layout, ID or registry input changes; do not rebuild or revalidate their graphs. Validate
    // the complete new pin closure instead, before handing a candidate to the common publisher.
    let mut candidate = project.clone();
    let mut components = BTreeMap::new();
    let mut drawings = BTreeMap::new();
    for (&id, original) in project.components.iter() {
        checkpoint().await;
        let mut component = original.clone();
        match replacements.remove(&id) {
            Some(Replacement::Part(selection)) => component.part = Some(selection),
            Some(Replacement::Symbol(symbol)) => {
                component.definition = symbol.clone();
                drawings.insert(id, symbol);
            }
            None => {}
        }
        components.insert(id, component);
    }
    candidate.components = Arc::new(components);
    if !drawings.is_empty() {
        candidate.named_graph = Arc::default();
        let mut sheets = Vec::with_capacity(project.sheets.len());
        for original in project.sheets.iter() {
            checkpoint().await;
            let mut sheet = original.clone();
            let mut symbols = Vec::with_capacity(sheet.symbols.len());
            let mut changed = false;
            for placement in original.symbols.iter() {
                checkpoint().await;
                let mut placement = placement.clone();
                if let Some(symbol) = drawings.get(&placement.component) {
                    placement.definition = symbol.clone();
                    changed = true;
                }
                symbols.push(placement);
            }
            if changed {
                sheet.symbols = Arc::new(symbols);
            }
            sheet.connectivity = Arc::default();
            sheets.push(sheet);
        }
        candidate.sheets = Arc::new(sheets);
    }
    drop(inventory);
    Inventory::collect(&candidate, async || checkpoint().await).await?;
    Ok((candidate, changes, content))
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
