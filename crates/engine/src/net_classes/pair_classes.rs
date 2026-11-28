//! Classes refer to differential pair records; membership never changes a pair's identity or nets.

use super::{Catalog, MAX_CLASSES, validate_name};
use crate::{CommandError, Project, Session, nets::MAX_PAIRS};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

pub(crate) const FORMAT: &str = "pcbcraft-net-classes/5";
const MAX_MEMBERSHIPS: usize = 8192;
/// Create or replace a pair class by UUID, including its complete membership.
pub const SET_PAIR_CLASS: &str = "pair_classes.set";
/// Remove one class without removing any differential pair.
pub const REMOVE_PAIR_CLASS: &str = "pair_classes.remove";
/// Resolve the sparse dimensions and their provenance without applying them.
pub const RESOLVE_PAIR_CLASS: &str = "pair_classes.resolve";

/// Sparse dimensions for one copper layer or a higher-precedence rule at the query location.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairDimensions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neck_gap_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neck_width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neck_max_length_nm: Option<i64>,
}

const MAX_LAYER_ROWS: usize = 64;

impl PairDimensions {
    /// Resolve each omitted dimension against the supplied lower-precedence row.
    fn over(self, base: Self) -> Self {
        Self {
            gap_nm: self.gap_nm.or(base.gap_nm),
            width_nm: self.width_nm.or(base.width_nm),
            neck_gap_nm: self.neck_gap_nm.or(base.neck_gap_nm),
            neck_width_nm: self.neck_width_nm.or(base.neck_width_nm),
            neck_max_length_nm: self.neck_max_length_nm.or(base.neck_max_length_nm),
        }
    }

    /// Reject out-of-range lengths and neck dimensions larger than their ordinary dimensions.
    fn validate(self) -> Result<(), String> {
        if [self.gap_nm, self.width_nm, self.neck_gap_nm, self.neck_width_nm, self.neck_max_length_nm]
            .into_iter()
            .flatten()
            .any(|v| !(0..=crate::schematic::MAX_CENTER_NM).contains(&v))
        {
            return Err("Pair class dimensions must be integer nanometres within the board coordinate range.".into());
        }
        if self.neck_gap_nm.zip(self.gap_nm).is_some_and(|(neck, normal)| neck > normal)
            || self.neck_width_nm.zip(self.width_nm).is_some_and(|(neck, normal)| neck > normal)
        {
            return Err("Pair neck gap and width cannot exceed the ordinary gap and width.".into());
        }
        Ok(())
    }
}

/// Pair classes have their own identity and optional reference to ordinary net rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairClass {
    pub id: Uuid,
    pub name: String,
    pub priority: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_class: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neck_gap_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neck_width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neck_max_length_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub layers: BTreeMap<Uuid, PairDimensions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uncoupled_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_skew_nm: Option<i64>,
    pub pairs: Vec<Uuid>,
}

/// An explicitly present pair-class array is nonempty; net-only catalogs omit it.
pub(super) fn nonempty_definitions<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<PairClass>, D::Error> {
    let classes = Vec::<PairClass>::deserialize(de)?;
    if classes.is_empty() || classes.len() > MAX_CLASSES {
        return Err(serde::de::Error::custom("Omit the pair-class list or provide 1–256 definitions."));
    }
    Ok(classes)
}

/// Independent bounded set of pair UUIDs; a class name never identifies a pair.
pub(crate) fn members_schema() -> Value {
    json!({"type":"array","items":{"type":"string","format":"uuid"},"maxItems":MAX_PAIRS,"uniqueItems":true})
}

impl PairClass {
    /// Read the default row independently of any layer overrides.
    fn defaults(&self) -> PairDimensions {
        PairDimensions {
            gap_nm: self.gap_nm,
            width_nm: self.width_nm,
            neck_gap_nm: self.neck_gap_nm,
            neck_width_nm: self.neck_width_nm,
            neck_max_length_nm: self.neck_max_length_nm,
        }
    }
}

/// Describe a sparse, bounded object containing only integer-nanometre dimensions.
pub(crate) fn dimensions_schema() -> Value {
    let length = json!({"type":"integer","minimum":0,"maximum":crate::schematic::MAX_CENTER_NM});
    json!({"type":"object","additionalProperties":false,"properties":{
        "gap_nm":length,"width_nm":length,"neck_gap_nm":length,"neck_width_nm":length,"neck_max_length_nm":length
    }})
}

