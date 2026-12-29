//! Allowed routing layer and via type policies: versioned logical layer intent before board
//! mapping, board-qualified copper layer sets once mapped, and project or board via type sets.
//! An owner is a key, never a display name.
use super::{MAX_RULES, Project, Session, Uuid, Value, json};
use crate::{CommandError, board::setup::LayerPurpose, nets::State};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Replace or clear one owner's routing layer policy (logical or board-mapped).
pub const SET: &str = "rules.set_layers";
/// List policies and intersect the ones applicable to an explicit context.
pub const INSPECT: &str = "rules.inspect_layers";

/// Replace or clear one project or board via type policy.
pub const SET_VIAS: &str = "rules.set_vias";
/// Inspect via type intent, not fabrication capability.
pub const INSPECT_VIAS: &str = "rules.inspect_vias";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ViaType {
    Through,
    Blind,
    Buried,
    Microvia,
}

pub(crate) const VIA_TYPES: [ViaType; 4] = [ViaType::Through, ViaType::Blind, ViaType::Buried, ViaType::Microvia];

pub(crate) fn parse_vias(value: &Value) -> Option<Vec<ViaType>> {
    let values = value.as_array()?;
    if values.len() > VIA_TYPES.len() || !values.iter().all(Value::is_string) {
        return None;
    }
    let mut vias: Vec<ViaType> = serde_json::from_value(value.clone()).ok()?;
    vias.sort();
    (!vias.windows(2).any(|pair| pair[0] == pair[1])).then_some(vias)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Net,
    NetClass,
    Region,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Policy {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    board: Option<Uuid>,
    kind: Kind,
    owner: Uuid,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    layers: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    logical_layers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    vias: Vec<ViaType>,
    /// Lowercase SHA-256 hex. Text, because a project merge reads saved numbers as object numbers.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    endpoints: Option<String>,
}

impl Policy {
    pub(crate) fn referenced_net(&self, scope_id: Uuid) -> Option<Uuid> {
        (self.kind == Kind::Net && (self.board.is_none() || self.board == Some(scope_id))).then_some(self.owner)
    }

    fn key(&self) -> (Option<Uuid>, Kind, Uuid) {
        (self.board, self.kind, self.owner)
    }
}

/// Up to 64 characters, counted as the published `maxLength` counts them.
fn valid_logical_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 64 && name.trim() == name && !name.chars().any(char::is_control)
}

fn valid_fingerprint(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn decode(value: Value) -> Result<Vec<Policy>, String> {
    decode_set(value, false)
}

pub(crate) fn decode_vias(value: Value) -> Result<Vec<Policy>, String> {
    decode_set(value, true)
}

fn decode_set(value: Value, via_policy: bool) -> Result<Vec<Policy>, String> {
    let rows = value.as_array().ok_or("Expected a routing policy list.")?;
    if rows.is_empty()
        || rows.len() > MAX_RULES
        || rows.iter().any(|row| {
            !row.is_object()
                || !row["kind"].is_string()
                || if via_policy {
                    row.get("layers").is_some() || row.get("logical_layers").is_some() || parse_vias(&row["vias"]).is_none()
                } else {
                    row.get("vias").is_some()
                }
        })
    {
        return Err("Invalid routing policy list.".into());
    }
    let policies: Vec<Policy> = serde_json::from_value(value).map_err(|error| error.to_string())?;
    if policies.windows(2).any(|pair| pair[0].key() >= pair[1].key())
        || policies.iter().any(|p| {
            let payload_invalid = if via_policy {
                p.board.as_ref().is_some_and(Uuid::is_nil)
                    || (p.board.is_none() && p.kind == Kind::Region)
                    || !p.layers.is_empty()
                    || !p.logical_layers.is_empty()
                    || p.vias.is_empty()
                    || p.vias.windows(2).any(|pair| pair[0] >= pair[1])
            } else {
                let board_invalid = match p.board {
                    Some(board) => board.is_nil() || p.layers.is_empty(),
                    None => p.kind == Kind::Region || !p.layers.is_empty() || p.logical_layers.is_empty(),
                };
                board_invalid || !p.vias.is_empty()
            };
            payload_invalid
                || p.owner.is_nil()
                || p.layers.len() > 64
                || p.layers.iter().any(Uuid::is_nil)
                || p.layers.windows(2).any(|pair| pair[0] >= pair[1])
                || p.logical_layers.len() > 64
                || p.logical_layers.iter().any(|name| !valid_logical_name(name))
                || p.logical_layers.windows(2).any(|pair| pair[0] >= pair[1])
                || (p.kind == Kind::Net) != p.endpoints.is_some()
                || p.endpoints.as_deref().is_some_and(|text| !valid_fingerprint(text))
        })
    {
        return Err("Invalid or noncanonical routing policy.".into());
    }
    Ok(policies)
}

pub(crate) fn validate_boards(project: &Project, policies: &[Policy]) -> Result<(), String> {
    if policies.iter().any(|policy| match policy.board {
        Some(board) => !project.boards().any(|view| view.target.board == board),
        None => policy.kind == Kind::Region,
    }) {
        return Err("Routing policy names an unknown board.".into());
    }
    Ok(())
}

pub(crate) fn parse_layers(value: &Value) -> Option<Vec<Uuid>> {
    let values = value.as_array()?;
    if values.len() > 64 {
        return None;
    }
    let mut ids: Vec<Uuid> = serde_json::from_value(value.clone()).ok()?;
    ids.sort();
    (!ids.iter().any(Uuid::is_nil) && !ids.windows(2).any(|pair| pair[0] == pair[1])).then_some(ids)
}

pub(crate) fn parse_logical_layers(value: &Value) -> Option<Vec<String>> {
    let values = value.as_array()?;
    if values.len() > 64 {
        return None;
    }
    let mut names = Vec::with_capacity(values.len());
    for entry in values {
        let raw = entry.as_str()?;
        if raw.chars().nth(64).is_some() {
            return None;
        }
        let name = raw.trim();
        if !valid_logical_name(name) {
            return None;
        }
        names.push(name.to_owned());
    }
    names.sort();
    (!names.windows(2).any(|pair| pair[0] == pair[1])).then_some(names)
}

fn id(params: &Value, field: &str) -> Result<Uuid, CommandError> {
    serde_json::from_value(params[field].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))
}

