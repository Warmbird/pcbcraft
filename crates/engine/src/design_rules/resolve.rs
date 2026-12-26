//! Resolve a single dimension for one board object without editing the project.
use super::{CommandError, Level, Project, Property, Rule, Scope, Uuid, Value, json};
use crate::board::{fabrication_profile::FabricationProfile, view::BoardView};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type RuleGroups<'a> = BTreeMap<Property, Vec<&'a Rule>>;

/// Which enable flag participates in the lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Interactive checks.
    Live,
    /// Full design checks.
    Full,
}

impl Scope {
    fn matches(&self, board: Uuid, net: Option<Uuid>, classes: &BTreeSet<Uuid>) -> bool {
        self.boards.as_ref().is_none_or(|ids| ids.contains(&board))
            && self.nets.as_ref().is_none_or(|ids| net.is_some_and(|id| ids.contains(&id)))
            && self.net_classes.as_ref().is_none_or(|ids| ids.iter().any(|id| classes.contains(id)))
    }
}

/// A top-ranked input, without duplicating potentially large scope lists.
#[derive(Debug, Serialize)]
pub struct Contributor {
    pub id: Uuid,
    pub revision: u32,
    pub kind: Property,
    pub value_nm: i64,
}

/// Incompatible dimensions or equally ranked preferences that disagree.
#[derive(Debug, Serialize)]
pub struct Conflict {
    pub properties: Vec<Property>,
    pub message: &'static str,
}

/// One requested dimension and the sources of its value or conflicts.
#[derive(Debug, Default, Serialize)]
pub struct Resolution<'a> {
    pub level: Option<Level>,
    /// Representative of the tightest bound or agreed preference; absent if unresolved.
    pub winner: Option<&'a Rule>,
    pub contributors: Vec<Contributor>,
    pub conflicts: Vec<Conflict>,
}

/// Authored scope resolution and the limit after applying the board's fabrication floor.
#[derive(Debug)]
pub struct LimitResolution<'a> {
    /// Authored scope selection, contributors and conflicts.
    pub resolution: Resolution<'a>,
    /// Effective limit from the winner or board defaults, raised by any stricter profile minimum;
    /// absent when conflicts leave the dimension unresolved.
    pub value_nm: Option<i64>,
    /// Exact pin responsible for raising the limit, absent for ties, tighter design rules, or unresolved conflicts.
    pub profile: Option<&'a crate::board::fabrication_profile::Adoption>,
}

/// Keep the tightest bound, or require agreement for preferences. Rules arrive in UUID
/// order, so the first equivalent representative is stable without ranking values by ID.
fn combine<'a>(rules: &[&'a Rule]) -> Option<&'a Rule> {
    let mut best = *rules.first()?;
    for &rule in &rules[1..] {
        if rule.value_nm == best.value_nm {
            continue;
        }
        if rule.kind.is_preference() {
            return None;
        }
        let tighter = if rule.kind.is_maximum() { rule.value_nm < best.value_nm } else { rule.value_nm > best.value_nm };
        if tighter {
            best = rule;
        }
    }
    Some(best)
}

impl Project {
    /// Resolve one dimension for a board object without changing the authored rule or board defaults.
    pub fn resolve_design_limit(&self, board: Uuid, net: Option<Uuid>, kind: Property, mode: Mode) -> Result<LimitResolution<'_>, CommandError> {
        let (view, groups) = self.matching_rule_groups(board, net, kind, mode)?;
        let base = view.base_rules().values;
        let (resolution, unresolved) = resolve_groups(&groups, kind, view.pinned_fabrication_profile(), Some(&base));
        if unresolved {
            return Ok(LimitResolution { resolution, value_nm: None, profile: None });
        }
        let value_nm = resolution.winner.map_or_else(|| kind.value(&base), |rule| rule.value_nm);
        if let Some(minimum) = view.pinned_fabrication_profile().and_then(|profile| profile.minimum(kind.as_str())).filter(|n| *n > value_nm) {
            return Ok(LimitResolution { resolution, value_nm: Some(minimum), profile: view.fabrication_profile() });
        }
        Ok(LimitResolution { resolution, value_nm: Some(value_nm), profile: None })
    }

    /// Resolve enabled rules for one object using its current class bindings. Without a net
    /// only board and project scopes match. Rank each kind by level then priority before
    /// combining ties and checking related dimensions. A kind outside [`super::RULE_KINDS`]
    /// returns `InvalidParams`; a supported kind with no matching rule gives an empty result.
    pub fn resolve_design_rule(&self, board: Uuid, net: Option<Uuid>, kind: Property, mode: Mode) -> Result<Resolution<'_>, CommandError> {
        let (_, groups) = self.matching_rule_groups(board, net, kind, mode)?;
        Ok(resolve_groups(&groups, kind, None, None).0)
    }

    fn matching_rule_groups(
        &self,
        board: Uuid,
        net: Option<Uuid>,
        kind: Property,
        mode: Mode,
    ) -> Result<(BoardView<'_>, RuleGroups<'_>), CommandError> {
        super::validate_kind(kind).map_err(CommandError::InvalidParams)?;
        let view = self.boards().find(|view| view.target.board == board).ok_or_else(|| CommandError::NotFound(format!("Unknown board {board}.")))?;
        let mut classes = BTreeSet::new();
        if let Some(id) = net {
            let record = self.net_registry.canonical_record(id).ok_or_else(|| CommandError::NotFound(format!("Unknown net {id}.")))?;
            if !matches!(record.state, crate::nets::State::Active {}) {
                return Err(CommandError::Unavailable("Design rule resolution needs an active net.".into()));
            }
            classes.extend(record.class_bindings.iter().map(|binding| binding.class));
        }
        let mut groups: RuleGroups<'_> = BTreeMap::new();
        let rank = |rule: &Rule| (rule.scope.level(), rule.priority);
        for rule in self.design_rules() {
            let enabled = match mode {
                Mode::Live => rule.enabled.live,
                Mode::Full => rule.enabled.full,
            };
            if !enabled || !rule.scope.matches(board, net, &classes) {
                continue;
            }
            let group = groups.entry(rule.kind).or_default();
            if let Some(first) = group.first() {
                match rank(rule).cmp(&rank(first)) {
                    std::cmp::Ordering::Less => continue,
                    std::cmp::Ordering::Greater => group.clear(),
                    std::cmp::Ordering::Equal => {}
                }
            }
            group.push(rule);
        }
        Ok((view, groups))
    }
}

