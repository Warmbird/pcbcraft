//! Resolve a single dimension for one board object without editing the project.
use super::{CommandError, Level, Project, Property, Rule, Scope, Uuid, Value, json};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Winning branch-level sizing contribution when a Net Branch supplies or tightens the result.
#[derive(Debug, Serialize)]
pub struct BranchRuleWinner {
    pub branch_id: Uuid,
    pub revision: u32,
    pub name: String,
    pub kind: Property,
    pub value_nm: i64,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<Uuid>,
}

/// Incompatible dimensions or equally ranked preferences that disagree.
#[derive(Debug, Serialize)]
pub struct Conflict {
    pub properties: Vec<Property>,
    pub message: String,
}

/// One requested dimension and the sources of its value or conflicts.
#[derive(Debug, Default, Serialize)]
pub struct Resolution<'a> {
    pub level: Option<Level>,
    /// Representative of the tightest bound or agreed preference; absent if unresolved.
    pub winner: Option<&'a Rule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_winner: Option<BranchRuleWinner>,
    pub contributors: Vec<Contributor>,
    pub conflicts: Vec<Conflict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<crate::board::net_branches::BranchWarning>>,
    /// Effective value after current sizing; unknown if requested sizing was inconclusive.
    #[serde(skip)]
    pub value_nm: Option<i64>,
    /// Calculation inputs and provenance, or the reason sizing was inconclusive.
    #[serde(skip)]
    pub derived: Option<Value>,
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
    /// Resolve enabled rules for one object using its current class bindings. Without a net
    /// only board and project scopes match. Rank each kind by level then priority before
    /// combining ties and checking related dimensions. A kind outside [`super::RULE_KINDS`]
    /// returns `InvalidParams`; a supported kind with no matching rule gives an empty result.
    pub fn resolve_design_rule(&self, board: Uuid, net: Option<Uuid>, kind: Property, mode: Mode) -> Result<Resolution<'_>, CommandError> {
        self.resolve_design_rule_on_layer(board, net, kind, mode, None)
    }

    /// Resolve the authored winner and any layer-specific minimum width together.
    pub fn resolve_design_rule_on_layer(
        &self,
        board: Uuid,
        net: Option<Uuid>,
        kind: Property,
        mode: Mode,
        layer: Option<Uuid>,
    ) -> Result<Resolution<'_>, CommandError> {
        super::validate_kind(kind).map_err(CommandError::InvalidParams)?;
        let view = self.boards().find(|view| view.target.board == board).ok_or_else(|| CommandError::NotFound(format!("Unknown board {board}.")))?;
        if let Some(layer) = layer {
            if kind != Property::MinTrackWidthNm || net.is_none() {
                return Err(CommandError::InvalidParams("A copper layer requires a net and min_track_width_nm.".into()));
            }
            if view.setup().and_then(|setup| setup.copper(layer)).is_none() {
                return Err(CommandError::NotFound(format!("Unknown copper layer {layer} on board {board}.")));
            }
        }
        let mut sizing = None;
        let mut classes = BTreeSet::new();
        if let Some(id) = net {
            let record = self.net_registry.canonical_record(id).ok_or_else(|| CommandError::NotFound(format!("Unknown net {id}.")))?;
            if !matches!(record.state, crate::nets::State::Active {}) {
                return Err(CommandError::Unavailable("Design rule resolution needs an active net.".into()));
            }
            classes.extend(record.class_bindings.iter().map(|binding| binding.class));
            if kind == Property::MinTrackWidthNm {
                sizing = self.width_target(record, &classes, view.setup(), layer, None);
            }
        }
        let mut groups: BTreeMap<Property, Vec<&Rule>> = BTreeMap::new();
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
        let mut result = resolve_groups(&groups, kind, sizing.as_ref().and_then(|(width, _)| *width));
        let authored = result.winner.map(|rule| rule.value_nm);
        result.value_nm = match &sizing {
            Some((width, _)) => width.map(|w| authored.map_or(w, |a| a.max(w))),
            None => authored,
        };
        result.derived = sizing.map(|(_, report)| report);
        Ok(result)
    }

    /// Select one coherent owner's inputs. Equal class targets agree; conflicting
    /// targets need an explicit net declaration, not an arbitrary class tie-break.
    pub(crate) fn width_target(
        &self,
        record: &crate::nets::Record,
        classes: &BTreeSet<Uuid>,
        setup: Option<&crate::board::setup::BoardSetup>,
        layer: Option<Uuid>,
        cached_splits: Option<u32>,
    ) -> Option<(Option<i64>, Value)> {
        let (source, inputs) = if let Some(inputs) = record.authored_intent.width_inputs() {
            let source = json!({"net":record.id});
            if cached_splits
                .map_or_else(|| record.authored_intent.needs_width_review(self, record.id), |n| record.authored_intent.needs_width_review_at(n))
            {
                return Some((None, json!({"source":source,"status":"needs_review"})));
            }
            (source, inputs)
        } else {
            let targets: Vec<_> = classes.iter().filter_map(|id| Some((*id, self.net_classes().get(*id)?.authored_intent.width_inputs()?))).collect();
            let inputs = targets.first()?.1;
            let source = json!({"net_classes":targets.iter().map(|t| t.0).collect::<Vec<_>>()});
            if targets.iter().any(|t| t.1 != inputs) {
                return Some((None, json!({"source":source,"status":"conflicting_classes"})));
            }
            (source, inputs)
        };
        let (Some(current), Some(rise)) = inputs else {
            return Some((None, json!({"source":source,"status":"incomplete_intent","current_a":inputs.0,"rise_k":inputs.1})));
        };
        let Some(layer) = layer else {
            return Some((None, json!({"source":source,"status":"layer_required","current_a":current,"rise_k":rise})));
        };
        let (width, mut report) = crate::board::power::width_estimate(setup, layer, current, rise);
        report["source"] = source;
        Some((width, report))
    }

    /// Resolve one rule dimension incorporating a board-owned Net Branch at `Level::Branch`
    /// along the unified ladder `Project < Board < Class < Net < Branch`.
    /// Clearances stay net-scoped and `needs_review` branches are excluded with warnings.
    pub fn resolve_design_rule_with_branch(
        &self,
        board: Uuid,
        net: Option<Uuid>,
        branch_id: Uuid,
        layer: Option<Uuid>,
        kind: Property,
        mode: Mode,
    ) -> Result<Resolution<'_>, CommandError> {
        use crate::board::net_branches::{BranchHealth, resolve::resolve_branch_with_mode};

        super::validate_kind(kind).map_err(CommandError::InvalidParams)?;
        let view = self.boards().find(|view| view.target.board == board).ok_or_else(|| CommandError::NotFound(format!("Unknown board {board}.")))?;
        if let Some(layer_id) = layer {
            let is_copper =
                view.layers().into_iter().any(|record| record.purpose == crate::board::setup::LayerPurpose::Copper && record.id == layer_id);
            if !is_copper {
                return Err(CommandError::InvalidParams("Resolve layer must be a copper layer of the addressed board.".into()));
            }
        }
        let rows = &self.board.net_branches;
        let idx =
            rows.binary_search_by_key(&branch_id, |row| row.id).map_err(|_| CommandError::NotFound(format!("Unknown net branch {branch_id}.")))?;
        let branch = &rows[idx];
        if let Some(req_net) = net
            && req_net != branch.net
        {
            return Err(CommandError::InvalidParams("Requested net does not match the addressed net branch.".into()));
        }
        let registry_net =
            self.net_registry.canonical_record(branch.net).filter(|r| matches!(r.state, crate::nets::State::Active {})).map(|_| branch.net);
        let branch_res = resolve_branch_with_mode(view, branch, layer, mode);
        let warnings = (!branch_res.warnings.is_empty()).then(|| branch_res.warnings.clone());

        // Exclude needs_review branches from automatic selection and return warnings with reasons.
        if branch_res.health == BranchHealth::NeedsReview {
            let base_layer = (kind == Property::MinTrackWidthNm && registry_net.is_some()).then_some(layer).flatten();
            let mut base = self.resolve_design_rule_on_layer(board, registry_net, kind, mode, base_layer)?;
            base.warnings = warnings;
            return Ok(base);
        }

        let target_layer = layer
            .and_then(|id| branch_res.layers.iter().find(|row| row.layer == id))
            .or_else(|| branch_res.layers.iter().max_by_key(|row| (row.min_width_nm, row.preferred_width_nm.unwrap_or(0))));

        let effective = |property| match property {
            // Clearances remain strictly net-scoped (never Level::Branch), still using the
            // same strictest-bound effective resolution across Project/Board/Class/Net.
            Property::ClearanceNm => Some((&branch_res.clearance_provenance, None)),
            Property::MinTrackWidthNm => target_layer
                .map(|row| (&row.min_provenance, Some(row.layer)))
                .or_else(|| branch_res.default_width.as_ref().map(|w| (&w.min_provenance, None))),
            Property::PreferredTrackWidthNm => target_layer
                .and_then(|row| row.preferred_provenance.as_ref().map(|p| (p, Some(row.layer))))
                .or_else(|| branch_res.default_width.as_ref().and_then(|w| w.preferred_provenance.as_ref().map(|p| (p, None)))),
            Property::MinViaDiameterNm => Some((&branch_res.via.min_diameter_provenance, None)),
            Property::MaxViaDiameterNm => Some((&branch_res.via.max_diameter_provenance, None)),
            Property::MinViaDrillNm => Some((&branch_res.via.min_drill_provenance, None)),
            Property::MaxViaDrillNm => Some((&branch_res.via.max_drill_provenance, None)),
            Property::MinAnnularRingNm => Some((&branch_res.via.min_annular_ring_provenance, None)),
            Property::PreferredViaDiameterNm => branch_res.via.preferred_diameter_provenance.as_ref().map(|p| (p, None)),
            Property::PreferredViaDrillNm => branch_res.via.preferred_drill_provenance.as_ref().map(|p| (p, None)),
            _ => None,
        };
        let effective_prov = effective(kind);
        // An absent preference may be a rejected input. Other absent dimensions
        // (edge clearance, plated drill/slot) are outside branch sizing.
        if effective_prov.is_none() && !kind.is_preference() {
            let mut base = self.resolve_design_rule(board, registry_net, kind, mode)?;
            base.warnings = warnings;
            return Ok(base);
        }

        let kind_name = kind.as_str();
        let relevant_conflicts: Vec<_> = branch_res
            .conflicts
            .iter()
            .filter(|c| c.properties.iter().any(|p| p == kind_name) && (layer.is_none() || c.layer.is_none() || c.layer == layer))
            .collect();

        let conflicts: Vec<Conflict> = relevant_conflicts
            .iter()
            .map(|c| {
                let props: Vec<Property> = c.properties.iter().filter_map(|name| Property::ALL.into_iter().find(|p| p.as_str() == name)).collect();
                Conflict { properties: props, message: c.message.clone() }
            })
            .collect();

        let invalidates_winner =
            !conflicts.is_empty() && (kind.is_preference() || conflicts.iter().any(|c| !c.properties.iter().any(|p| p.is_preference())));

        let derived = if kind == Property::MinTrackWidthNm {
            let inherited = target_layer
                .and_then(|row| row.inherited_derivation.as_ref())
                .or_else(|| branch_res.default_width.as_ref()?.inherited_derivation.as_ref());
            let own = target_layer.and_then(|row| row.derivation.as_ref()).map(|d| json!(d));
            match (own, inherited) {
                (Some(mut own), Some(base)) if target_layer.is_some_and(|row| row.min_provenance.level == Level::Branch) => {
                    own["inherited_derivation"] = base.clone();
                    Some(own)
                }
                (Some(own), Some(base)) => {
                    let mut report = base.clone();
                    report["branch_derivation"] = own;
                    Some(report)
                }
                (own, base) => own.or_else(|| base.cloned()),
            }
        } else {
            None
        };

        // A bad preference has no winner, but it and the limits that rejected
        // it remain inputs. Report the same operands from either side of a conflict.
        let mut properties = BTreeSet::from([kind]);
        for conflict in &conflicts {
            properties.extend(conflict.properties.iter().copied());
        }
        let mut contributors = Vec::new();
        let mut level = None;
        for property in properties {
            let Some(inputs) = branch_res
                .preference_conflicts
                .get(&property)
                .map(Vec::as_slice)
                .or_else(|| effective(property).map(|(p, _)| std::slice::from_ref(p)))
            else {
                continue;
            };
            // A branch or a layer-specific derivation can supersede a tied inherited group.
            let sources = branch_res.peers.get(&property).filter(|peers| peers.first() == inputs.first()).map_or(inputs, Vec::as_slice);
            if property == kind {
                level = sources.first().map(|p| p.level);
            }
            contributors.extend(sources.iter().map(|prov| Contributor {
                id: prov.rule_id.unwrap_or(Uuid::nil()),
                revision: prov.revision.unwrap_or(0),
                kind: property,
                value_nm: prov.value_nm,
                level: Some(prov.level),
                source: Some(prov.source.clone()),
            }));
        }
        let Some((prov, eff_layer)) = effective_prov.filter(|_| !invalidates_winner) else {
            return Ok(Resolution { level, winner: None, branch_winner: None, contributors, conflicts, warnings, value_nm: None, derived });
        };

        let (winner, branch_winner) = if prov.level == Level::Branch {
            (
                None,
                Some(BranchRuleWinner {
                    branch_id: branch.id,
                    revision: branch.revision,
                    name: branch.name.clone(),
                    kind,
                    value_nm: prov.value_nm,
                    source: prov.source.clone(),
                    layer: eff_layer,
                }),
            )
        } else if prov.source == "design_rule" {
            let matched = prov.rule_id.and_then(|id| self.design_rules().iter().map(std::sync::Arc::as_ref).find(|r| r.id == id));
            (matched, None)
        } else {
            (None, None)
        };

        let value_nm = Some(prov.value_nm);

        Ok(Resolution { level: Some(prov.level), winner, branch_winner, contributors, conflicts, warnings, value_nm, derived })
    }
}