/// Layer keys are stable copper-layer UUIDs, not display names or stack positions.
pub(crate) fn layers_schema() -> Value {
    json!({"type":"object","maxProperties":MAX_LAYER_ROWS,"propertyNames":{"format":"uuid"},"additionalProperties":dimensions_schema()})
}

/// Parse a complete bounded map of layer overrides, rejecting duplicate keys and invalid rows.
pub(crate) fn parse_layers(value: &Value) -> Result<BTreeMap<Uuid, PairDimensions>, CommandError> {
    let Some(object) = value.as_object() else {
        return Err(CommandError::InvalidParams("Layer overrides must be a JSON object.".into()));
    };
    let layers: BTreeMap<Uuid, PairDimensions> =
        serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    if layers.len() != object.len() || layers.len() > MAX_LAYER_ROWS || layers.keys().any(Uuid::is_nil) {
        return Err(CommandError::InvalidParams("Use at most 64 distinct non-nil copper layer IDs.".into()));
    }
    for row in layers.values() {
        row.validate().map_err(CommandError::InvalidParams)?;
    }
    Ok(layers)
}

/// Read a sparse dimensions object and reject contradictory values before resolving it.
pub(crate) fn parse_dimensions(value: &Value) -> Result<PairDimensions, CommandError> {
    let dimensions: PairDimensions = serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    dimensions.validate().map_err(CommandError::InvalidParams)?;
    Ok(dimensions)
}

/// Reject oversize, repeated or nil members without sorting away duplicates.
pub(crate) fn parse_members(value: &Value) -> Result<Vec<Uuid>, CommandError> {
    let ids: Vec<Uuid> = serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    if ids.len() > MAX_PAIRS {
        return Err(CommandError::CapExceeded("Too many pair members.".into()));
    }
    if ids.iter().any(Uuid::is_nil) || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(CommandError::InvalidParams("Pair membership requires distinct non-nil UUIDs.".into()));
    }
    Ok(ids)
}

impl Catalog {
    /// Reject incompatible references and noncanonical catalog fields on authoring and load.
    pub(crate) fn validate_pair_classes(&self) -> Result<(), String> {
        if self.pair_classes.len() > MAX_CLASSES || !self.pair_classes.is_sorted_by(|a, b| a.id < b.id) {
            return Err("Pair classes need bounded, unique IDs in canonical order.".into());
        }
        if self.pair_classes.iter().map(|class| class.pairs.len()).sum::<usize>() > MAX_MEMBERSHIPS {
            return Err("Pair-class membership total exceeds 8192 entries.".into());
        }
        let mut names = BTreeSet::new();
        for class in &self.pair_classes {
            validate_name(&class.name)?;
            if class.id.is_nil() || self.get(class.id).is_some() || !names.insert(class.name.to_lowercase()) {
                return Err("Pair classes need distinct names and IDs separate from net classes.".into());
            }
            if class.net_class.is_some_and(|id| self.get(id).is_none()) {
                return Err("Pair class refers to an unknown net class.".into());
            }
            if class.pairs.len() > MAX_PAIRS || class.pairs.iter().any(Uuid::is_nil) || !class.pairs.is_sorted_by(|a, b| a < b) {
                return Err("Pair class members must be unique non-nil UUIDs in canonical order.".into());
            }
            let default = class.defaults();
            default.validate()?;
            if class.layers.len() > MAX_LAYER_ROWS || class.layers.keys().any(Uuid::is_nil) {
                return Err("Use at most 64 non-nil copper layer IDs.".into());
            }
            for row in class.layers.values() {
                row.over(default).validate()?;
            }
            if [class.max_uncoupled_nm, class.max_skew_nm].into_iter().flatten().any(|value| !(0..=crate::schematic::MAX_CENTER_NM).contains(&value))
            {
                return Err("Pair class dimensions must be integer nanometres within the board coordinate range.".into());
            }
        }
        Ok(())
    }

