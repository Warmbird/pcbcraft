//! Session-owned authority for bounded, nonpersistent board-update previews.

use super::{
    Baseline, ChangeChoice, ComponentChange, PartInstanceState, Preview, SourceCapture, apply_candidate, apply_selected_candidate, preview_for_board,
    relink, selection::Selection,
};
use crate::{
    CommandError, Project, Session,
    board::relations::{self, Base, Disclosure, Prepared, RelationInput, ReviewSlot},
};
use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    sync::Arc,
};
use uuid::Uuid;

/// Freeze proposed schematic/package changes without authoring project state.
pub const PREVIEW_UPDATE: &str = "pcb.preview_update";
/// Accept exactly one current opaque preview capability in one undo step.
pub const APPLY_UPDATE: &str = "pcb.apply_update";
/// Revoke the current runtime preview without changing project state or history.
pub const CANCEL_UPDATE: &str = "pcb.cancel_update";
/// Keep a complete preview report below the live transport's reply budget.
pub const MAX_PREVIEW_BYTES: usize = 8 * 1024 * 1024;

/// One session-local capability. It is deliberately absent from project codecs.
#[derive(Debug)]
pub(crate) struct CachedPlan {
    base: Base,
    // Compared in the proposed ID space; original authority stays in base.snapshot.
    accepted: Arc<Baseline>,
    proposed: Baseline,
    has_relinks: bool,
    changes: Preview,
    selection: Selection,
    removal_safety: RemovalSafety,
    payload: Payload,
}

#[derive(Debug)]
enum Payload {
    Blocked,
    NoOp,
    LegacyLazy,
    Checked { prepared: Prepared, intent_digest: String },
}

/// Complete bounded review information without duplicating the whole project inspection.
#[derive(Debug, Serialize)]
pub struct BoardUpdatePreview<'a> {
    /// Runtime-only authority; it is never a source object identity.
    pub plan_token: Uuid,
    /// Revision of the exact immutable input retained by the session.
    pub revision: u64,
    /// Persistent project owning this preview.
    pub project: Uuid,
    /// Physical board owning the accepted and proposed inputs.
    pub board: Uuid,
    /// The captured pre-Apply source bundle; persisted only on real acceptance.
    pub source: &'a SourceCapture,
    /// Complete validated changes; a view may group these without creating another plan.
    pub changes: &'a Preview,
    /// Choices aligned with component changes, removed nets and added nets, in that order.
    pub change_choices: &'a [ChangeChoice],
    /// True when no package choice or placed-pad override blocks the update,
    /// including a no-op. Removal confirmation, whether anything is selected,
    /// and `changes.is_noop()` are separate checks.
    pub can_apply: bool,
    /// Threshold and unblocked removal count for this immutable plan, before exclusions.
    pub removal_safety: &'a RemovalSafety,
    #[serde(rename = "component_details")]
    details: ComponentDetails<'a>,
    /// Optional complete detail for relation-aware updates (omitted on legacy/no-detail reviews).
    #[serde(skip_serializing_if = "Option::is_none")]
    relation_detail: Option<&'a Disclosure>,
    /// Certificate of the checked candidate, present only when relation-aware preparation occurred.
    #[serde(skip_serializing_if = "Option::is_none")]
    candidate_digest: Option<&'a str>,
    /// Digest of the typed choices bound to this checked candidate.
    #[serde(skip_serializing_if = "Option::is_none")]
    intent_digest: Option<&'a str>,
}

impl<'a> BoardUpdatePreview<'a> {
    /// Borrow the mandatory native fields, independently of any physical candidate.
    fn native(
        base: &Base,
        accepted: &'a Baseline,
        proposed: &'a Baseline,
        changes: &'a Preview,
        change_choices: &'a [ChangeChoice],
        removal_safety: &'a RemovalSafety,
    ) -> Self {
        Self {
            plan_token: base.token,
            revision: base.revision,
            project: proposed.project,
            board: proposed.board,
            source: &proposed.source,
            changes,
            change_choices,
            can_apply: changes.blockers.is_empty(),
            removal_safety,
            details: ComponentDetails { proposed: &proposed.components, accepted: &accepted.components, changes: &changes.components },
            relation_detail: None,
            candidate_digest: None,
            intent_digest: None,
        }
    }