/// Check the same dimensional relationships as net classes, but only report conflicts
/// involving the requested property. A bad preference cannot invalidate a hard limit.
fn resolve_groups<'a>(groups: &BTreeMap<Property, Vec<&'a Rule>>, kind: Property, floor: Option<i64>) -> Resolution<'a> {
    let requested = groups.get(&kind).map_or(&[][..], Vec::as_slice);
    if requested.is_empty() && floor.is_none() {
        return Resolution::default();
    }
    let mut winner = combine(requested);
    let mut conflicts = Vec::new();
    let mut sources = BTreeSet::from([kind]);
    if winner.is_none() && !requested.is_empty() {
        conflicts.push(Conflict { properties: vec![kind], message: "Equally ranked preferences disagree.".into() });
    } else {
        let mut values: BTreeMap<_, _> =
            groups.iter().filter_map(|(&property, rules)| combine(rules).map(|rule| (property, rule.value_nm))).collect();
        if let Some(width) = floor {
            values.entry(Property::MinTrackWidthNm).and_modify(|min| *min = (*min).max(width)).or_insert(width);
        }
        for (properties, message) in crate::net_classes::relationships(&values) {
            if properties.contains(&kind) {
                if kind.is_preference() || !properties.iter().any(|property| property.is_preference()) {
                    winner = None;
                }
                sources.extend(properties.iter().copied());
                conflicts.push(Conflict { properties, message: message.into() });
            }
        }
    }
    let contributors = sources
        .iter()
        .filter_map(|property| groups.get(property))
        .flatten()
        .map(|rule| Contributor { id: rule.id, revision: rule.revision, kind: rule.kind, value_nm: rule.value_nm, level: None, source: None })
        .collect();
    Resolution { level: requested.first().map(|rule| rule.scope.level()), winner, contributors, conflicts, ..Resolution::default() }
}