    /// Change only the announced catalog header; do not upgrade a net-only catalog.
    pub(crate) fn select_pair_format(&mut self) {
        self.format = if self.pair_classes.is_empty() { super::FORMAT } else { FORMAT }.into();
    }
}

impl Project {
    /// Validate membership against saved relationship UUIDs, including pairs needing review.
    pub(crate) fn validate_pair_memberships(&self) -> Result<(), String> {
        let pairs = self.differential_pairs();
        if self.net_classes.pair_classes.iter().flat_map(|class| &class.pairs).any(|id| pairs.binary_search_by_key(id, |pair| pair.id).is_err()) {
            return Err("Pair class refers to an unknown differential pair.".into());
        }
        Ok(())
    }

    /// Apply the prepared, UUID-sorted removal list without changing any other class.
    pub(crate) fn forget_pair_class_membership(&mut self, pair_id: Uuid, affected_classes: &[Uuid]) {
        if affected_classes.is_empty() {
            return;
        }
        for class in &mut Arc::make_mut(&mut self.net_classes).pair_classes {
            if affected_classes.binary_search(&class.id).is_ok() {
                class.pairs.retain(|id| *id != pair_id);
            }
        }
    }
}

/// Optional UUID parameters carry a typed UUID when present; null is not a command value.
fn optional_id(params: &Value, key: &str) -> Result<Option<Uuid>, CommandError> {
    params.get(key).map(|value| serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))).transpose()
}

/// Resolve a class-level dimension by explicit priority, then stricter value (larger minimum or
/// smaller maximum), then stable UUID. Only equal-priority disagreement is a conflict.
fn dimension(classes: &[&PairClass], select: impl Fn(&PairClass) -> Option<i64>, minimum: bool) -> Value {
    let mut rows: Vec<_> = classes.iter().filter_map(|class| select(class).map(|value| (value, *class))).collect();
    rows.sort_by_key(|(value, class)| (Reverse(class.priority), if minimum { -*value } else { *value }, class.id));
    let Some((value, winner)) = rows.first().copied() else { return Value::Null };
    let conflict = rows.iter().skip(1).any(|(other, class)| class.priority == winner.priority && *other != value);
    json!({"value_nm":value,"winner":winner.id,"conflict":conflict,
        "opinions":rows.into_iter().map(|(value,class)| json!({"class":class.id,"value_nm":value})).collect::<Vec<_>>()})
}

/// Rank and provenance of a single possible value, independently of the dimension.
struct Contribution {
    value: i64,
    level: u8,
    priority: u32,
    class: Option<Uuid>,
    source: &'static str,
}

impl Contribution {
    /// Preserve the winning and losing source, including the class when one provided it.
    fn report(&self) -> Value {
        json!({"value_nm":self.value,"source":self.source,"class":self.class})
    }
}

/// Context supplied by the addressed copper rule consumer. A region is the rule already selected
/// for this location; the class catalog never tries to infer geographical scope.
#[derive(Default)]
pub(crate) struct PairResolutionContext {
    pub layer: Option<Uuid>,
    pub region: Option<PairDimensions>,
    pub pair_override: Option<PairDimensions>,
    pub board_defaults: PairDimensions,
    pub from_endpoint_nm: Option<i64>,
}

/// Resolve one field by source, explicit priority, stricter value and stable class identity.
/// Only disagreement at the winning source level and priority is a conflict.
fn resolve_dimension(
    classes: &[&PairClass],
    catalog: &Catalog,
    ctx: &PairResolutionContext,
    select: impl Fn(PairDimensions) -> Option<i64>,
    net_property: Option<crate::net_classes::Property>,
    minimum: bool,
) -> Value {
    let mut rows = Vec::new();
    let mut add = |value: Option<i64>, level, priority, class, source| {
        if let Some(value) = value {
            rows.push(Contribution { value, level, priority, class, source });
        }
    };
    add(ctx.region.and_then(&select), 0, 0, None, "region");
    add(ctx.pair_override.and_then(&select), 1, 0, None, "pair_override");
    for class in classes {
        let row = ctx.layer.and_then(|layer| class.layers.get(&layer).copied());
        add(row.and_then(&select), 2, class.priority, Some(class.id), "class/layer");
        add(select(class.defaults()), 3, class.priority, Some(class.id), "class/default");
        if let Some((reference, property)) = class.net_class.zip(net_property)
            && let Some(net_class) = catalog.get(reference)
        {
            add(net_class.rules.get(&property).copied(), 4, class.priority, Some(reference), "net_class");
        }
    }
    add(select(ctx.board_defaults), 5, 0, None, "board_default");
    rows.sort_by_key(|row| (row.level, Reverse(row.priority), if minimum { -row.value } else { row.value }, row.class));
    let Some(winner) = rows.first() else { return Value::Null };
    let conflict = rows.iter().skip(1).any(|row| row.level == winner.level && row.priority == winner.priority && row.value != winner.value);
    json!({"value_nm":winner.value,"source":winner.source,"winner":winner.class,"conflict":conflict,
        "opinions":rows.iter().map(Contribution::report).collect::<Vec<_>>()})
}

