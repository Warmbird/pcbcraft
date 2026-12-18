//! The project's own pin-type conflict table: its sparse, diffable storage and the one
//! undoable command that edits it.
//!
//! A project stores only the cells that differ from the documented default
//! [`ConflictTable`], one sorted `"<first>:<second>": "<severity>"` line per cell. A project
//! whose table equals the defaults omits the field; resetting restores the previous envelope.
//! The ERC dialog's Conflict table tab, the engine and MCP all edit the table through
//! [`SET_PIN_CONFLICT`].

use super::conflict_table::{ConflictPair, ConflictSeverity, ConflictTable};
use crate::{CommandError, Project, Session};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// Set one cell of the project's pin-type conflict table, or reset the whole table.
pub const SET_PIN_CONFLICT: &str = "schematic.set_erc_pin_conflict";

/// Read the stored sparse cells: canonical keys in canonical table order, each at most once,
/// never a default value. An empty object is refused because a default table is stored by
/// omitting the field.
pub(crate) fn read_overrides<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<BTreeMap<ConflictPair, ConflictSeverity>>, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = BTreeMap<ConflictPair, ConflictSeverity>;

        /// Describe the stored table in malformed-input diagnostics.
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of ERC pin-conflict cells to severities")
        }

        /// Bound the map by the table size and refuse anything a save would not write.
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            use serde::de::Error;
            let mut cells = BTreeMap::new();
            let mut previous: Option<ConflictPair> = None;
            while let Some(key) = map.next_key::<String>()? {
                let pair = ConflictPair::parse_key(&key)
                    .filter(|pair| pair.key() == key)
                    .ok_or_else(|| M::Error::custom(format!("unknown or non-canonical ERC pin-conflict cell `{key}`")))?;
                let severity: ConflictSeverity = map.next_value()?;
                if severity == ConflictTable::default_cell(pair.first(), pair.second()).severity {
                    return Err(M::Error::custom(format!("ERC pin-conflict cell `{key}` repeats its default; omit it")));
                }
                if cells.insert(pair, severity).is_some() {
                    return Err(M::Error::custom(format!("duplicate ERC pin-conflict cell `{key}`")));
                }
                if previous.is_some_and(|prev| pair < prev) {
                    return Err(M::Error::custom(format!("ERC pin-conflict cell `{key}` is out of canonical table order")));
                }
                previous = Some(pair);
            }
            if cells.is_empty() {
                return Err(M::Error::custom("an empty ERC pin-conflict table must be omitted"));
            }
            Ok(cells)
        }
    }
    deserializer.deserialize_map(Visitor).map(Some)
}

/// Write the sparse cells, one sorted line each, so changing one cell changes one line.
/// Writes nothing for the default table.
pub(crate) fn write_overrides(bytes: &mut Vec<u8>, table: &ConflictTable) {
    let overrides = table.overrides();
    if overrides.is_empty() {
        return;
    }
    bytes.extend_from_slice(b"  \"erc_pin_conflicts\": {\n");
    for (index, (pair, severity)) in overrides.iter().enumerate() {
        let comma = if index + 1 == overrides.len() { "" } else { "," };
        // Keys and severities are fixed ASCII identifiers; no JSON escaping is needed.
        bytes.extend_from_slice(format!("    \"{}\": \"{}\"{comma}\n", pair.key(), severity.as_str()).as_bytes());
    }
    bytes.extend_from_slice(b"  },\n");
}

impl Project {
    /// The pin-type conflict table this project's ERC uses: the documented defaults unless
    /// the project changed some cells.
    pub fn erc_pin_conflicts(&self) -> &ConflictTable {
        &self.erc_pin_conflicts
    }
}

impl Session {
    /// Validate, report and (unless a dry run or no change) commit one table edit as one
    /// undoable revision. Wiring, components and every other project record are unchanged.
    pub(crate) fn set_erc_pin_conflict(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let invalid = |reason: &str| CommandError::InvalidParams(reason.to_owned());
        let reset = params["reset"].as_bool().unwrap_or(false);
        let dry_run = params["dry_run"].as_bool().unwrap_or(false);
        let original = self.open_project()?;
        let mut table = original.erc_pin_conflicts().clone();
        let mut report = json!({"dry_run": dry_run});
        if reset {
            if !params["cell"].is_null() || !params["severity"].is_null() {
                return Err(invalid("A reset takes no cell or severity."));
            }
            report["reset"] = json!(true);
            table.reset_to_defaults();
        } else {
            let pair = params["cell"]
                .as_str()
                .and_then(|key| ConflictPair::parse_key(key).filter(|pair| pair.key() == key))
                .ok_or_else(|| invalid("Expected a canonical ERC pin-conflict cell `<first>:<second>`."))?;
            let severity = params["severity"].as_str().and_then(ConflictSeverity::parse).ok_or_else(|| invalid("Expected ok, warning or error."))?;
            let default = ConflictTable::default_cell(pair.first(), pair.second()).severity;
            report["cell"] = json!(pair.key());
            report["before"] = json!(table.get(pair.first(), pair.second()));
            report["after"] = json!(severity);
            report["default"] = json!(default);
            table.set(pair.first(), pair.second(), severity);
        }
        let changed = table != *original.erc_pin_conflicts();
        report["changed"] = json!(changed);
        report["customized_cells"] = json!(table.overrides().len());
        if changed && !table.is_default() && !original.supports_pin_function_storage() {
            return Err(invalid("A project pin-conflict table requires current project storage."));
        }
        if changed {
            let mut project = original.clone();
            project.erc_pin_conflicts = Arc::new(table);
            let project = Arc::new(project);
            // Both paths must reject a candidate that the native writer cannot save.
            crate::persistence::encode_documents(project.clone()).map_err(CommandError::InvalidParams)?;
            if !dry_run {
                // The table owns no identity or topology; no general edit preparation is needed.
                self.publish_change(project, self.revision);
            }
        }
        report["revision"] = json!(self.revision());
        Ok(report)
    }
}

#[cfg(test)]
mod tests;
