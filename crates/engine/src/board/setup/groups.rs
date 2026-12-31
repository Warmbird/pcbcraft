//! Layer scopes derived from the one physical stack, with optional authored named memberships.
use super::{BoardSetup, CopperRole, Layer, LayerPurpose, MAX_COPPER, MAX_NAME, unique_id, valid_text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Inspect current derived and user-defined groups without changing project state.
pub const INSPECT_LAYER_GROUPS: &str = "pcb.inspect_layer_groups";
/// Bound saved membership and per-edit copies to 64 groups of at most 64 layers each.
pub const MAX_GROUPS: usize = 64;

/// Authored copper membership, independent of display names and physical layer positions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserLayerGroup {
    pub id: Uuid,
    pub name: String,
    pub layers: Vec<Uuid>,
}

impl UserLayerGroup {
    /// Allocate an empty draft identity; the complete setup validates its edited name and members.
    pub fn new() -> Result<Self, crate::CommandError> {
        Ok(Self { id: crate::fresh_id()?, name: String::new(), layers: Vec::new() })
    }
}

#[cfg(test)]
mod tests;

/// One named membership resolved to current layer labels in physical order.
#[derive(Debug, Serialize)]
pub struct ResolvedUserGroup {
    pub id: Uuid,
    pub name: String,
    pub layers: Vec<Layer>,
}

/// Computed physical and role scopes; only the user memberships are saved on the stack.
#[derive(Debug, Serialize)]
pub struct LayerGroups {
    pub outer: Vec<Layer>,
    pub inner: Vec<Layer>,
    pub plane: Vec<Layer>,
    pub signal: Vec<Layer>,
    pub user: Vec<ResolvedUserGroup>,
}

impl BoardSetup {
    /// Resolve all groups from current strata. Mixed copper belongs to both role groups;
    /// an unspecified role belongs to neither. Every membership is in physical order.
    pub fn layer_groups(&self) -> LayerGroups {
        let copper: Vec<_> = self.copper_stack().collect();
        let layers = |ids: Vec<Uuid>| ids.into_iter().filter_map(|id| self.layers.iter().find(|l| l.id == id).cloned()).collect();
        let selected = |predicate: &dyn Fn(usize, &super::CopperFacts) -> bool| {
            layers(copper.iter().enumerate().filter(|(i, c)| predicate(*i, c)).map(|(_, c)| c.layer).collect())
        };
        LayerGroups {
            outer: selected(&|i, _| i == 0 || i + 1 == copper.len()),
            inner: selected(&|i, _| i > 0 && i + 1 < copper.len()),
            plane: selected(&|_, c| matches!(c.role, Some(CopperRole::Plane | CopperRole::Mixed))),
            signal: selected(&|_, c| matches!(c.role, Some(CopperRole::Signal | CopperRole::Mixed))),
            user: self
                .stackup
                .layer_groups
                .iter()
                .map(|g| ResolvedUserGroup { id: g.id, name: g.name.clone(), layers: layers(g.layers.clone()) })
                .collect(),
        }
    }

    /// Layer groups require their own saved format only when authored memberships exist.
    pub(crate) fn requires_group_format(&self) -> bool {
        !self.stackup.layer_groups.is_empty()
    }
}

/// Reject unknown or repeated members and identities, then canonicalize by physical order.
/// Empty memberships remain valid when removing the group's final copper layer.
pub(super) fn validate(setup: &mut super::Stackup, ids: &mut BTreeSet<Uuid>, copper: &BTreeSet<Uuid>) -> Result<(), String> {
    if setup.layer_groups.len() > MAX_GROUPS {
        return Err(format!("a stack supports at most {MAX_GROUPS} user layer groups"));
    }
    let positions: BTreeMap<_, _> = setup
        .strata
        .iter()
        .filter_map(|s| match s {
            super::Stratum::Copper { layer, .. } => Some(*layer),
            _ => None,
        })
        .enumerate()
        .map(|(i, id)| (id, i))
        .collect();
    let mut names = BTreeSet::new();
    for group in &mut setup.layer_groups {
        unique_id(ids, group.id)?;
        valid_text("layer group name", &group.name)?;
        if !names.insert(group.name.to_lowercase()) {
            return Err("user layer group names must be unique without case".into());
        }
        let members: BTreeSet<_> = group.layers.iter().copied().collect();
        if group.layers.len() > MAX_COPPER || members.len() != group.layers.len() || !members.is_subset(copper) {
            return Err("user layer groups need distinct copper layer IDs from this stack, at most 64 per group".into());
        }
        group.layers.sort_by_key(|id| positions.get(id));
    }
    setup.layer_groups.sort_by_key(|g| g.id);
    Ok(())
}

/// Describe exactly the saved authored groups, never a second stored copy of derived groups.
pub(super) fn schema() -> Value {
    json!({"type":"array","maxItems":MAX_GROUPS,"items":{"type":"object","additionalProperties":false,"required":["id","name","layers"],"properties":{
        "id":{"type":"string","format":"uuid"},"name":{"type":"string","minLength":1,"maxLength":MAX_NAME},
        "layers":{"type":"array","maxItems":MAX_COPPER,"uniqueItems":true,"items":{"type":"string","format":"uuid"}}
    }}})
}