    /// Size the complete engine reply before installing authority; never truncate report rows.
    fn check_bound(self) -> Result<(), CommandError> {
        #[derive(Serialize)]
        struct Envelope<'a> {
            revision: u64,
            board_update_preview: BoardUpdatePreview<'a>,
        }
        serde_json::to_writer(ReportSize { bytes: 0 }, &Envelope { revision: self.revision, board_update_preview: self })
            .map_err(|error| CommandError::Unavailable(format!("board update preview is too large to review: {error}")))
    }

    /// Resolve stable part metadata from this captured plan, including parts
    /// removed from the current schematic. It is safe to use for review labels.
    pub fn component(&self, id: u64) -> Option<&'a PartInstanceState> {
        self.details.proposed.get(&id).or_else(|| self.details.accepted.get(&id))
    }

    /// Inspect the previous accepted package, mapping and metadata for an old/new
    /// review row. A newly added part has no accepted predecessor.
    pub fn accepted_component(&self, id: u64) -> Option<&'a PartInstanceState> {
        self.details.accepted.get(&id)
    }

    /// Inspect proposed metadata independently of the accepted predecessor. A
    /// removed part has no proposed record even though `component` labels it.
    pub fn proposed_component(&self, id: u64) -> Option<&'a PartInstanceState> {
        self.details.proposed.get(&id)
    }
}

/// Counts accepted part instances, including those that are still unplaced.
#[derive(Debug, Serialize)]
pub struct RemovalSafety {
    /// Parts in the accepted predecessor, before any additions or removals.
    pub accepted_parts: usize,
    /// Greatest removal count permitted without explicit confirmation.
    pub limit: usize,
    /// Individually counted removals in unblocked groups, before any exclusions.
    pub unblocked_removals: usize,
    #[serde(skip)]
    choices: Vec<u32>,
}

impl RemovalSafety {
    /// Capture one choice ID per eligible removal, not one per dependency group.
    /// Each previously accepted part can contribute at most one such row.
    fn new(accepted_parts: usize, changes: &Preview, selection: &Selection) -> Self {
        let choices: Vec<_> = changes
            .components
            .iter()
            .zip(&selection.choices)
            .filter_map(|(change, choice)| (matches!(change, ComponentChange::Removed { .. }) && choice.blocked_by.is_none()).then_some(choice.id))
            .collect();
        Self { accepted_parts, limit: 10.max(accepted_parts / 4), unblocked_removals: choices.len(), choices }
    }

    /// Count removals the caller would actually apply, excluding all rows in deferred groups.
    pub fn selected_removals(&self, excluded: &BTreeSet<u32>) -> usize {
        if excluded.is_empty() { self.unblocked_removals } else { self.choices.iter().filter(|id| !excluded.contains(id)).count() }
    }
}

/// Serialize old/new metadata only for changed parts, without copying whole maps
/// into a native view or repeating unchanged parts in every MCP response.
#[derive(Debug)]
struct ComponentDetails<'a> {
    accepted: &'a BTreeMap<u64, PartInstanceState>,
    proposed: &'a BTreeMap<u64, PartInstanceState>,
    changes: &'a [ComponentChange],
}

impl Serialize for ComponentDetails<'_> {
    /// Deduplicate component-level changes and retain their stable namespace in keys.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Detail<'a> {
            accepted: Option<&'a PartInstanceState>,
            proposed: Option<&'a PartInstanceState>,
        }
        let ids: BTreeSet<_> = self.changes.iter().map(ComponentChange::component).collect();
        let mut map = serializer.serialize_map(Some(ids.len()))?;
        for id in ids {
            map.serialize_entry(&format!("component-{id}"), &Detail { accepted: self.accepted.get(&id), proposed: self.proposed.get(&id) })?;
        }
        map.end()
    }
}

