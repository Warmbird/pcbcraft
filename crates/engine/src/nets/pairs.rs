//! Differential relationships reference identities in their owning registry, not net names.

use super::Registry;
use serde::{Deserialize, Serialize, de};
use std::{collections::BTreeSet, fmt, sync::Arc};
use uuid::Uuid;

/// Each member belongs to at most one pair within the registry's 4,096 net identities.
pub const MAX_PAIRS: usize = super::MAX_RECORDS / 2;
/// Pair display names use the same character bound as authored net names.
pub const MAX_PAIR_NAME_CHARS: usize = 200;

/// Stored review intent, independent of physical analysis or routing qualification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PairState {
    /// Authored relationship with no stored request for review; not proof of electrical validity.
    Active {},
    /// Retained intent awaiting explicit review; member identities are not silently replaced.
    NeedsReview {
        /// Human-readable review context; trimmed, control-free and at most 200 characters.
        reason: String,
    },
}

impl Default for PairState {
    /// Omitted review state is active intent, with no extra state fields accepted on disk.
    fn default() -> Self {
        Self::Active {}
    }
}

impl PairState {
    /// Canonical records omit the default state without changing its meaning on reopen.
    fn is_active(&self) -> bool {
        matches!(self, Self::Active {})
    }
}

/// One relationship in the registry's project and schematic/board scope.
/// Positive and negative are persistent net UUIDs, including retained historical identities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    /// Independent relationship identity, stable through member/display-name edits.
    pub id: Uuid,
    /// Positive member's persistent identity in this registry.
    pub positive: Uuid,
    /// Negative member's persistent identity in this registry.
    pub negative: Uuid,
    /// Display name, not an identity or suffix-derived membership rule.
    pub name: String,
    /// Omission means active; review context survives save/reopen without physical qualification.
    #[serde(default, skip_serializing_if = "PairState::is_active", deserialize_with = "stored_state")]
    pub state: PairState,
    /// Optional polarity policy. Omission means `Unspecified` (warning); only `required` and
    /// `inversion_allowed` are written on disk so legacy projects preserve existing bytes.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "stored_polarity_policy")]
    pub polarity_policy: Option<PolarityPolicy>,
}

impl Pair {
    /// Effective polarity policy when evaluating ERC or inspecting the pair.
    pub fn effective_polarity_policy(&self) -> PolarityPolicy {
        self.polarity_policy.unwrap_or(PolarityPolicy::Unspecified)
    }

    /// Serialize the pair in the inspection shape, exposing the effective polarity policy
    /// while keeping stored `polarity_policy` absent when unspecified.
    pub fn inspect_json(&self) -> Result<serde_json::Value, String> {
        let mut value = serde_json::to_value(self).map_err(|error| error.to_string())?;
        value["effective_polarity_policy"] = serde_json::json!(self.effective_polarity_policy().as_str());
        Ok(value)
    }
}

/// How the electrical rules check treats a member wired to a pin of the opposite polarity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolarityPolicy {
    /// Default (including omitted legacy records): report a polarity swap as a warning.
    #[default]
    Unspecified,
    /// Polarity must match: report a polarity swap as an error.
    Required,
    /// Receivers tolerate lane inversion: report a polarity swap as an informational finding.
    InversionAllowed,
}

impl PolarityPolicy {
    /// Every value, in command and UI order.
    pub const ALL: [Self; 3] = [Self::Unspecified, Self::Required, Self::InversionAllowed];

    /// The command and file token.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unspecified => "unspecified",
            Self::Required => "required",
            Self::InversionAllowed => "inversion_allowed",
        }
    }

    /// Parse a command or file token.
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.as_str() == token)
    }
}

/// A stored `polarity_policy` must be `required` or `inversion_allowed`; omit for `unspecified`.
fn stored_polarity_policy<'de, D: de::Deserializer<'de>>(de: D) -> Result<Option<PolarityPolicy>, D::Error> {
    match PolarityPolicy::deserialize(de)? {
        PolarityPolicy::Unspecified => Err(de::Error::custom("omit polarity_policy instead of storing unspecified")),
        policy => Ok(Some(policy)),
    }
}