struct Context<'a> {
    project: &'a Project,
    board: Option<Uuid>,
    copper: BTreeSet<Uuid>,
    regions: BTreeSet<Uuid>,
}

impl<'a> Context<'a> {
    fn for_board(project: &'a Project, board: Option<Uuid>) -> Result<Self, CommandError> {
        if let Some(board) = board {
            let view =
                project.boards().find(|view| view.target.board == board).ok_or_else(|| CommandError::InvalidParams("Unknown board.".into()))?;
            let copper = view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
            let regions = view.authored_rules().into_iter().flat_map(|rules| &rules.rule_areas).map(|area| area.id).collect();
            Ok(Self { project, board: Some(board), copper, regions })
        } else {
            Ok(Self { project, board: None, copper: BTreeSet::new(), regions: BTreeSet::new() })
        }
    }

    fn new(project: &'a Project, params: &Value) -> Result<Self, CommandError> {
        if project.id() != id(params, "project")? {
            return Err(CommandError::InvalidParams("Foreign routing policy project.".into()));
        }
        let board = params.get("board").map(|_| id(params, "board")).transpose()?;
        Self::for_board(project, board)
    }

    fn active(&self, kind: Kind, owner: Uuid) -> bool {
        match kind {
            Kind::Net => {
                self.board.is_none_or(|board| self.project.net_scope().id == board)
                    && self.project.net_registry.record(owner).is_some_and(|r| matches!(r.state, State::Active {}))
            }
            Kind::NetClass => self.project.net_classes().get(owner).is_some(),
            Kind::Region => self.board.is_some() && self.regions.contains(&owner),
        }
    }
}

struct PolicyTargets {
    targets: BTreeSet<(Kind, Uuid)>,
    inherited: BTreeSet<Uuid>,
}

impl Project {
    fn resolve_policy_targets(&self, context: &Context<'_>, net: Option<Uuid>, regions: &[Uuid]) -> Result<PolicyTargets, CommandError> {
        let mut targets = BTreeSet::new();
        let mut inherited = BTreeSet::new();
        if let Some(net) = net {
            if !context.active(Kind::Net, net) {
                return Err(CommandError::InvalidParams("Unknown or inactive policy net.".into()));
            }
            targets.insert((Kind::Net, net));
            if let Some(record) = self.net_registry.record(net) {
                for binding in &record.class_bindings {
                    targets.insert((Kind::NetClass, binding.class));
                    if binding.origin != net {
                        inherited.insert(binding.class);
                    }
                }
            }
        }
        if !regions.is_empty() {
            if context.board.is_none() {
                return Err(CommandError::InvalidParams("Rule regions require a board.".into()));
            }
            for &region in regions {
                if !context.regions.contains(&region) {
                    return Err(CommandError::InvalidParams("Unknown rule region.".into()));
                }
                targets.insert((Kind::Region, region));
            }
        }
        Ok(PolicyTargets { targets, inherited })
    }