/// Check the same dimensional relationships as net classes, but only report conflicts
/// involving the requested property. A bad preference cannot invalidate a hard limit.
/// When a pinned fabrication profile is present, relationships evaluate effective
/// post-floor minima and report whether conflicts leave the requested dimension unresolved.
fn resolve_groups<'a>(
    groups: &RuleGroups<'a>,
    kind: Property,
    profile: Option<&FabricationProfile>,
    base: Option<&crate::board::rules::Values>,
) -> (Resolution<'a>, bool) {
    let requested = groups.get(&kind);
    if requested.is_none() && profile.is_none() {
        return (Resolution::default(), false);
    }
    let level = requested.map(|rules| rules[0].scope.level());
    let mut winner = requested.and_then(|rules| combine(rules));
    let mut unresolved = requested.is_some() && winner.is_none();
    let mut conflicts = Vec::new();
    let mut sources = BTreeSet::new();
    if requested.is_some() {
        sources.insert(kind);
    }
    if unresolved {
        conflicts.push(Conflict { properties: vec![kind], message: "Equally ranked preferences disagree." });
    } else {
        let mut values: BTreeMap<Property, i64> =
            groups.iter().filter_map(|(&property, rules)| combine(rules).map(|rule| (property, rule.value_nm))).collect();
        if let Some(profile) = profile {
            if let Some(base) = base {
                // Preference queries must check the actual fallback, including the other
                // half of a via pair. An ambiguous scoped preference is not a fallback.
                // Hard-limit queries need no additional routing preferences.
                for property in super::RULE_KINDS {
                    if !groups.contains_key(&property) && (kind.is_preference() || !property.is_preference()) {
                        values.insert(property, property.value(base));
                    }
                }
            }
            for property in super::RULE_KINDS {
                if let Some(minimum) = profile.minimum(property.as_str()) {
                    values.entry(property).and_modify(|value| *value = (*value).max(minimum)).or_insert(minimum);
                }
            }
        }
        for (properties, message) in crate::net_classes::relationships(&values, profile.is_some()) {
            if properties.contains(&kind) {
                if kind.is_preference() || !properties.iter().any(|property| property.is_preference()) {
                    winner = None;
                    unresolved = true;
                }
                sources.extend(properties.iter().copied());
                conflicts.push(Conflict { properties, message });
            }
        }
    }
    let contributors = sources
        .iter()
        .filter_map(|property| groups.get(property))
        .flatten()
        .map(|rule| Contributor { id: rule.id, revision: rule.revision, kind: rule.kind, value_nm: rule.value_nm })
        .collect();
    (Resolution { level, winner, contributors, conflicts }, unresolved)
}

pub(crate) struct Query {
    pub(super) board: Uuid,
    pub(super) net: Option<Uuid>,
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
        #[serde(deserialize_with = "super::rule_kind")]
        kind: Property,
        mode: String,
    }
    let Raw { board, net, kind, mode } = super::object(value).map_err(|error| error.to_string())?;
    let mode = match mode.as_str() {
        "live" => Mode::Live,
        "full" => Mode::Full,
        _ => return Err("Expected live or full.".into()),
    };
    Ok(Query { board, net, kind, mode })
}

pub(crate) fn query_schema() -> Value {
    // Inspection accepts the same rule vocabulary as authoring, not every net-class property.
    let kind = super::draft_schema()["properties"]["kind"].take();
    json!({"type":"object","additionalProperties":false,"required":["board","kind","mode"],"properties":{
        "board":{"type":"string","format":"uuid"},"net":{"type":"string","format":"uuid"},
        "kind":kind,"mode":{"type":"string","enum":["live","full"]}
    }})
}
