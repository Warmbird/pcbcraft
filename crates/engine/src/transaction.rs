//! Ordered document edits staged away from live history, then published together.

use serde_json::{Value, json};
use std::sync::Arc;

use crate::{
    ADD_DRAWING, ASSIGN_FOOTPRINT, Command, CommandError, DELETE_DRAWING, EXPECTED_REVISION, Param, ParamKind, Project, SET_DRAWING,
    SET_FOOTPRINT_REFERENCE_OFFSET, SET_FOOTPRINT_REFERENCE_TEXT, SET_PLACEMENT_ORIGIN, SET_SYMBOL_FIELDS, Session, command,
};

/// Apply an ordered list of existing document edits as one undoable command.
pub const APPLY_TRANSACTION: &str = "edit.transaction";
pub(crate) const MAX_STEPS: usize = 256;
// Leave room within the live control frame for authentication and the request envelope.
const MAX_PARAMS_BYTES: usize = 48 * 1024;

/// Reject an oversized transaction before transport or staging. The byte budget measures the
/// compact UTF-8 JSON encoding of the entire command parameter object, not the incoming frame.
pub fn check_transaction_budget(params: &Value) -> Result<(), CommandError> {
    if params.get("steps").and_then(Value::as_array).is_some_and(|steps| steps.len() > MAX_STEPS) {
        return Err(CommandError::CapExceeded(format!("a transaction takes at most {MAX_STEPS} steps")));
    }
    let bytes = serde_json::to_vec(params).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    if bytes.len() > MAX_PARAMS_BYTES {
        return Err(CommandError::CapExceeded(format!("transaction parameters exceed {MAX_PARAMS_BYTES} bytes of compact JSON")));
    }
    Ok(())
}

// Admit only synchronous document edits that do not need a preview token, perform transport or
// file operations, or return intermediate data. Discovery and execution share this allowlist.
const STEP_COMMANDS: &[&str] = &[
    ADD_DRAWING,
    ASSIGN_FOOTPRINT,
    DELETE_DRAWING,
    SET_DRAWING,
    SET_FOOTPRINT_REFERENCE_OFFSET,
    SET_FOOTPRINT_REFERENCE_TEXT,
    SET_PLACEMENT_ORIGIN,
    SET_SYMBOL_FIELDS,
];

pub(super) const COMMAND: Command = Command {
    id: APPLY_TRANSACTION,
    title: "Apply Edit Transaction",
    summary: "Apply supported document edits in order as one Undo step. A refused step changes nothing and reports its zero-based index.",
    params: &[
        EXPECTED_REVISION,
        Param {
            name: "steps",
            kind: ParamKind::TransactionSteps,
            required: true,
            summary: "Ordered edits. Use each command's normal parameters except expected_revision, which belongs to the transaction.",
        },
    ],
};

/// Describe batch size, step envelope and allowed command IDs without duplicating child schemas.
pub(super) fn steps_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_STEPS,"items":{
        "type":"object","additionalProperties":false,"required":["command","params"],"properties":{
            "command":{"type":"string","enum":STEP_COMMANDS},
            "params":{"type":"object","not":{"required":[EXPECTED_REVISION.name]}}
        },
        "if":{"properties":{"command":{"const":SET_SYMBOL_FIELDS}}},
        "then":{"properties":{"params":{"not":{"required":["dry_run"],"properties":{"dry_run":{"const":true}}}}}}
    }})
}

impl Session {
    /// Publish the prepared snapshot as one live history entry, unless every step was a no-op.
    pub(super) fn apply_transaction(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        check_transaction_budget(params)?;
        let steps =
            params.get("steps").and_then(Value::as_array).ok_or_else(|| CommandError::InvalidParams("steps must be a nonempty array".into()))?;
        if let Some(project) = self.stage_transaction(steps)? {
            self.publish_staged_transaction(project);
        }
        Ok(())
    }