    /// Inspect routing layer policies for an optional board, persistent net, and rule areas.
    /// Shared by engine/MCP `rules.inspect_layers` and the Rules editor UI.
    pub fn inspect_routing_layers(&self, board: Option<Uuid>, net: Option<Uuid>, regions: &[Uuid]) -> Result<Value, CommandError> {
        let context = Context::for_board(self, board)?;
        let PolicyTargets { targets, inherited } = self.resolve_policy_targets(&context, net, regions)?;
        let rows = self.routing_layers.iter().filter(|p| p.board == context.board || p.board.is_none());
        let endpoints = self.routing_endpoints(rows.clone().filter(|p| p.kind == Kind::Net).map(|p| p.owner))?;
        let mut allowed = context.copper.clone();
        let mut sources = Vec::new();
        let mut review_needed = false;
        for p in rows {
            let applies = targets.contains(&(p.kind, p.owner));
            let mapped = p.board.is_some() && !p.layers.is_empty() && p.layers.iter().all(|layer| context.copper.contains(layer));
            let review = !context.active(p.kind, p.owner)
                || (p.kind == Kind::NetClass && inherited.contains(&p.owner))
                || !mapped
                || (p.kind == Kind::Net && endpoints.get(&p.owner) != p.endpoints.as_ref());
            if applies {
                review_needed |= review;
                if !review {
                    allowed.retain(|layer| p.layers.contains(layer));
                }
            }
            sources.push(json!({
                "kind": p.kind,
                "owner": p.owner,
                "layers": p.layers,
                "logical_layers": p.logical_layers,
                "mapped": mapped,
                "applies": applies,
                "requires_review": review,
            }));
        }
        let resolved = !targets.is_empty() && !context.copper.is_empty() && !review_needed;
        // An unresolved source cannot widen an already empty intersection of current policies.
        let conflict = !targets.is_empty() && !context.copper.is_empty() && allowed.is_empty();
        Ok(json!({
            "project": self.id(),
            "board": context.board,
            "evaluation": "not_evaluated",
            "sources": sources,
            "allowed_layers": resolved.then_some(&allowed),
            "conflict": conflict,
            "requires_review": review_needed,
        }))
    }

    /// Inspect project via targets for a net, including board sources when selected.
    pub fn via_policy(&self, board: Option<Uuid>, net: Uuid) -> Result<Value, CommandError> {
        self.inspect_routing_vias(board, Some(net), &[])
    }

    /// Inspect allowed via type policies for an optional board, persistent net, and rule areas.
    /// Shared by engine/MCP `rules.inspect_vias` and the Rules editor UI.
    pub fn inspect_routing_vias(&self, board: Option<Uuid>, net: Option<Uuid>, regions: &[Uuid]) -> Result<Value, CommandError> {
        let context = Context::for_board(self, board)?;
        let PolicyTargets { targets, inherited } = self.resolve_policy_targets(&context, net, regions)?;
        let rows = self.routing_vias.iter().filter(|p| p.board.is_none() || p.board == context.board);
        let endpoints = self.routing_endpoints(rows.clone().filter(|p| p.kind == Kind::Net).map(|p| p.owner))?;
        let mut vias = BTreeSet::from(VIA_TYPES);
        let mut sources = Vec::new();
        let mut review_needed = false;
        for p in rows {
            let applies = targets.contains(&(p.kind, p.owner));
            let review = !context.active(p.kind, p.owner)
                || (p.kind == Kind::NetClass && inherited.contains(&p.owner))
                || (p.kind == Kind::Net && endpoints.get(&p.owner) != p.endpoints.as_ref());
            if applies {
                review_needed |= review;
                vias.retain(|via| p.vias.contains(via));
            }
            sources.push(json!({
                "board": p.board,
                "kind": p.kind,
                "owner": p.owner,
                "vias": p.vias,
                "applies": applies,
                "requires_review": review,
            }));
        }
        let resolved = !targets.is_empty() && !review_needed;
        // Applicable authored sets still intersect for conflict detection while review withholds
        // the effective set (`allowed_vias: null`).
        Ok(json!({
            "project": self.id(),
            "board": context.board,
            "evaluation": "not_evaluated",
            "sources": sources,
            "allowed_vias": resolved.then_some(&vias),
            "conflict": vias.is_empty(),
            "requires_review": review_needed,
        }))
    }
}

