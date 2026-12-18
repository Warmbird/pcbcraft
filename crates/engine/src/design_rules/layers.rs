//! Board-qualified allowed copper sets. An owner is a key, never a display name.
use super::{MAX_RULES, Project, Session, Uuid, Value, json};
use crate::{CommandError, board::setup::LayerPurpose, nets::State};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Replace or clear one board-qualified layer policy.
pub const SET: &str = "rules.set_layers";
/// List policies and intersect the ones applicable to an explicit context.
pub const INSPECT: &str = "rules.inspect_layers";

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
    board: Uuid,
    kind: Kind,
    owner: Uuid,
    layers: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    endpoints: Option<[u8; 32]>,
}

impl Policy {
    pub(crate) fn referenced_net(&self, board: Uuid) -> Option<Uuid> {
        (self.board == board && self.kind == Kind::Net).then_some(self.owner)
    }

    fn key(&self) -> (Uuid, Kind, Uuid) {
        (self.board, self.kind, self.owner)
    }
}

pub(crate) fn decode(value: Value) -> Result<Vec<Policy>, String> {
    let rows = value.as_array().ok_or("Expected a routing policy list.")?;
    if rows.is_empty() || rows.len() > MAX_RULES || rows.iter().any(|row| !row.is_object() || !row["kind"].is_string()) {
        return Err("Invalid routing policy list.".into());
    }
    let policies: Vec<Policy> = serde_json::from_value(value).map_err(|error| error.to_string())?;
    if policies.windows(2).any(|pair| pair[0].key() >= pair[1].key())
        || policies.iter().any(|p| {
            p.board.is_nil()
                || p.owner.is_nil()
                || p.layers.is_empty()
                || p.layers.len() > 64
                || p.layers.iter().any(Uuid::is_nil)
                || p.layers.windows(2).any(|pair| pair[0] >= pair[1])
                || (p.kind == Kind::Net) != p.endpoints.is_some()
        })
    {
        return Err("Invalid or noncanonical routing policy.".into());
    }
    Ok(policies)
}

pub(crate) fn validate_boards(project: &Project, policies: &[Policy]) -> Result<(), String> {
    if policies.iter().any(|policy| !project.boards().any(|view| view.target.board == policy.board)) {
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

fn id(params: &Value, field: &str) -> Result<Uuid, CommandError> {
    serde_json::from_value(params[field].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))
}

struct Context<'a> {
    project: &'a Project,
    board: Uuid,
    copper: BTreeSet<Uuid>,
    regions: BTreeSet<Uuid>,
}

impl<'a> Context<'a> {
    fn new(project: &'a Project, params: &Value) -> Result<Self, CommandError> {
        let board = id(params, "board")?;
        if project.id() != id(params, "project")? {
            return Err(CommandError::InvalidParams("Foreign routing policy project.".into()));
        }
        let view = project.boards().find(|view| view.target.board == board).ok_or_else(|| CommandError::InvalidParams("Unknown board.".into()))?;
        let copper = view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
        let regions = view.authored_rules().into_iter().flat_map(|rules| &rules.rule_areas).map(|area| area.id).collect();
        Ok(Self { project, board, copper, regions })
    }

    fn active(&self, kind: Kind, owner: Uuid) -> bool {
        match kind {
            Kind::Net => {
                self.project.net_scope().id == self.board
                    && self.project.net_registry.record(owner).is_some_and(|r| matches!(r.state, State::Active {}))
            }
            Kind::NetClass => self.project.net_classes().get(owner).is_some(),
            Kind::Region => self.regions.contains(&owner),
        }
    }
}