impl CachedPlan {
    /// Require the exact immutable opening/input, not merely coincident UUIDs or revisions.
    fn matches(&self, session: &Session) -> bool {
        self.base.matches(session)
    }

    /// Build the selected input, reversing only the skipped pairs. Changed nets
    /// touching a pair share its choice; unchanged nets can retain either address.
    fn accept_relinks(&self, excluded: &BTreeSet<u32>) -> Result<Option<Project>, String> {
        let accepted = self.base.snapshot.board.baseline.as_deref().ok_or("relinked update requires the original accepted board baseline")?;
        let mut recovered = BTreeMap::new();
        let mut skipped = BTreeMap::new();
        for (row, change) in self.changes.components.iter().enumerate() {
            if let ComponentChange::Relinked { previous_part_instance, component } = *change {
                if self.selection.includes(row, excluded) {
                    recovered.insert(previous_part_instance, component);
                } else {
                    skipped.insert(component, previous_part_instance);
                }
            }
        }
        let selected = self.selection.baseline(&self.accepted, &self.proposed, &self.changes, excluded)?;
        let Some(mut selected) = selected else { return Ok(None) };
        let preserve_intent = !skipped.is_empty() || selected != self.proposed;
        relink::remap(&mut selected, &skipped);
        apply_selected_candidate(&self.base.snapshot, accepted, &selected, preserve_intent, &recovered).map(Some)
    }

    /// Borrow the complete report for size checking or explicit preview inspection.
    fn report(&self) -> BoardUpdatePreview<'_> {
        let mut report =
            BoardUpdatePreview::native(&self.base, &self.accepted, &self.proposed, &self.changes, &self.selection.choices, &self.removal_safety);
        if let Payload::Checked { prepared, intent_digest } = &self.payload {
            report.relation_detail = (!prepared.disclosure.is_empty()).then_some(&prepared.disclosure);
            report.candidate_digest = prepared.digest.as_deref();
            report.intent_digest = Some(intent_digest);
        }
        report
    }
}

impl Session {
    /// Borrow only the current ECO tag of the common review slot.
    fn eco_plan(&self) -> Option<&CachedPlan> {
        match &self.update_plan {
            Some(ReviewSlot::Eco(plan)) if plan.matches(self) => Some(plan),
            _ => None,
        }
    }