/// Combine the class catalog with the supplied rule context; a neck value applies only within
/// the inclusive neck length. The query reports effective and ordinary values separately.
pub(crate) fn resolve_dimensions(classes: &[&PairClass], catalog: &Catalog, ctx: &PairResolutionContext) -> Value {
    let gap = resolve_dimension(classes, catalog, ctx, |row| row.gap_nm, None, true);
    let width = resolve_dimension(classes, catalog, ctx, |row| row.width_nm, Some(super::Property::PreferredTrackWidthNm), true);
    let neck_gap = resolve_dimension(classes, catalog, ctx, |row| row.neck_gap_nm, None, true);
    let neck_width = resolve_dimension(classes, catalog, ctx, |row| row.neck_width_nm, None, true);
    let neck_length = resolve_dimension(classes, catalog, ctx, |row| row.neck_max_length_nm, None, false);
    let in_neck = ctx.from_endpoint_nm.zip(neck_length["value_nm"].as_i64()).is_some_and(|(distance, limit)| distance <= limit);
    let neck_applies = |neck: &Value, ordinary: &Value| {
        in_neck && neck["value_nm"].as_i64().is_some_and(|neck| ordinary["value_nm"].as_i64().is_none_or(|ordinary| neck <= ordinary))
    };
    json!({"gap_nm":gap,"width_nm":width,"neck_gap_nm":neck_gap,"neck_width_nm":neck_width,"neck_max_length_nm":neck_length,
        "effective_gap_nm":if neck_applies(&neck_gap, &gap) { &neck_gap } else { &gap },
        "effective_width_nm":if neck_applies(&neck_width, &width) { &neck_width } else { &width }})
}

