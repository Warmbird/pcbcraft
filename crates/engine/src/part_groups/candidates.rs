//! Read-only part-field filter previews. A filter only lists candidate part instances for
//! review; adding them to a group is an ordinary explicit `part_instances.set_groups` edit.
//! Nothing filter-based is saved, and nothing is re-derived when the project is edited or opened.
use super::part_instance_address;
use crate::{
    CommandError, Session,
    glob::{Glob, validate_pattern},
};
use serde_json::{Value, json};

/// Longest field name, matching the part-field name limit.
pub(crate) const MAX_FIELD_NAME_CHARS: usize = 64;

/// Field names follow the part-field limits: 1–64 trimmed characters without control characters.
pub(crate) fn validate_field(field: &str) -> Result<(), String> {
    if field.is_empty() || field.trim() != field || field.chars().count() > MAX_FIELD_NAME_CHARS || field.chars().any(char::is_control) {
        return Err(format!("Field names must contain 1–{MAX_FIELD_NAME_CHARS} trimmed characters without control characters."));
    }
    Ok(())
}

impl Session {
    /// List every part instance whose optional field named exactly `field` has a value matching
    /// the case-sensitive `pattern`, with its current complete explicit group set, in part-instance
    /// order. The query changes no snapshot, saved bytes, history or dirty state, and keeps no filter.
    pub(crate) fn find_part_group_candidates(&self, params: &Value) -> Result<Value, CommandError> {
        let text = |name: &str| params[name].as_str().ok_or_else(|| CommandError::InvalidParams(format!("`{name}` must be a string.")));
        let (field, pattern) = (text("field")?, text("pattern")?);
        validate_field(field).map_err(CommandError::InvalidParams)?;
        validate_pattern(pattern).map_err(CommandError::InvalidParams)?;
        let project = self.open_project()?;
        let glob = Glob::new(pattern);
        let candidates: Vec<Value> = project
            .part_instance_map()
            .iter()
            .filter_map(|(key, part)| {
                // A part instance without the field never matches; with a repeated name, any copy may.
                let value = part.metadata.fields.values().find(|entry| entry.name == field && glob.matches(&entry.value))?;
                let groups: Vec<_> = project.groups_of_part_instance(*key).collect();
                Some(json!({"part_instance":part_instance_address(*key),"value":value.value,"groups":groups}))
            })
            .collect();
        Ok(json!({"revision":self.revision(),"field":field,"pattern":pattern,"candidates":candidates}))
    }
}
