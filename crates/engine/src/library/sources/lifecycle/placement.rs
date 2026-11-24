//! Placement findings from the adopted lifecycle policy. They advise; they never refuse a placement.

use super::{Key, OnPlace, Reference};
use crate::{CommandError, PartInstance, Project, Session, library::sources::Kind};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// List placed parts whose adopted lifecycle state the project policy maps to `warn`.
pub const FINDINGS: &str = "project.lifecycle_findings";
/// One finding kind for a placed revision in a state that needs attention, whatever decided the state.
pub const PLACED_REVISION_STATE: &str = "placed_revision_state";

/// Where the state of the placed revision came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StateSource {
    /// A publisher assertion adopted into the project, read through the project policy.
    LifecycleAssessment,
}

/// A placed part instance and the exact revision whose state the policy maps to `warn`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlacedRevisionState {
    pub kind: &'static str,
    pub instance: String,
    pub reference: String,
    pub revision: Key,
    pub state: String,
    pub state_source: StateSource,
    pub assertion: Reference,
}

/// The exact revisions a part instance places: its reusable part, if selected, and its symbol.
fn placed_revisions(part: &PartInstance) -> Vec<Key> {
    let symbol = &part.definition;
    let mut keys = Vec::with_capacity(2);
    if let Some(selection) = &part.part {
        let definition = &selection.resolved.definition;
        keys.push(Key { library: definition.library.clone(), kind: Kind::Part, id: definition.id.clone(), revision: definition.revision });
    }
    keys.push(Key { library: symbol.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: symbol.revision() });
    keys
}

impl Project {
    /// Findings for the given component IDs, or all placed parts when `only` is None, in component
    /// order. No assessment, an unknown scheme or an unmapped state gives no finding.
    pub(crate) fn placed_revision_states(&self, only: Option<&BTreeSet<u64>>) -> Vec<PlacedRevisionState> {
        let lifecycle = self.lifecycle();
        self.components()
            .filter(|part| only.is_none_or(|ids| ids.contains(&part.ordinal)))
            .flat_map(|part| {
                placed_revisions(part).into_iter().filter_map(move |revision| {
                    let (assertion, on_place) = lifecycle.on_place(&revision)?;
                    (on_place == OnPlace::Warn).then(|| PlacedRevisionState {
                        kind: PLACED_REVISION_STATE,
                        instance: part.id(),
                        reference: part.reference().into(),
                        state: assertion.state.clone(),
                        state_source: StateSource::LifecycleAssessment,
                        assertion: assertion.address.clone(),
                        revision,
                    })
                })
            })
            .collect()
    }

    /// The IDs of the current part instances, to tell which ones a placement added.
    pub(crate) fn component_ids(&self) -> BTreeSet<u64> {
        self.components().map(|part| part.ordinal).collect()
    }
}

impl Session {
    /// Report placed parts under the current policy without editing them or needing live sources.
    pub(crate) fn lifecycle_findings(&self, params: &Value) -> Result<Value, CommandError> {
        crate::check_params(&super::COMMANDS[3], params)?;
        let project = self.open_project()?;
        Ok(json!({"project":project.id(),"revision":self.revision(),"findings":project.placed_revision_states(None)}))
    }
}