impl Session {
    /// Author a complete class replacement or removal. Preview returns the same validated edit
    /// without publishing; an unchanged replacement does not consume history.
    pub(crate) fn prepare_pair_class(&self, command: &str, params: &Value) -> Result<(Option<Project>, Value), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let id = optional_id(params, "class")?.ok_or_else(|| CommandError::InvalidParams("Missing pair class ID.".into()))?;
        let mut catalog = (*project.net_classes).clone();
        let before = catalog.pair_classes.binary_search_by_key(&id, |class| class.id).ok().and_then(|index| catalog.pair_classes.get(index)).cloned();
        let after = if command == REMOVE_PAIR_CLASS {
            if before.is_none() {
                return Err(CommandError::NotFound("Unknown pair class.".into()));
            }
            None
        } else {
            if before.is_none() && catalog.pair_classes.len() == MAX_CLASSES {
                return Err(CommandError::CapExceeded("Pair-class catalog is full.".into()));
            }
            let net_class = optional_id(params, "net_class")?;
            if net_class.is_some_and(|id| catalog.get(id).is_none()) {
                return Err(CommandError::NotFound("Unknown referenced net class.".into()));
            }
            let mut pairs = parse_members(&params["pairs"])?;
            pairs.sort_unstable();
            Some(PairClass {
                id,
                name: params["name"].as_str().unwrap_or_default().into(),
                priority: params["priority"]
                    .as_u64()
                    .and_then(|value| u32::try_from(value).ok())
                    .ok_or_else(|| CommandError::InvalidParams("Priority must fit an unsigned 32-bit integer.".into()))?,
                net_class,
                gap_nm: params["gap_nm"].as_i64(),
                width_nm: params["width_nm"].as_i64(),
                neck_gap_nm: params["neck_gap_nm"].as_i64(),
                neck_width_nm: params["neck_width_nm"].as_i64(),
                neck_max_length_nm: params["neck_max_length_nm"].as_i64(),
                layers: params.get("layers").map(parse_layers).transpose()?.unwrap_or_default(),
                max_uncoupled_nm: params["max_uncoupled_nm"].as_i64(),
                max_skew_nm: params["max_skew_nm"].as_i64(),
                pairs,
            })
        };
        let change = json!({"revision":self.revision(),"pair_class_change":{"before":before,"after":after,"changed":before != after}});
        if before == after {
            return Ok((None, change));
        }
        // Replace by identity and restore canonical order; the catalog holds at most MAX_CLASSES entries.
        catalog.pair_classes.retain(|class| class.id != id);
        if let Some(class) = after {
            catalog.pair_classes.push(class);
            catalog.pair_classes.sort_unstable_by_key(|class| class.id);
        }
        if catalog.pair_classes.iter().map(|class| class.pairs.len()).sum::<usize>() > MAX_MEMBERSHIPS {
            return Err(CommandError::CapExceeded("Pair-class membership total exceeds 8192 entries.".into()));
        }
        catalog.select_pair_format();
        catalog.validate().map_err(CommandError::InvalidParams)?;
        let mut next = if project.layout.is_none() { project.with_board_folders(".").map_err(CommandError::InvalidParams)? } else { project.clone() };
        if !next.has_sheet_occurrences() {
            next = next.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
        }
        next.net_classes = Arc::new(catalog);
        next.validate_pair_memberships().map_err(CommandError::NotFound)?;
        Ok((Some(next), change))
    }

    /// Resolve the selected relationship only. Members keep their separate net-class rules;
    /// references are reported, never assigned or treated as routing instructions.
    pub(crate) fn resolve_pair_classes(&self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let id = optional_id(params, "pair")?.ok_or_else(|| CommandError::InvalidParams("Missing pair ID.".into()))?;
        if project.differential_pairs().binary_search_by_key(&id, |pair| pair.id).is_err() {
            return Err(CommandError::NotFound("Unknown differential pair.".into()));
        }
        let mut classes: Vec<_> = project.net_classes.pair_classes.iter().filter(|class| class.pairs.binary_search(&id).is_ok()).collect();
        classes.sort_by_key(|class| (Reverse(class.priority), class.id));
        let layer = optional_id(params, "layer")?;
        let mut boards = project.boards().filter(|board| {
            layer.is_none_or(|id| board.layers().iter().any(|layer| layer.id == id && layer.purpose == crate::board::setup::LayerPurpose::Copper))
        });
        let board = boards.next();
        if layer.is_some() && (board.is_none() || boards.next().is_some()) {
            return Err(CommandError::InvalidParams("Select an unambiguous current copper layer.".into()));
        }
        let board_defaults = board.filter(|_| layer.is_some() || project.board_target().is_some()).map_or(PairDimensions::default(), |board| {
            let values = board.effective_rules().values;
            PairDimensions { gap_nm: Some(values.clearance_nm), width_nm: Some(values.preferred_track_width_nm), ..PairDimensions::default() }
        });
        let ctx = PairResolutionContext {
            layer,
            board_defaults,
            from_endpoint_nm: params["from_endpoint_nm"].as_i64(),
            pair_override: params.get("pair_override").map(parse_dimensions).transpose()?,
            ..PairResolutionContext::default()
        };
        let rule_revision = self.revision();
        let mut resolution = resolve_dimensions(&classes, &project.net_classes, &ctx);
        resolution["pair"] = json!(id);
        resolution["classes"] = json!(classes);
        resolution["max_uncoupled_nm"] = dimension(&classes, |class| class.max_uncoupled_nm, false);
        resolution["max_skew_nm"] = dimension(&classes, |class| class.max_skew_nm, false);
        resolution["rule_revision"] = json!(rule_revision);
        resolution["stale"] = json!(params["result_revision"].as_u64().is_some_and(|prior| prior != rule_revision));
        Ok(json!({"revision":rule_revision,"pair_class_resolution":resolution}))
    }
}