/// Native records and review states are keyed objects, never positional aliases.
/// Preserve the key stream for Serde's missing, duplicate and unknown field checks.
fn stored_object<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(de: D, expected: &'static str) -> Result<T, D::Error> {
    struct Object<T>(&'static str, std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Object<T> {
        type Value = T;

        /// Describe the only allowed shape.
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str(self.0)
        }

        /// Decode the closed typed value directly from its map.
        fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(de::value::MapAccessDeserializer::new(map))
        }
    }
    de.deserialize_map(Object(expected, std::marker::PhantomData))
}

/// A present state must use the keyed native representation; omission defaults separately.
fn stored_state<'de, D: de::Deserializer<'de>>(de: D) -> Result<PairState, D::Error> {
    stored_object(de, "a differential pair state object")
}

/// Decode list members using the keyed native record shape.
struct StoredPair(Pair);

impl<'de> Deserialize<'de> for StoredPair {
    /// Refuse list items encoded as positional data.
    fn deserialize<D: de::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        stored_object(de, "a differential pair object").map(Self)
    }
}

/// An absent pair list is the only empty encoding; bound the number of retained decoded rows.
pub(super) fn stored_pairs<'de, D: de::Deserializer<'de>>(de: D) -> Result<Arc<Vec<Arc<Pair>>>, D::Error> {
    struct PairList;
    impl<'de> de::Visitor<'de> for PairList {
        type Value = Arc<Vec<Arc<Pair>>>;

        /// Describe the native list shape for type errors.
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a list of differential pair objects")
        }

        /// Decode up to the record limit, refusing even a single excess or an explicit empty list.
        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let invalid_length = || de::Error::custom("Pairs must be omitted or nonempty and bounded.");
            let mut pairs = Vec::new();
            while pairs.len() < MAX_PAIRS {
                let Some(StoredPair(pair)) = seq.next_element()? else {
                    return if pairs.is_empty() { Err(invalid_length()) } else { Ok(Arc::new(pairs)) };
                };
                pairs.push(Arc::new(pair));
            }
            if seq.next_element::<de::IgnoredAny>()?.is_some() {
                return Err(invalid_length());
            }
            Ok(Arc::new(pairs))
        }
    }
    de.deserialize_seq(PairList)
}

/// Names and review explanations are bounded authored display text, never identity keys.
pub(super) fn valid_text(text: &str) -> bool {
    !text.is_empty() && text.trim() == text && text.chars().count() <= MAX_PAIR_NAME_CHARS && !text.chars().any(char::is_control)
}

/// JSON Schema counts Unicode code points like `chars()`. List Unicode White_Space
/// explicitly because a validator's `\s` need not agree with Rust's `trim`.
pub(crate) fn text_schema(max_chars: usize) -> serde_json::Value {
    const EDGE: &str = "\\u0009-\\u000d\\u0020\\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000";
    serde_json::json!({"type":"string","minLength":1,"maxLength":max_chars,
        "not":{"pattern":format!("[\\u0000-\\u001f\\u007f-\\u009f]|^[{EDGE}]|[{EDGE}]$")}})
}

/// Bounded display-name schema shared by differential pair commands.
pub(crate) fn name_schema() -> serde_json::Value {
    text_schema(MAX_PAIR_NAME_CHARS)
}

/// Validate one stored pair at a time, keeping the canonical order and member claims
/// across batches. The caller supplies the identities of the unmodified net rows.
#[derive(Default)]
pub(super) struct PairValidation {
    members: BTreeSet<Uuid>,
    previous: Option<Uuid>,
}

