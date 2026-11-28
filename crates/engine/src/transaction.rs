//! Ordered document edits staged away from live history, then published together.

use serde_json::{Value, json};

use crate::{
    ADD_DRAWING, ASSIGN_FOOTPRINT, Command, CommandError, DELETE_DRAWING, EXPECTED_REVISION, Param, ParamKind, SET_DRAWING,
    SET_FOOTPRINT_REFERENCE_OFFSET, SET_FOOTPRINT_REFERENCE_TEXT, SET_PLACEMENT_ORIGIN, SET_SYMBOL_FIELDS, Session, command,
};

/// Apply an ordered list of existing document edits as one undoable command.
pub const APPLY_TRANSACTION: &str = "edit.transaction";
const MAX_STEPS: usize = 256;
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
    /// Stage each child using ordinary command validation against the preceding candidate. A
    /// refusal drops the staging session, including its history and any allocated objects.
    /// The final snapshot has already been prepared and needs only one live history publication.
    pub(super) fn apply_transaction(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        check_transaction_budget(params)?;
        let steps =
            params.get("steps").and_then(Value::as_array).ok_or_else(|| CommandError::InvalidParams("steps must be a nonempty array".into()))?;
        let mut staged = Self {
            project: self.project.clone(),
            revision: self.revision,
            history_root_revision: self.history_root_revision,
            ..Self::with_libraries(self.libraries.clone())
        };
        for (index, step) in steps.iter().enumerate() {
            staged.apply_transaction_step(step).map_err(|source| CommandError::TransactionStep { index, source: Box::new(source) })?;
            // Keep only the current staging snapshot, not a history of intermediate candidates.
            staged.undo.clear();
        }
        if staged.revision != self.revision {
            let project = staged.project.ok_or_else(|| CommandError::Unavailable("transaction has no project".into()))?;
            let highest = project.highest_id();
            self.publish_change(project, highest);
        }
        Ok(())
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
