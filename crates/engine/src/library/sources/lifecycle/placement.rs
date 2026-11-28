//! Placement findings from the adopted lifecycle policy. They advise; they never refuse a placement.

use super::{Assessments, Key, OnPlace, Reference};
use crate::{CommandError, PartInstance, Project, Session, library::sources::Kind};
use serde::Serialize;
use serde_json::{Value, json};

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

/// Ordinary new placements, excluding additional units, paste, and changes to an existing part.
pub fn is_advised_placement(id: &str) -> bool {
    matches!(id, crate::PLACE_SYMBOL | crate::PLACE_RESISTOR | crate::part_instances::PLACE_PART)
}

#[cfg(test)]
std::thread_local! {
    pub(super) static ADVISORY_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Check only this instance's exact reusable part (if selected) and symbol, in that order.
fn revision_states<'a>(lifecycle: &'a Assessments, part: &'a PartInstance) -> impl Iterator<Item = PlacedRevisionState> + 'a {
    #[cfg(test)]
    ADVISORY_VISITS.with(|count| count.set(count.get() + 1));
    let symbol = &part.definition;
    let reusable = part.part.as_ref().map(|selection| {
        let definition = &selection.resolved.definition;
        Key { library: definition.library.clone(), kind: Kind::Part, id: definition.id.clone(), revision: definition.revision }
    });
    reusable
        .into_iter()
        .chain(std::iter::once(Key { library: symbol.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: symbol.revision() }))
        .filter_map(move |revision| {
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
}

impl Project {
    /// Resolve a committed ordinal in the component map, without traversing other placements.
    pub(crate) fn new_placement_states(&self, ordinal: u64) -> Vec<PlacedRevisionState> {
        if !self.lifecycle.warns_on_placement() {
            return Vec::new();
        }
        self.components.get(&ordinal).into_iter().flat_map(|part| revision_states(&self.lifecycle, part)).collect()
    }

    /// The explicit warning list visits all components once, in component order, only on demand.
    pub(crate) fn placed_revision_states(&self) -> Vec<PlacedRevisionState> {
        if !self.lifecycle.warns_on_placement() {
            return Vec::new();
        }
        self.components().flat_map(|part| revision_states(&self.lifecycle, part)).collect()
    }
}

impl Session {
    /// Report placed parts under the current policy without editing them or needing live sources.
    pub(crate) fn lifecycle_findings(&self, params: &Value) -> Result<Value, CommandError> {
        crate::check_params(&super::COMMANDS[3], params)?;
        let project = self.open_project()?;
        Ok(json!({"project":project.id(),"revision":self.revision(),"findings":project.placed_revision_states()}))
    }
}