impl PairValidation {
    /// Reject one malformed or conflicting relationship without traversing other rows.
    pub(super) fn row(&mut self, pair: &Pair, contains_net: impl Fn(Uuid) -> bool) -> Result<(), String> {
        if pair.id.is_nil() || self.previous.is_some_and(|id| id >= pair.id) || contains_net(pair.id) {
            return Err("Pairs require unique non-nil UUIDs in canonical order, distinct from net identities.".into());
        }
        if pair.positive == pair.negative || !contains_net(pair.positive) || !contains_net(pair.negative) {
            return Err("Pair members must be distinct persistent nets in the owning registry.".into());
        }
        if !self.members.insert(pair.positive) || !self.members.insert(pair.negative) {
            return Err("A net may belong to at most one differential pair.".into());
        }
        if !valid_text(&pair.name) {
            return Err("Pair names must be trimmed, nonempty, control-free and at most 200 characters.".into());
        }
        if let PairState::NeedsReview { reason } = &pair.state
            && !valid_text(reason)
        {
            return Err("Pair review reasons must be trimmed, nonempty, control-free and at most 200 characters.".into());
        }
        self.previous = Some(pair.id);
        Ok(())
    }
}

impl Registry {
    /// Reserve both net and pair identities against UUID collisions, independently of capacity.
    pub(super) fn reserved_ids(&self) -> BTreeSet<Uuid> {
        self.records.iter().map(|record| record.id).chain(self.pairs.iter().map(|pair| pair.id)).collect()
    }

    /// Sparse relationship intent selects the pair-capable native envelope only when present.
    pub(crate) fn has_pairs(&self) -> bool {
        !self.pairs.is_empty()
    }

    /// Whether any pair records an inversion choice, which only the newest project envelope stores.
    pub(crate) fn has_pair_inversion(&self) -> bool {
        self.pairs.iter().any(|pair| pair.polarity_policy.is_some())
    }

    /// Validate relationships within this registry; ownership comes from its single instance home.
    /// Historical members stay addressable without claiming a current routing/evaluation result.
    pub(crate) fn validate_pairs(&self) -> Result<(), String> {
        if self.pairs.is_empty() {
            return Ok(());
        }
        if self.pairs.len() > MAX_PAIRS {
            return Err("Differential pair count exceeds its limit.".into());
        }
        let nets: BTreeSet<_> = self.records.iter().map(|record| record.id).collect();
        let mut validation = PairValidation::default();
        for pair in self.pairs.iter() {
            validation.row(pair, |id| nets.contains(&id))?;
        }
        Ok(())
    }
}
/// Current schematic resolution of one persistent net referenced by a differential pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PairMemberStatus {
    /// The net is active and resolves to a current meaningful network.
    Active { network: usize, generated_number: Option<u32> },
    /// The net was removed from the schematic and retired.
    RetiredRemoved,
    /// The net was merged into another network and retired.
    RetiredMerged,
    /// The net was retired by explicit ambiguity resolution.
    RetiredResolution,
    /// The net split without a unique continuation and awaits resolution.
    Ambiguous,
    /// The net identity is absent or does not resolve to a current meaningful network.
    Missing,
}

/// Lazy, resumable graph state shared by synchronous and incremental differential-pair checks.
enum GraphState {
    Unstarted,
    Building(Box<super::graph::GraphBuilder>),
    Ready(Option<super::graph::Graph>),
}

/// Reusable, read-only differential-pair member resolver over one immutable project snapshot.
/// Builds the indexed anchor graph incrementally at most once (lazily, only when an active member
/// is checked) and borrows cached connectivity without deep-cloning or linear interface/record scans.
pub(crate) struct PairMemberResolver {
    graph: GraphState,
}

impl PairMemberResolver {
    /// Prepare a resolver without touching the schematic graph until an active member requires it.
    pub(crate) fn new() -> Self {
        Self { graph: GraphState::Unstarted }
    }