    /// Borrow a current typed review for native UI. The returned view cannot
    /// outlive its session borrow; Apply still validates the opaque token again.
    pub fn cached_board_update(&self) -> Option<BoardUpdatePreview<'_>> {
        self.eco_plan().map(CachedPlan::report)
    }

    /// Expose the retained Arc to exact-candidate tests, not to the public command API.
    #[cfg(test)]
    pub(crate) fn checked_eco_candidate(&self) -> Option<&Arc<crate::Project>> {
        match &self.eco_plan()?.payload {
            Payload::Checked { prepared, .. } => Some(&prepared.snapshot),
            _ => None,
        }
    }

    /// Inspect the current bounded review report. Cached data is runtime-only;
    /// stale plans are never presented as available approval authority.
    pub fn board_update_report(&self) -> Option<Value> {
        serde_json::to_value(self.cached_board_update()?).ok()
    }

    /// Publish a small preview summary in ordinary inspection, avoiding repeated
    /// full net membership responses after unrelated inspect operations.
    pub fn board_update_summary(&self) -> Option<Value> {
        let plan = self.eco_plan()?;
        Some(json!({"plan_token":plan.base.token,"board":plan.proposed.board,"revision":plan.base.revision,
            "component_changes":plan.changes.components.len(),"removed_nets":plan.changes.removed_nets.len(),
            "added_nets":plan.changes.added_nets.len(),"blockers":plan.changes.blockers,"can_apply":plan.changes.blockers.is_empty()}))
    }

    /// Replace the one runtime preview only after its immutable input, complete
    /// diff, report bound and fresh capability have all been validated.
    pub(crate) fn preview_board_update(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.resolve_board(params.get("board").and_then(Value::as_str))?;
        let choices = relations::choices(params.get("remap_choices"))?;
        let relink_by_designator = match params.get("relink_by_designator") {
            None => false,
            Some(Value::Bool(enabled)) => *enabled,
            Some(_) => return Err(CommandError::InvalidParams("`relink_by_designator` must be a boolean".into())),
        };
        let source = super::capture_source(&snapshot)?;
        let mut accepted = if let Some(baseline) = &snapshot.board.baseline {
            Arc::clone(baseline)
        } else if snapshot.board.footprints().is_empty() {
            let target = snapshot.board_target().ok_or_else(|| CommandError::Unavailable("no physical board is available".into()))?;
            Arc::new(Baseline::empty(target.project, target.board, source.clone()).map_err(CommandError::InvalidParams)?)
        } else {
            return Err(CommandError::Unavailable(
                "Initialize the existing board's accepted baseline before previewing changes; its earlier accepted history is unavailable.".into(),
            ));
        };
        let mut desired = Baseline::current_choices(&snapshot);
        let recovered =
            if relink_by_designator && !accepted.components.is_empty() { relink::pairs(&snapshot, &accepted, &mut desired) } else { BTreeMap::new() };
        let has_relinks = !recovered.is_empty();
        let proposed = Baseline::proposed(&snapshot, &desired, source).map_err(CommandError::InvalidParams)?;
        if has_relinks {
            relink::remap(Arc::make_mut(&mut accepted), &recovered);
        }
        let mut changes = preview_for_board(&snapshot.board, &accepted, &proposed).map_err(CommandError::InvalidParams)?;
        changes
            .components
            .extend(recovered.iter().map(|(&previous_part_instance, &component)| ComponentChange::Relinked { previous_part_instance, component }));
        let selection = Selection::new(&accepted, &proposed, &changes).map_err(CommandError::InvalidParams)?;
        let removal_safety = RemovalSafety::new(accepted.components.len(), &changes, &selection);
        #[cfg(test)]
        relations::probes::hit(relations::probes::Op::EcoDiff);
        let base = Base::new(self, snapshot.clone(), target)?;
        #[cfg(test)]
        relations::probes::hit(relations::probes::Op::NativeReportBound);
        BoardUpdatePreview::native(&base, &accepted, &proposed, &changes, &selection.choices, &removal_safety).check_bound()?;
        let payload = if !changes.blockers.is_empty() {
            Payload::Blocked
        } else if changes.is_noop() {
            if !choices.is_empty() {
                return Err(CommandError::InvalidParams("a no-op board update cannot stage remaps".into()));
            }
            Payload::NoOp
        } else if snapshot.board.relations.is_none() && choices.is_empty() {
            Payload::LegacyLazy
        } else {
            use sha2::{Digest, Sha256};
            let intent = serde_json::to_vec(&json!({
                "project": target.project,
                "board": target.board,
                "source": proposed.source,
                "relink_by_designator": relink_by_designator,
                "choices": choices,
            }))
            .map_err(relations::commands::invalid)?;
            let next = if has_relinks {
                let original = snapshot
                    .board
                    .baseline
                    .as_deref()
                    .ok_or_else(|| CommandError::InvalidParams("relinked update requires the original accepted board baseline".into()))?;
                apply_selected_candidate(&snapshot, original, &proposed, false, &recovered).map_err(CommandError::InvalidParams)?
            } else {
                apply_candidate(&snapshot, &accepted, &proposed).map_err(CommandError::InvalidParams)?.0
            };
            let prepared = self.prepare_with(next, &RelationInput { review: true, choices, ..RelationInput::default() })?;
            Payload::Checked { prepared, intent_digest: format!("{:x}", Sha256::digest(intent)) }
        };
        let plan = CachedPlan { base, accepted, proposed, has_relinks, changes, selection, removal_safety, payload };
        if matches!(&plan.payload, Payload::Checked { .. }) {
            #[cfg(test)]
            relations::probes::hit(relations::probes::Op::CheckedReportBound);
            plan.report().check_bound()?;
            #[cfg(test)]
            relations::probes::hit(relations::probes::Op::RetainChecked);
        }
        self.update_plan = Some(ReviewSlot::Eco(Box::new(plan)));
        Ok(())
    }

    /// Validate the exact review, exclusions, removal confirmation and relation consents.
    /// Full checked Apply publishes only its retained candidate; LegacyLazy and subset Apply
    /// derive and verify a fresh physical candidate. Missing confirmations keep the plan usable.
    pub(crate) fn apply_board_update(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let token = plan_token(params)?;
        let target = self.open_project()?.resolve_board(params.get("board").and_then(Value::as_str))?;
        let Some(ReviewSlot::Eco(plan)) = &self.update_plan else {
            return Err(CommandError::Unavailable("unknown or replaced board update preview; preview again".into()));
        };
        if plan.base.token != token {
            return Err(CommandError::Unavailable("unknown or replaced board update preview; preview again".into()));
        }
        if !plan.matches(self) || plan.base.target != target {
            return Err(CommandError::Unavailable("board update preview is stale; preview again".into()));
        }
        let excluded = params.get("exclude_changes").map(excluded_changes).transpose()?;
        if let Some(excluded) = &excluded {
            plan.selection.validate_excluded(excluded).map_err(CommandError::InvalidParams)?;
        } else if !plan.changes.blockers.is_empty() {
            let refusal = plan.changes.blockers.first().map_or_else(
                || "resolve the preview's package blockers and preview again".to_owned(),
                |blocker| blocker.refusal("resolve the preview's package blockers and preview again"),
            );
            return Err(CommandError::Unavailable(refusal));
        }
        let safety = &plan.removal_safety;
        let removals = excluded.as_ref().map_or(safety.unblocked_removals, |ids| safety.selected_removals(ids));
        if removals > safety.limit && params.get("confirm_removals").and_then(Value::as_bool) != Some(true) {
            return Err(CommandError::InvalidParams(format!(
                "Board update would remove {removals} of {} accepted parts (limit {}). Exclude removals or explicitly set confirm_removals to true.",
                safety.accepted_parts, safety.limit
            )));
        }
        let all_selected = match &excluded {
            None => true,
            Some(excluded) => plan.changes.blockers.is_empty() && (0..plan.selection.choices.len()).all(|row| plan.selection.includes(row, excluded)),
        };
        if all_selected {
            match &plan.payload {
                Payload::Blocked => {
                    let refusal = plan.changes.blockers.first().map_or_else(
                        || "resolve the preview's package blockers and preview again".to_owned(),
                        |blocker| blocker.refusal("resolve the preview's package blockers and preview again"),
                    );
                    return Err(CommandError::Unavailable(refusal));
                }
                Payload::Checked { prepared, .. } => {
                    prepared.disclosure.consent(params, true)?;
                    let Some(ReviewSlot::Eco(plan)) = self.update_plan.take() else {
                        return Err(relations::commands::stale());
                    };
                    let Payload::Checked { prepared, .. } = plan.payload else {
                        return Err(relations::commands::stale());
                    };
                    self.publish(prepared);
                }
                Payload::LegacyLazy => {
                    Disclosure::default().consent(params, true)?;
                    if plan.base.snapshot.board.relations.is_some() {
                        return Err(relations::commands::stale());
                    }
                    let next = if plan.has_relinks {
                        let Some(next) = plan.accept_relinks(&BTreeSet::new()).map_err(CommandError::InvalidParams)? else {
                            self.update_plan = None;
                            return Ok(());
                        };
                        next
                    } else {
                        apply_candidate(&plan.base.snapshot, &plan.accepted, &plan.proposed).map_err(CommandError::InvalidParams)?.0
                    };
                    #[cfg(test)]
                    relations::probes::hit(relations::probes::Op::CandidateEncode);
                    crate::persistence::encode_documents(Arc::new(next.clone())).map_err(CommandError::InvalidParams)?;
                    self.change_checked_board_size(next)?;
                }
                Payload::NoOp => {
                    Disclosure::default().consent(params, true)?;
                    self.update_plan = None;
                }
            }
        } else if let Some(excluded) = &excluded {
            Disclosure::default().consent(params, true)?;
            let next = if plan.has_relinks {
                plan.accept_relinks(excluded).map_err(CommandError::InvalidParams)?
            } else {
                let selected =
                    plan.selection.baseline(&plan.accepted, &plan.proposed, &plan.changes, excluded).map_err(CommandError::InvalidParams)?;
                match selected {
                    Some(selected) if selected == plan.proposed => {
                        Some(apply_candidate(&plan.base.snapshot, &plan.accepted, &selected).map_err(CommandError::InvalidParams)?.0)
                    }
                    Some(selected) => Some(
                        apply_selected_candidate(&plan.base.snapshot, &plan.accepted, &selected, true, &BTreeMap::new())
                            .map_err(CommandError::InvalidParams)?,
                    ),
                    None => None,
                }
            };
            let Some(next) = next else {
                self.update_plan = None;
                return Ok(());
            };
            #[cfg(test)]
            relations::probes::hit(relations::probes::Op::CandidateEncode);
            crate::persistence::encode_documents(Arc::new(next.clone())).map_err(CommandError::InvalidParams)?;
            self.change_checked_board_size(next)?;
        }
        Ok(())
    }

    /// Revoke only the named current capability. Cancel cannot delete another
    /// client's newer preview or make an authored edit appear undone.
    pub(crate) fn cancel_board_update(&mut self, params: &Value) -> Result<(), CommandError> {
        let token = plan_token(params)?;
        if !self.eco_plan().is_some_and(|plan| plan.base.token == token) {
            return Err(CommandError::Unavailable("unknown or replaced board update preview".into()));
        }
        self.update_plan = None;
        Ok(())
    }
}

