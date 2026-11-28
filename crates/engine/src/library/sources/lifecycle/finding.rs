//! Shared advisory emitted when a placed library revision needs attention.

use super::{Key, Reference};
use serde::Serialize;

/// The one finding kind for a placed revision in a state that needs attention.
pub const PLACED_REVISION_STATE: &str = "placed_revision_state";

/// Which state was evaluated, not the publisher of the underlying assertion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StateSource {
    /// The revision's state, classified by the project as not released.
    RevisionState,
}

/// A placed instance and the exact revision and state that warrant an advisory.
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

impl PlacedRevisionState {
    /// Construct the revision-state form with the shared kind and its fixed provenance.
    pub(crate) fn from_revision_state(instance: String, reference: String, revision: Key, state: String, assertion: Reference) -> Self {
        Self { kind: PLACED_REVISION_STATE, instance, reference, revision, state, state_source: StateSource::RevisionState, assertion }
    }
}