    /// Whether any declared pair references a currently active registry record that needs graph
    /// verification; retired/ambiguous/missing records resolve directly from `net_registry`.
    pub(crate) fn has_active_pair_member(project: &crate::Project) -> bool {
        project.net_registry.pairs.iter().any(|pair| {
            [pair.positive, pair.negative]
                .into_iter()
                .any(|member| matches!(project.net_registry.canonical_record(member).map(|record| &record.state), Some(super::State::Active {})))
        })
    }

    /// Advance bounded graph construction by up to `budget` builder steps; returns `true` once ready.
    pub(crate) fn step_graph(&mut self, project: &crate::Project, budget: usize) -> bool {
        if matches!(self.graph, GraphState::Ready(_)) {
            return true;
        }
        if matches!(self.graph, GraphState::Unstarted) {
            self.graph = GraphState::Building(Box::default());
        }
        if let GraphState::Building(builder) = &mut self.graph {
            for _ in 0..budget.max(1) {
                match builder.step(project) {
                    Ok(Some(graph)) => {
                        self.graph = GraphState::Ready(Some(graph));
                        return true;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        self.graph = GraphState::Ready(None);
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Build the indexed anchor graph once, if not yet prepared.
    pub(crate) fn ensure_graph(&mut self, project: &crate::Project) {
        match self.graph {
            GraphState::Ready(_) => {}
            GraphState::Unstarted => self.graph = GraphState::Ready(super::graph::Graph::build(project).ok()),
            GraphState::Building(_) => while !self.step_graph(project, 1024) {},
        }
    }

    /// Resolve one persistent net identity without promoting nets, mutating project state, or
    /// allocating display names.
    pub(crate) fn resolve(&mut self, project: &crate::Project, member: Uuid) -> PairMemberStatus {
        match project.net_registry.canonical_record(member) {
            None => PairMemberStatus::Missing,
            Some(record) => match &record.state {
                super::State::Retired { reason: super::Retirement::Removed, .. } => PairMemberStatus::RetiredRemoved,
                super::State::Retired { reason: super::Retirement::Merged, .. } => PairMemberStatus::RetiredMerged,
                super::State::Retired { reason: super::Retirement::Resolution, .. } => PairMemberStatus::RetiredResolution,
                super::State::Ambiguous { .. } => PairMemberStatus::Ambiguous,
                super::State::Active {} => {
                    self.ensure_graph(project);
                    if let GraphState::Ready(Some(graph)) = &self.graph
                        && let Some(index) = graph.network(&record.primary)
                        && graph.networks[index].meaningful()
                    {
                        PairMemberStatus::Active { network: index, generated_number: record.generated_number }
                    } else {
                        PairMemberStatus::Missing
                    }
                }
            },
        }
    }

    /// Borrow the canonical anchor set of a resolved active network, without cloning.
    pub(crate) fn network_anchors(&self, network_index: usize) -> Option<&std::collections::BTreeSet<super::Anchor>> {
        let GraphState::Ready(Some(graph)) = &self.graph else {
            return None;
        };
        graph.networks.get(network_index).map(|network| &network.anchors)
    }

    /// Resolve the display name of an active network only when a detailed finding needs it.
    pub(crate) fn active_name(&self, project: &crate::Project, network_index: usize, generated_number: Option<u32>) -> String {
        let GraphState::Ready(Some(graph)) = &self.graph else {
            return generated_number.map(|number| format!("Net-{number}")).unwrap_or_else(|| "Unresolved net".into());
        };
        let electrical = project.borrowed_electrical_connectivity();
        let network = &graph.networks[network_index];
        network
            .anchors
            .iter()
            .find_map(|anchor| {
                let endpoint = project.anchor_endpoint(anchor)?;
                let row = electrical.overview_net_index(endpoint)?;
                electrical.borrowed_net_name(row).map(str::to_owned)
            })
            .or_else(|| network.names.iter().next().cloned())
            .or_else(|| generated_number.map(|number| format!("Net-{number}")))
            .unwrap_or_else(|| "Unresolved net".into())
    }
}
