//! Adapt explicitly addressed part-table value cells to ordinary symbol field edits.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{Command, CommandError, EXPECTED_REVISION, Param, ParamKind, PartInstance, SET_SYMBOL_FIELDS, Session, identity, transaction};

/// Preview or apply primary-value edits to explicitly selected part instances.
pub const EDIT_VALUES: &str = "part_instances.edit_values";

pub(crate) const COMMAND: Command = Command {
    id: EDIT_VALUES,
    title: "Edit Part Instance Values",
    summary: "Preview or apply primary values for explicitly selected part instances as one Undo step.",
    params: &[
        Param { name: "project", required: true, kind: ParamKind::CanonicalUuid, summary: "Open project UUID from inspection" },
        EXPECTED_REVISION,
        Param { name: "edits", required: true, kind: ParamKind::PartValueEdits, summary: "Part instance UUIDs and replacement primary values" },
        Param { name: "dry_run", required: true, kind: ParamKind::Flag, summary: "Report changes without altering the project or undo history" },
    ],
};

/// Describe a bounded batch of explicit UUID/value cells, not a query or selection language.
pub(crate) fn edits_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":transaction::MAX_STEPS,"items":{
        "type":"object","additionalProperties":false,"required":["part","value"],"properties":{
            "part":ParamKind::CanonicalUuid.schema(),"value":ParamKind::Text.schema()
        }
    }})
}

/// Read the cell envelope without normalizing authored text or accepting extra properties.
fn cell(value: &Value) -> Option<(Uuid, &str)> {
    let entry = value.as_object().filter(|entry| entry.len() == 2)?;
    let part = identity::parse_uuid(entry.get("part")?.as_str()?)?;
    Some((part, entry.get("value")?.as_str()?))
}

/// Preserve the underlying refusal code and identify the affected input row.
fn row_error(index: usize, source: CommandError) -> CommandError {
    CommandError::TransactionStep { index, source: Box::new(source) }
}

/// Find the authored primary requirement, distinct from the formatted value cell.
fn primary_requirement(part: &PartInstance) -> Option<&crate::library::parts::Requirement> {
    let selection = part.part.as_ref()?;
    let field = selection.resolved.definition.category.as_ref()?.primary_value.as_ref()?;
    selection.requirements.get(field)
}

impl Session {
    /// Run the value edit without a host-specific reply or publication check.
    pub(crate) fn run_part_value_edits(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.edit_part_values_with_commit(params, |_, _| Ok(()))
    }

    /// Resolve only the supplied physical part IDs, then use the same transaction staging
    /// for preview and apply. Normal field validation supplies the canonical value; omitted
    /// metadata, layout and pose remain untouched. Each placed part needs only one unit.
    /// Refuse power markers because changing their value can rename a global net. The rows
    /// therefore leave net topology alone, so nets are reconciled once for the whole batch
    /// against the live snapshot rather than once per row. The host sees the final reply
    /// before publication and can refuse it without changing the snapshot or history.
    pub fn edit_part_values_with_commit<E: From<CommandError>>(
        &mut self,
        params: &Value,
        check_reply: impl FnOnce(&Value, bool) -> Result<(), E>,
    ) -> Result<Value, E> {
        self.authorize_command(EDIT_VALUES)?;
        self.refuse_stale(EDIT_VALUES, params)?;
        self.validate_project_command(EDIT_VALUES, params)?;
        let dry_run =
            params.get("dry_run").and_then(Value::as_bool).ok_or_else(|| CommandError::InvalidParams("dry_run must be a boolean".into()))?;
        let project = self.open_project()?;
        if params.get("project").and_then(Value::as_str).and_then(identity::parse_uuid) != Some(project.id()) {
            return Err(CommandError::NotFound("unknown project UUID".into()).into());
        }
        let edits = params.get("edits").and_then(Value::as_array).ok_or_else(|| CommandError::InvalidParams("edits must be an array".into()))?;
        let edits: Vec<_> = edits.iter().map(cell).collect();
        let requested: BTreeSet<_> = edits.iter().flatten().map(|(id, _)| *id).collect();
        let parts: BTreeMap<_, _> = project
            .components()
            .filter_map(|part| {
                let id = project.object_uuid(identity::Kind::PartInstance, part.ordinal)?;
                requested.contains(&id).then_some((id, part))
            })
            .collect();
        let selected: BTreeSet<_> = parts.values().map(|part| part.ordinal).collect();
        let mut units = BTreeMap::new();
        for sheet in project.sheets.iter() {
            for unit in sheet.symbols.iter().filter(|unit| selected.contains(&unit.component)) {
                units.entry(unit.component).or_insert((sheet.sheet_id, unit));
            }
        }
        let mut seen = BTreeSet::new();
        let mut rows = Vec::with_capacity(edits.len());
        let mut steps = Vec::with_capacity(edits.len());
        for (index, edit) in edits.into_iter().enumerate() {
            let (id, value) =
                edit.ok_or_else(|| row_error(index, CommandError::InvalidParams("each edit needs only a part UUID and a value string".into())))?;
            if !seen.insert(id) {
                return Err(row_error(index, CommandError::InvalidParams(format!("part instance {id} appears more than once"))).into());
            }
            let part = parts.get(&id).ok_or_else(|| row_error(index, CommandError::NotFound(format!("unknown part instance {id}"))))?;
            if part.definition.power_terminal().is_some() {
                return Err(row_error(index, CommandError::InvalidParams("power-marker values name global nets".into())).into());
            }
            let (sheet, unit) =
                units.get(&part.ordinal).ok_or_else(|| row_error(index, CommandError::NotFound(format!("part instance {id} has no placed unit"))))?;
            let symbol = project
                .object_uuid(identity::Kind::Symbol, unit.ordinal)
                .ok_or_else(|| row_error(index, CommandError::NotFound(format!("placed unit for part instance {id} has no UUID"))))?;
            steps.push(json!({"command":SET_SYMBOL_FIELDS,"params":{
                "sheet":sheet,"symbol":symbol,"reference":part.reference(),"value":value
            }}));
            rows.push((id, *part));
        }
        let staged = self.stage_net_neutral_steps(&steps)?;
        let mut changes = Vec::new();
        if let Some(candidate) = &staged {
            for (index, (id, before)) in rows.into_iter().enumerate() {
                let after = candidate
                    .components
                    .get(&before.ordinal)
                    .ok_or_else(|| row_error(index, CommandError::NotFound(format!("unknown staged part instance {id}"))))?;
                let prior_requirement = primary_requirement(before);
                let next_requirement = primary_requirement(after);
                if before.value() != after.value() || prior_requirement != next_requirement {
                    let mut change = json!({"part":id,"before":before.value(),"after":after.value()});
                    if prior_requirement != next_requirement
                        && let Some(fields) = change.as_object_mut()
                    {
                        fields.insert("primary_requirement".into(), json!({"before":prior_requirement,"after":next_requirement}));
                    }
                    changes.push(change);
                }
            }
        }
        let apply = staged.filter(|_| !dry_run);
        let revision = apply.as_ref().map_or(self.revision(), |p| (self.revision() + 1).max(p.highest_id()));
        let reply = json!({"revision":revision,"dry_run":dry_run,"count":changes.len(),"changes":changes});
        check_reply(&reply, apply.is_some())?;
        if let Some(candidate) = apply {
            self.publish_staged_transaction(candidate);
            self.report_committed(EDIT_VALUES, params);
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests;