    /// Use ordinary command validation against each preceding candidate, without publishing.
    /// Return the final snapshot for a preview or apply. A refusal drops all staging state.
    pub(crate) fn stage_transaction(&self, steps: &[Value]) -> Result<Option<Arc<Project>>, CommandError> {
        self.stage_steps(steps, false)
    }

    /// Stage steps whose later steps never read reconciled net identities, such as non-power
    /// value cells. Each step skips net reconciliation and object-ID assignment, as a
    /// sheet-scoped edit does inside its own transaction; the final candidate is then prepared
    /// once against the live snapshot, with the same checks as any other edit. The whole-project
    /// net graphs are therefore built once per batch, not once per row.
    pub(crate) fn stage_net_neutral_steps(&self, steps: &[Value]) -> Result<Option<Arc<Project>>, CommandError> {
        let Some(candidate) = self.stage_steps(steps, true)? else {
            return Ok(None);
        };
        let (project, _) = self.prepare_change(Arc::unwrap_or_clone(candidate))?;
        Ok(Some(Arc::new(project)))
    }

    /// Apply each step to a private staging session; the live snapshot and history stay untouched.
    fn stage_steps(&self, steps: &[Value], defer_net_reconciliation: bool) -> Result<Option<Arc<Project>>, CommandError> {
        if steps.len() > MAX_STEPS {
            return Err(CommandError::CapExceeded(format!("a transaction takes at most {MAX_STEPS} steps")));
        }
        let mut staged = Self {
            project: self.project.clone(),
            revision: self.revision,
            history_root_revision: self.history_root_revision,
            defer_net_reconciliation,
            ..Self::with_libraries(self.libraries.clone())
        };
        for (index, step) in steps.iter().enumerate() {
            staged.apply_transaction_step(step).map_err(|source| CommandError::TransactionStep { index, source: Box::new(source) })?;
            // Keep only the current staging snapshot, not a history of intermediate candidates.
            staged.undo.clear();
        }
        if staged.revision == self.revision {
            return Ok(None);
        }
        staged.project.map(Some).ok_or_else(|| CommandError::Unavailable("transaction has no project".into()))
    }

    /// Publish a final snapshot prepared by `stage_transaction` or `stage_net_neutral_steps`
    /// as one live Undo entry.
    pub(crate) fn publish_staged_transaction(&mut self, project: Arc<Project>) {
        let highest = project.highest_id();
        self.publish_change(project, highest);
    }

    /// Reject malformed, unknown or ineligible steps before dispatch. The outer guard is the
    /// only client revision; the child receives the staging revision required by its handler.
    fn apply_transaction_step(&mut self, step: &Value) -> Result<(), CommandError> {
        let invalid = || CommandError::InvalidParams("a transaction step needs only a command string and a params object".into());
        let entry = step.as_object().filter(|entry| entry.len() == 2).ok_or_else(invalid)?;
        let id = entry.get("command").and_then(Value::as_str).ok_or_else(invalid)?;
        let params = entry.get("params").and_then(Value::as_object).ok_or_else(invalid)?;
        let child = command(id).ok_or_else(|| CommandError::Unknown(id.to_owned()))?;
        if !STEP_COMMANDS.contains(&child.id) {
            return Err(CommandError::InvalidParams(format!("`{id}` cannot run in an edit transaction")));
        }
        if params.contains_key(EXPECTED_REVISION.name) {
            return Err(CommandError::InvalidParams("expected_revision belongs to the transaction, not its steps".into()));
        }
        if child.id == SET_SYMBOL_FIELDS && params.get("dry_run").and_then(Value::as_bool) == Some(true) {
            return Err(CommandError::InvalidParams(format!("`{id}` with dry_run: true cannot run in an edit transaction")));
        }
        let mut params = params.clone();
        params.insert(EXPECTED_REVISION.name.into(), json!(self.revision));
        self.apply(child.id, &Value::Object(params))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
