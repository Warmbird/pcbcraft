//! Resolve a single dimension for one board object without editing the project.
use super::{CommandError, Project, Property, Rule, Scope, Uuid, Value, json};
use serde::Deserialize;
use std::{cmp::Reverse, collections::BTreeSet};

/// Which enable flag participates in the lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Interactive checks.
    Live,
    /// Full design checks.
    Full,
}

/// Winning authored scope and its resolved dimension, including the shared source if present.
#[derive(Clone, Copy, Debug)]
pub struct Resolved<'a> {
    pub rule: &'a Rule,
    pub rule_set: Option<&'a super::RuleSet>,
    pub value_nm: i64,
}

impl Scope {
    fn matches(&self, board: Uuid, net: Option<Uuid>, classes: &BTreeSet<Uuid>) -> bool {
        self.class_pair.is_none()
            && self.boards.as_ref().is_none_or(|ids| ids.contains(&board))
            && self.nets.as_ref().is_none_or(|ids| net.is_some_and(|id| ids.contains(&id)))
            && self.net_classes.as_ref().is_none_or(|ids| ids.iter().any(|id| classes.contains(id)))
    }
}

impl Project {
    /// Select the most specific enabled rule for one kind. Class membership comes from the
    /// current persistent net, never a caller-supplied class list. An object without a net
    /// matches only board and project scopes. Equal priorities at one level favor the lowest UUID.
    pub fn resolve_design_rule(&self, board: Uuid, net: Option<Uuid>, kind: Property, mode: Mode) -> Result<Option<Resolved<'_>>, CommandError> {
        self.resolve_design_rule_on_layer(board, net, None, kind, mode)
    }

    /// Match an optional layer against the addressed board. Without a layer, skip all layer selectors.
    pub fn resolve_design_rule_on_layer(
        &self,
        board: Uuid,
        net: Option<Uuid>,
        layer: Option<Uuid>,
        kind: Property,
        mode: Mode,
    ) -> Result<Option<Resolved<'_>>, CommandError> {
        let view = self.boards().find(|view| view.target.board == board).ok_or_else(|| CommandError::NotFound(format!("Unknown board {board}.")))?;
        let context = super::layers::LayerContext::new(view.setup(), layer)?;
        let mut classes = BTreeSet::new();
        if let Some(id) = net {
            let record = self.net_registry.canonical_record(id).ok_or_else(|| CommandError::NotFound(format!("Unknown net {id}.")))?;
            if !matches!(record.state, crate::nets::State::Active {}) {
                return Err(CommandError::Unavailable("Design rule resolution needs an active net.".into()));
            }
            classes.extend(record.class_bindings.iter().map(|binding| binding.class));
        }
        self.design_rules()
            .iter()
            .map(AsRef::as_ref)
            .filter(|rule: &&Rule| {
                let enabled = match mode {
                    Mode::Live => rule.enabled.live,
                    Mode::Full => rule.enabled.full,
                };
                enabled && rule.kind == kind && rule.scope.matches(board, net, &classes) && context.matches(&rule.scope)
            })
            .max_by_key(|rule| (rule.scope.level(), rule.scope.layer_rank(), rule.priority, Reverse(rule.id)))
            .map(|rule| {
                let (value_nm, source) = self.design_rules.dimension(rule)?;
                Ok(Resolved { rule, rule_set: source.map(AsRef::as_ref), value_nm })
            })
            .transpose()
    }
}

pub(crate) struct Query {
    pub(super) board: Uuid,
    pub(super) net: Option<Uuid>,
    pub(super) layer: Option<Uuid>,
    pub(super) kind: Property,
    pub(super) mode: Mode,
}

pub(crate) fn parse_query(value: &Value) -> Result<Query, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Raw {
        board: Uuid,
        #[serde(default, deserialize_with = "crate::persistence::present")]
        net: Option<Uuid>,
        #[serde(default, deserialize_with = "crate::persistence::present")]
        layer: Option<Uuid>,
        #[serde(deserialize_with = "super::rule_kind")]
        kind: Property,
        mode: String,
    }
    let Raw { board, net, layer, kind, mode } = super::object(value).map_err(|error| error.to_string())?;
    if layer == Some(Uuid::nil()) {
        return Err("Expected a non-nil layer UUID.".into());
    }
    let mode = match mode.as_str() {
        "live" => Mode::Live,
        "full" => Mode::Full,
        _ => return Err("Expected live or full.".into()),
    };
    Ok(Query { board, net, layer, kind, mode })
}

pub(crate) fn query_schema() -> Value {
    let kinds: Vec<_> = Property::ALL.iter().map(|kind| kind.as_str()).collect();
    json!({"type":"object","additionalProperties":false,"required":["board","kind","mode"],"properties":{
        "board":{"type":"string","format":"uuid"},"net":{"type":"string","format":"uuid"},
        "layer":crate::non_nil_uuid_schema(),
        "kind":{"type":"string","enum":kinds},"mode":{"type":"string","enum":["live","full"]}
    }})
}