/// Removed former copper UUIDs from one proposed group, even if the normalized group is unchanged.
#[derive(Debug, Serialize)]
pub struct PrunedGroupMembership {
    pub group: Uuid,
    pub layers: Vec<Uuid>,
}

/// Reject invalid submitted membership counts and duplicates before removing any former copper.
fn prune_removed_members(layers: &mut Vec<Uuid>, removed: &BTreeSet<Uuid>) -> Result<Vec<Uuid>, crate::CommandError> {
    if layers.len() > MAX_COPPER {
        return Err(crate::CommandError::InvalidParams(format!("user layer groups support at most {MAX_COPPER} submitted members per group")));
    }
    let submitted: BTreeSet<_> = layers.iter().copied().collect();
    if submitted.len() != layers.len() {
        return Err(crate::CommandError::InvalidParams("user layer groups need distinct submitted layer IDs".into()));
    }
    layers.retain(|id| !removed.contains(id));
    Ok(submitted.intersection(removed).copied().collect())
}

/// Preview and Apply preserve existing named groups when `stackup.layer_groups` is omitted,
/// treat an explicit `[]` as clearing them, and validate submitted memberships before pruning
/// removed copper. The separate pruning list includes submitted memberships of new groups as well.
pub(super) fn candidate(project: &crate::Project, value: &Value) -> Result<(BoardSetup, Vec<PrunedGroupMembership>), crate::CommandError> {
    if let Some(before) = project.board_setup() {
        refuse_stranded_vias(project, &removed_copper(before, value))?;
    }
    candidate_from_setup(project.board_setup(), value.clone())
}

/// The copper layers of `before` that the proposed setup no longer lists.
fn removed_copper(before: &BoardSetup, value: &Value) -> BTreeSet<Uuid> {
    let current: BTreeSet<_> = value["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| l["purpose"] == "copper")
        .filter_map(|l| l["id"].as_str().and_then(|s| Uuid::parse_str(s).ok()))
        .collect();
    before.layers.iter().filter(|l| l.purpose == LayerPurpose::Copper && !current.contains(&l.id)).map(|l| l.id).collect()
}

/// Refuse to remove a copper layer that a placed via starts or ends on, naming the vias.
fn refuse_stranded_vias(project: &crate::Project, removed: &BTreeSet<Uuid>) -> Result<(), crate::CommandError> {
    let mut affected: Vec<Uuid> = project
        .board
        .vias
        .iter()
        .filter(|via| via.span.as_ref().is_some_and(|span| removed.contains(&span.start()) || removed.contains(&span.end())))
        .map(|via| via.id)
        .collect();
    if affected.is_empty() {
        return Ok(());
    }
    affected.sort_unstable();
    let listed: Vec<String> = affected.iter().take(5).map(Uuid::to_string).collect();
    let more = if affected.len() > 5 { format!(", and {} more", affected.len() - 5) } else { String::new() };
    Err(crate::CommandError::InvalidParams(format!(
        "placed via(s) ({}{more}) would reference a copper layer that is not on the board; change or remove those vias first",
        listed.join(", ")
    )))
}

/// Normalize against the prior setup, retaining evidence for each pruned membership.
pub(in crate::board) fn candidate_from_setup(
    before: Option<&BoardSetup>,
    mut value: Value,
) -> Result<(BoardSetup, Vec<PrunedGroupMembership>), crate::CommandError> {
    // Positional struct decoding would bypass preservation of omitted fields below.
    if value.get("stackup").is_some_and(|stack| !stack.is_object()) {
        return Err(crate::CommandError::InvalidParams("setup.stackup must be an object".into()));
    }
    let mut pruned = Vec::new();
    if let Some(before) = before {
        let removed = removed_copper(before, &value);
        if let Some(stackup) = value.get_mut("stackup").and_then(Value::as_object_mut) {
            if let Some(types) = stackup.get("via_types") {
                if types != &json!(before.stackup.via_types) {
                    return Err(crate::CommandError::InvalidParams("Use pcb.set_via_types to change named constructions".into()));
                }
            } else if !before.stackup.via_types.is_empty() {
                stackup.insert("via_types".into(), json!(before.stackup.via_types));
            }
            if !stackup.contains_key("layer_groups") && !before.stackup.layer_groups.is_empty() {
                stackup.insert("layer_groups".into(), json!(before.stackup.layer_groups));
            }
            if !removed.is_empty()
                && let Some(raw) = stackup.get_mut("layer_groups")
            {
                if raw.as_array().is_some_and(|groups| groups.len() > MAX_GROUPS) {
                    return Err(crate::CommandError::InvalidParams(format!("a stack supports at most {MAX_GROUPS} user layer groups")));
                }
                let mut groups: Vec<UserLayerGroup> =
                    serde_json::from_value(std::mem::take(raw)).map_err(|error| crate::CommandError::InvalidParams(error.to_string()))?;
                for group in &mut groups {
                    let layers = prune_removed_members(&mut group.layers, &removed)?;
                    if !layers.is_empty() {
                        pruned.push(PrunedGroupMembership { group: group.id, layers });
                    }
                }
                *raw = json!(groups);
                pruned.sort_unstable_by_key(|entry| entry.group);
            }
        }
    }
    let setup = serde_json::from_value(value).map_err(|e| crate::CommandError::InvalidParams(e.to_string()))?;
    Ok((setup, pruned))
}