impl Session {
    pub(crate) fn set_layers(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let context = Context::new(project, params)?;
        let kind: Kind = serde_json::from_value(params["kind"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let owner = id(params, "owner")?;
        let layers = params
            .get("layers")
            .map(|value| parse_layers(value).ok_or_else(|| CommandError::InvalidParams("Invalid copper layer set.".into())))
            .transpose()?;
        let logical_layers = params
            .get("logical_layers")
            .map(|value| parse_logical_layers(value).ok_or_else(|| CommandError::InvalidParams("Invalid logical layer set.".into())))
            .transpose()?;
        if layers.is_none() && logical_layers.is_none() {
            return Err(CommandError::InvalidParams("Provide layers or logical_layers.".into()));
        }
        let mut policies = project.routing_layers.as_ref().clone();

        if let Some(layers) = layers.filter(|ids| !ids.is_empty()) {
            let Some(board) = context.board else {
                return Err(CommandError::InvalidParams("Physical copper layers require a board.".into()));
            };
            if !context.active(kind, owner) || layers.iter().any(|layer| !context.copper.contains(layer)) {
                return Err(CommandError::InvalidParams("Choose a current owner and copper layers on this board.".into()));
            }
            let endpoints = if kind == Kind::Net {
                Some(project.routing_endpoints([owner])?.remove(&owner).ok_or_else(|| CommandError::Unavailable("Missing net endpoints.".into()))?)
            } else {
                None
            };
            let mut promoted_logical = None;
            let mut removed_unmapped = false;
            if kind != Kind::Region
                && let Ok(unmapped_pos) = policies.binary_search_by_key(&(None, kind, owner), Policy::key)
            {
                promoted_logical = Some(policies.remove(unmapped_pos).logical_layers);
                removed_unmapped = true;
            }
            let position = policies.binary_search_by_key(&(Some(board), kind, owner), Policy::key);
            let carried_logical = match logical_layers {
                Some(explicit) => explicit,
                None => match promoted_logical {
                    Some(from_unmapped) => from_unmapped,
                    None => position.ok().map(|i| policies[i].logical_layers.clone()).unwrap_or_default(),
                },
            };
            let policy = Policy { board: Some(board), kind, owner, layers, logical_layers: carried_logical, vias: Vec::new(), endpoints };
            match position {
                Ok(i) if !removed_unmapped && policies[i] == policy => return Ok(()),
                Ok(i) => policies[i] = policy,
                Err(i) if policies.len() < MAX_RULES => policies.insert(i, policy),
                Err(_) => return Err(CommandError::InvalidParams("Routing policy limit reached.".into())),
            }
        } else if let Some(logical_layers) = logical_layers.filter(|names| !names.is_empty()) {
            if kind == Kind::Region {
                return Err(CommandError::InvalidParams("Region policies require a board and copper layers.".into()));
            }
            if !context.active(kind, owner) {
                return Err(CommandError::InvalidParams("Choose a current owner.".into()));
            }
            let endpoints = if kind == Kind::Net {
                Some(project.routing_endpoints([owner])?.remove(&owner).ok_or_else(|| CommandError::Unavailable("Missing net endpoints.".into()))?)
            } else {
                None
            };
            let mut removed_mapped = false;
            if let Some(board) = context.board.or_else(|| project.board_target().map(|target| target.board))
                && let Ok(mapped_pos) = policies.binary_search_by_key(&(Some(board), kind, owner), Policy::key)
            {
                policies.remove(mapped_pos);
                removed_mapped = true;
            }
            let policy = Policy { board: None, kind, owner, layers: Vec::new(), logical_layers, vias: Vec::new(), endpoints };
            match policies.binary_search_by_key(&(None, kind, owner), Policy::key) {
                Ok(i) if !removed_mapped && policies[i] == policy => return Ok(()),
                Ok(i) => policies[i] = policy,
                Err(i) if policies.len() < MAX_RULES => policies.insert(i, policy),
                Err(_) => return Err(CommandError::InvalidParams("Routing policy limit reached.".into())),
            }
        } else {
            if kind == Kind::Region && context.board.is_none() {
                return Err(CommandError::InvalidParams("Region policies require a board.".into()));
            }
            if let Ok(position) = policies.binary_search_by_key(&(context.board, kind, owner), Policy::key) {
                policies.remove(position);
            } else if context.board.is_some()
                && kind != Kind::Region
                && let Ok(position) = policies.binary_search_by_key(&(None, kind, owner), Policy::key)
            {
                policies.remove(position);
            } else {
                return Err(CommandError::InvalidParams("No policy to clear.".into()));
            }
        }
        let mut candidate = project.clone();
        candidate.prepare_storage_metadata().map_err(CommandError::InvalidParams)?;
        candidate.routing_layers = policies.into();
        let prepared = self.prepare_change(candidate)?;
        // Policies grow project.json, not the board document checked during preparation.
        // Use Save's entry and folder limits, including its compact membership retry.
        crate::persistence::check_documents_size(prepared.snapshot.clone()).map_err(CommandError::InvalidParams)?;
        self.publish(prepared);
        Ok(())
    }

    pub(crate) fn set_vias(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let context = Context::new(project, params)?;
        let kind: Kind = serde_json::from_value(params["kind"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        if kind == Kind::Region && context.board.is_none() {
            return Err(CommandError::InvalidParams("Rule regions require a board.".into()));
        }
        let owner = id(params, "owner")?;
        let vias = parse_vias(&params["vias"]).ok_or_else(|| CommandError::InvalidParams("Invalid via type set.".into()))?;
        let board = context.board;
        let mut policies = project.routing_vias.as_ref().clone();
        let position = policies.binary_search_by_key(&(board, kind, owner), Policy::key);
        if vias.is_empty() {
            policies.remove(position.map_err(|_| CommandError::InvalidParams("No policy to clear.".into()))?);
        } else {
            if !context.active(kind, owner) {
                return Err(CommandError::InvalidParams("Choose a current owner and valid routing targets in this scope.".into()));
            }
            let endpoints = if kind == Kind::Net {
                Some(project.routing_endpoints([owner])?.remove(&owner).ok_or_else(|| CommandError::Unavailable("Missing net endpoints.".into()))?)
            } else {
                None
            };
            let policy = Policy { board, kind, owner, layers: Vec::new(), logical_layers: Vec::new(), vias, endpoints };
            match position {
                Ok(i) if policies[i] == policy => return Ok(()),
                Ok(i) => policies[i] = policy,
                Err(i) if policies.len() < MAX_RULES => policies.insert(i, policy),
                Err(_) => return Err(CommandError::InvalidParams("Routing policy limit reached.".into())),
            }
        }
        let mut candidate = project.clone();
        candidate.prepare_storage_metadata().map_err(CommandError::InvalidParams)?;
        candidate.routing_vias = policies.into();
        let prepared = self.prepare_change(candidate)?;
        // Policies grow project.json, not the board document checked during preparation.
        // Use Save's entry and folder limits, including its compact membership retry.
        crate::persistence::check_documents_size(prepared.snapshot.clone()).map_err(CommandError::InvalidParams)?;
        self.publish(prepared);
        Ok(())
    }

    pub(crate) fn inspect_layers(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        if project.id() != id(params, "project")? {
            return Err(CommandError::InvalidParams("Foreign routing policy project.".into()));
        }
        let board = params.get("board").map(|_| id(params, "board")).transpose()?;
        let net = params.get("net").map(|_| id(params, "net")).transpose()?;
        let regions = match params.get("regions") {
            Some(value) => parse_layers(value).ok_or_else(|| CommandError::InvalidParams("Invalid region list.".into()))?,
            None => Vec::new(),
        };
        let mut report = project.inspect_routing_layers(board, net, &regions)?;
        if let Some(object) = report.as_object_mut() {
            object.insert("revision".into(), json!(self.revision()));
        }
        Ok(report)
    }

    pub(crate) fn inspect_vias(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        if project.id() != id(params, "project")? {
            return Err(CommandError::InvalidParams("Foreign routing policy project.".into()));
        }
        let board = params.get("board").map(|_| id(params, "board")).transpose()?;
        if board.is_none() && params.get("regions").is_some() {
            return Err(CommandError::InvalidParams("Rule regions require a board.".into()));
        }
        let net = params.get("net").map(|_| id(params, "net")).transpose()?;
        let regions = match params.get("regions") {
            Some(value) => parse_layers(value).ok_or_else(|| CommandError::InvalidParams("Invalid region list.".into()))?,
            None => Vec::new(),
        };
        let mut report = project.inspect_routing_vias(board, net, &regions)?;
        if let Some(object) = report.as_object_mut() {
            object.insert("revision".into(), json!(self.revision()));
        }
        Ok(report)
    }
}