/// Parse a unique set of positive preview-local IDs; membership is checked by the plan.
fn excluded_changes(ids: &Value) -> Result<BTreeSet<u32>, CommandError> {
    let ids = ids.as_array().ok_or_else(|| CommandError::InvalidParams("expected a board update exclusion list".into()))?;
    let excluded = ids.iter().filter_map(|id| u32::try_from(id.as_u64()?).ok().filter(|id| *id != 0)).collect::<BTreeSet<_>>();
    if excluded.len() != ids.len() {
        return Err(CommandError::InvalidParams("excluded change IDs must be unique positive integers".into()));
    }
    Ok(excluded)
}

/// Parse the opaque runtime capability without accepting project/object IDs as authority.
fn plan_token(params: &Value) -> Result<Uuid, CommandError> {
    params["plan_token"]
        .as_str()
        .and_then(|token| Uuid::parse_str(token).ok())
        .filter(|token| !token.is_nil())
        .ok_or_else(|| CommandError::InvalidParams("invalid board update plan token".into()))
}

/// Count serialized output without retaining an oversized intermediate report.
struct ReportSize {
    bytes: usize,
}
impl Write for ReportSize {
    /// Stop before a preview could exceed the bounded complete-review response.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes = self
            .bytes
            .checked_add(bytes.len())
            .filter(|size| *size <= MAX_PREVIEW_BYTES)
            .ok_or_else(|| io::Error::other("complete preview exceeds 8 MiB"))?;
        Ok(bytes.len())
    }
    /// The size-only sink has no buffered output to publish.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