pub(crate) struct Query {
    pub(super) board: Uuid,
    pub(super) net: Option<Uuid>,
    pub(super) branch: Option<Uuid>,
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
        branch: Option<Uuid>,
        #[serde(default, deserialize_with = "crate::persistence::present")]
        layer: Option<Uuid>,
        #[serde(deserialize_with = "super::rule_kind")]
        kind: Property,
        mode: String,
    }
    let Raw { board, net, branch, layer, kind, mode } = super::object(value).map_err(|error| error.to_string())?;
    let mode = match mode.as_str() {
        "live" => Mode::Live,
        "full" => Mode::Full,
        _ => return Err("Expected live or full.".into()),
    };
    Ok(Query { board, net, branch, layer, kind, mode })
}

pub(crate) fn query_schema() -> Value {
    // Inspection accepts the same rule vocabulary as authoring, not every net-class property.
    let kind = super::draft_schema()["properties"]["kind"].take();
    json!({"type":"object","additionalProperties":false,"required":["board","kind","mode"],"properties":{
        "board":{"type":"string","format":"uuid"},"net":{"type":"string","format":"uuid"},
        "branch":{"type":"string","format":"uuid"},"layer":{"type":"string","format":"uuid"},
        "kind":kind,"mode":{"type":"string","enum":["live","full"]}
    }})
}