impl Session {
    pub(crate) fn set_layers(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let context = Context::new(project, params)?;
        let board = context.board;
        let kind: Kind = serde_json::from_value(params["kind"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let owner = id(params, "owner")?;
        let layers = parse_layers(&params["layers"]).ok_or_else(|| CommandError::InvalidParams("Invalid copper layer set.".into()))?;
        let mut policies = project.routing_layers.as_ref().clone();
        let position = policies.binary_search_by_key(&(board, kind, owner), Policy::key);
        if layers.is_empty() {
            policies.remove(position.map_err(|_| CommandError::InvalidParams("No policy to clear.".into()))?);
        } else {
            if !context.active(kind, owner) || layers.iter().any(|layer| !context.copper.contains(layer)) {
                return Err(CommandError::InvalidParams("Choose a current owner and copper layers on this board.".into()));
            }
            let endpoints = if kind == Kind::Net {
                Some(project.routing_endpoints([owner])?.remove(&owner).ok_or_else(|| CommandError::Unavailable("Missing net endpoints.".into()))?)
            } else {
                None
            };
            let policy = Policy { board, kind, owner, layers, endpoints };
            match position {
                Ok(i) if policies[i] == policy => return Ok(()),
                Ok(i) => policies[i] = policy,
                Err(i) if policies.len() < MAX_RULES => policies.insert(i, policy),
                Err(_) => return Err(CommandError::InvalidParams("Routing policy limit reached.".into())),
            }
        }
        let mut candidate = project.clone();
        candidate.prepare_storage_metadata().map_err(CommandError::InvalidParams)?;
        candidate.routing_layers = policies.into();
        self.change(candidate)
    }

    pub(crate) fn inspect_layers(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let context = Context::new(project, params)?;
        let mut targets = BTreeSet::new();
        let mut inherited = BTreeSet::new();
        if params.get("net").is_some() {
            let net = id(params, "net")?;
            if !context.active(Kind::Net, net) {
                return Err(CommandError::InvalidParams("Unknown or inactive policy net.".into()));
            }
            targets.insert((Kind::Net, net));
            if let Some(record) = project.net_registry.record(net) {
                for binding in &record.class_bindings {
                    targets.insert((Kind::NetClass, binding.class));
                    if binding.origin != net {
                        inherited.insert(binding.class);
                    }
                }
            }
        }
        if let Some(regions) = params.get("regions") {
            for region in parse_layers(regions).ok_or_else(|| CommandError::InvalidParams("Invalid region list.".into()))? {
                if !context.regions.contains(&region) {
                    return Err(CommandError::InvalidParams("Unknown rule region.".into()));
                }
                targets.insert((Kind::Region, region));
            }
        }
        let rows = project.routing_layers.iter().filter(|p| p.board == context.board);
        let endpoints = project.routing_endpoints(rows.clone().filter(|p| p.kind == Kind::Net).map(|p| p.owner))?;
        let mut allowed = context.copper.clone();
        let mut sources = Vec::new();
        let mut unresolved = context.copper.is_empty() && !targets.is_empty();
        for p in rows {
            let applies = targets.contains(&(p.kind, p.owner));
            let review = !context.active(p.kind, p.owner)
                || (p.kind == Kind::NetClass && inherited.contains(&p.owner))
                || p.layers.iter().any(|layer| !context.copper.contains(layer))
                || (p.kind == Kind::Net && endpoints.get(&p.owner) != p.endpoints.as_ref());
            if applies {
                unresolved |= review;
                if !review {
                    allowed.retain(|layer| p.layers.contains(layer));
                }
            }
            sources.push(json!({"kind":p.kind,"owner":p.owner,"layers":p.layers,"applies":applies,"requires_review":review}));
        }
        let resolved = !targets.is_empty() && !unresolved;
        // An unresolved source cannot widen an already empty intersection of current policies.
        let conflict = !targets.is_empty() && !context.copper.is_empty() && allowed.is_empty();
        Ok(json!({"revision":self.revision(),"project":project.id(),"board":context.board,"evaluation":"not_evaluated",
            "sources":sources,"allowed_layers":resolved.then_some(&allowed),"conflict":conflict,"requires_review":unresolved}))
    }
}
