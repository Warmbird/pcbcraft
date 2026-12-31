//! Named definitions are not placed geometry. Resolve selectors once, on explicit import.
use super::{BoardSetup, CopperRole, Stackup, Stratum};
use crate::{
    CommandError, SET_VIA_TYPES, Session,
    board::{
        drc::capability::profile,
        fabrication_profile::FabricationProfile,
        padstack::CopperSelector,
        track::{MAX_VIA_DIAMETER_NM, MIN_VIA_DRILL_NM},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;
mod process;
#[cfg(test)]
mod tests;

pub(crate) const MAX_TYPES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Through,
    Blind,
    Buried,
}

impl<'de> Deserialize<'de> for Kind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "through" => Ok(Self::Through),
            "blind" => Ok(Self::Blind),
            "buried" => Ok(Self::Buried),
            value => Err(serde::de::Error::unknown_variant(value, &["through", "blind", "buried"])),
        }
    }
}

/// Portable endpoints use the existing pad selector from the front, or a unique copper role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Selector {
    Physical(CopperSelector),
    Role { role: CopperRole },
}

impl<'de> Deserialize<'de> for Selector {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let map: serde_json::Map<String, Value> = crate::board::fabrication_profile::keyed(deserializer)?;
        if let Some(side) = map.get("side") {
            match side.as_str() {
                Some("mounting") if map.len() == 1 => Ok(Self::Physical(CopperSelector::Mounting)),
                Some("opposite") if map.len() == 1 => Ok(Self::Physical(CopperSelector::Opposite)),
                Some("inner") if map.len() == 2 && map.contains_key("index") => {
                    let index: u8 = serde_json::from_value(map["index"].clone()).map_err(serde::de::Error::custom)?;
                    Ok(Self::Physical(CopperSelector::Inner { index }))
                }
                _ => Err(serde::de::Error::custom("invalid copper selector")),
            }
        } else if map.len() == 1 && map.contains_key("role") {
            let role: CopperRole = serde_json::from_value(map["role"].clone()).map_err(serde::de::Error::custom)?;
            Ok(Self::Role { role })
        } else {
            Err(serde::de::Error::custom("expected copper selector with side or role"))
        }
    }
}

/// Diameter and finished hole are in nanometers. Requirements are manufacturing notes,
/// not permission to use a process that the supplier rules out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Construction<L> {
    pub id: Uuid,
    pub name: String,
    pub kind: Kind,
    pub start: L,
    pub end: L,
    pub diameter_nm: i64,
    pub drill_nm: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub requirements: String,
}
pub type ViaType = Construction<Uuid>;
pub type PortableViaType = Construction<Selector>;

pub(super) fn stored<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<ViaType>, D::Error> {
    let types: Vec<ViaType> = crate::board::fabrication_profile::keyed_list(deserializer)?;
    if types.is_empty() {
        return Err(serde::de::Error::custom("via_types must be omitted when empty"));
    }
    Ok(types)
}

pub(crate) fn schema() -> Value {
    let id = json!({"type":"string","format":"uuid"});
    json!({"type":"array","maxItems":MAX_TYPES,"items":{"type":"object","additionalProperties":false,
        "required":["id","name","kind","start","end","diameter_nm","drill_nm"],"properties":{
        "id":id,"name":{"type":"string","minLength":1,"maxLength":80},"kind":{"type":"string","enum":["through","blind","buried"]},
        "start":id,"end":id,"diameter_nm":{"type":"integer","maximum":MAX_VIA_DIAMETER_NM,"minimum":MIN_VIA_DRILL_NM+1},
        "drill_nm":{"type":"integer","minimum":MIN_VIA_DRILL_NM,"maximum":MAX_VIA_DIAMETER_NM-1},"requirements":{"type":"string","maxLength":256}}}})
}

pub(crate) fn stored_schema() -> Value {
    let mut value = schema();
    value["minItems"] = json!(1);
    value
}

fn common<L: PartialEq>(types: &[Construction<L>]) -> Result<(), String> {
    if types.len() > MAX_TYPES {
        return Err(format!("At most {MAX_TYPES} via types are supported"));
    }
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for t in types {
        if t.id.is_nil() || !ids.insert(t.id) {
            return Err("Via type IDs must be unique and non-nil".into());
        }
        if t.name.trim().is_empty()
            || t.name.chars().count() > 80
            || t.name.chars().any(char::is_control)
            || !names.insert(t.name.trim().to_lowercase())
        {
            return Err("Via type names must be unique, nonempty and at most 80 printable characters".into());
        }
        if t.requirements.chars().count() > 256 || t.requirements.chars().any(char::is_control) {
            return Err(format!("{}: use at most 256 printable characters for manufacturing requirements", t.name));
        }
        if !(MIN_VIA_DRILL_NM..t.diameter_nm).contains(&t.drill_nm) || t.diameter_nm > MAX_VIA_DIAMETER_NM {
            return Err(format!("{}: require {MIN_VIA_DRILL_NM} nm <= drill < diameter <= {MAX_VIA_DIAMETER_NM} nm", t.name));
        }
        if t.start == t.end {
            return Err(format!("{}: endpoints must be distinct", t.name));
        }
    }
    Ok(())
}

pub(crate) fn validate_portable(types: &[PortableViaType]) -> Result<(), String> {
    common(types)?;
    for t in types {
        for selector in [t.start, t.end] {
            if let Selector::Physical(CopperSelector::Inner { index }) = selector
                && !(1..=62).contains(&index)
            {
                return Err(format!("{}: invalid inner copper selector", t.name));
            }
        }
    }
    Ok(())
}

fn order(stack: &Stackup) -> Vec<Uuid> {
    stack
        .strata
        .iter()
        .filter_map(|s| match s {
            Stratum::Copper { layer, .. } => Some(*layer),
            _ => None,
        })
        .collect()
}

impl<L> Construction<L> {
    fn with_endpoints<T>(&self, start: T, end: T) -> Construction<T> {
        Construction {
            id: self.id,
            name: self.name.clone(),
            kind: self.kind,
            start,
            end,
            diameter_nm: self.diameter_nm,
            drill_nm: self.drill_nm,
            requirements: self.requirements.clone(),
        }
    }
}

impl ViaType {
    /// Start a disposable through construction on the live stack.
    pub fn draft(setup: &BoardSetup) -> Result<Self, CommandError> {
        let layers = order(setup.stackup());
        Ok(Self {
            id: crate::fresh_id()?,
            name: "New via".into(),
            kind: Kind::Through,
            start: layers[0],
            end: layers[layers.len() - 1],
            diameter_nm: 600_000,
            drill_nm: 300_000,
            requirements: String::new(),
        })
    }
    fn endpoints(&self, layers: &[Uuid]) -> Result<(usize, usize), String> {
        let index =
            |id| layers.iter().position(|&layer| layer == id).ok_or_else(|| format!("{}: {id} is not a copper layer of this board", self.name));
        let (start, end) = (index(self.start)?, index(self.end)?);
        if start >= end {
            return Err(format!("{}: start and end must be distinct and ordered top to bottom", self.name));
        }
        let kind = match (start == 0, end + 1 == layers.len()) {
            (true, true) => Kind::Through,
            (false, false) => Kind::Buried,
            _ => Kind::Blind,
        };
        if kind != self.kind {
            return Err(format!("{}: incompatible {:?} construction; destination span is {kind:?}", self.name, self.kind));
        }
        Ok((start, end))
    }
}

pub(super) fn validate(stack: &Stackup) -> Result<(), String> {
    common(&stack.via_types)?;
    let layers = order(stack);
    for t in &stack.via_types {
        t.endpoints(&layers)?;
    }
    Ok(())
}

impl Selector {
    // The validated board stack contains at most 64 copper layers. Inner indices
    // are relative to the front, not supplier process indices or durable board keys.
    fn physical(index: usize, count: usize) -> Self {
        Self::Physical(match index {
            0 => CopperSelector::Mounting,
            i if i + 1 == count => CopperSelector::Opposite,
            i => CopperSelector::Inner { index: i as u8 },
        })
    }

    fn candidates(self, setup: &BoardSetup, layers: &[Uuid]) -> Vec<Uuid> {
        match self {
            Self::Physical(s) => s.resolve(layers, false).into_iter().collect(),
            Self::Role { role } => setup.copper_stack().filter(|c| c.role == Some(role)).map(|c| c.layer).collect(),
        }
    }
}

#[derive(Default, Serialize)]
struct Review {
    mappings: Vec<Value>,
    errors: Vec<String>,
    conflicts: Vec<String>,
    unverified: Vec<String>,
    not_checked: Vec<String>,
}
impl Review {
    fn resolve(&mut self, setup: &BoardSetup, source: &FabricationProfile, layers: &[Uuid]) -> Vec<ViaType> {
        let mut types = Vec::new();
        for t in &source.via_types {
            let mut map = |endpoint: &str, selector: Selector| {
                let candidates = selector.candidates(setup, layers);
                self.mappings.push(json!({"type":t.id,"endpoint":endpoint,"selector":selector,"candidates":candidates}));
                match candidates.as_slice() {
                    [id] => Some(*id),
                    _ => {
                        let reason = if candidates.is_empty() { "missing" } else { "ambiguous" };
                        self.errors.push(format!("{}: {reason} {endpoint} copper mapping", t.name));
                        None
                    }
                }
            };
            if let (Some(start), Some(end)) = (map("start", t.start), map("end", t.end)) {
                types.push(t.with_endpoints(start, end));
            }
        }
        types
    }
}

impl Session {
    pub(crate) fn set_via_types(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.validate_project_command(SET_VIA_TYPES, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let setup = project.board_setup().ok_or_else(|| CommandError::Unavailable("Initialize Board Setup first".into()))?;
        let before = &setup.stackup.via_types;
        let layers = order(&setup.stackup);
        let dry = params["dry_run"] == true;
        let enforce = params["enforce"] == true;
        let invalid = CommandError::InvalidParams;
        let source = params.get("import_profile").map(profile).transpose().map_err(invalid)?;
        let active = params.get("profile").map(profile).transpose().map_err(invalid)?;
        if enforce && source.is_none() && active.is_none() {
            return Err(invalid("Enforcement requires a profile".into()));
        }
        let mut review = Review::default();
        let types: Vec<ViaType> = match (params.get("via_types"), &source) {
            (Some(raw), None) => {
                if raw.as_array().is_none_or(|v| v.iter().any(|t| !t.is_object())) {
                    return Err(invalid("Expected via type objects".into()));
                }
                serde_json::from_value(raw.clone()).map_err(|e| invalid(e.to_string()))?
            }
            (None, Some(p)) if !p.via_types.is_empty() => review.resolve(setup, p, &layers),
            _ => return Err(invalid("Supply via_types (use [] to clear) or one import_profile with named constructions".into())),
        };
        if source.is_none() {
            common(&types).map_err(invalid)?;
        }
        let requested: BTreeSet<_> = match &source {
            Some(p) => p.via_types.iter().map(|t| t.id).collect(),
            None => types.iter().map(|t| t.id).collect(),
        };
        let mut portable = Vec::new();
        // A reorder alone is not an edit: review and return the saved order.
        let reordered = types.len() == before.len() && types.iter().all(|t| before.contains(t));
        let candidates = if reordered { before.clone() } else { types };
        let mut types = Vec::new();
        for t in candidates {
            match t.endpoints(&layers) {
                Ok((start, end)) => {
                    portable.push(t.with_endpoints(Selector::physical(start, layers.len()), Selector::physical(end, layers.len())));
                    for p in source.iter().chain(active.iter()) {
                        review.check(&t, p, setup, start, end);
                    }
                    types.push(t);
                }
                Err(reason) if source.is_some() => review.errors.push(reason),
                Err(reason) => return Err(invalid(reason)),
            }
        }
        let allowed = review.errors.is_empty() && (!enforce || review.conflicts.is_empty());
        if !allowed && !dry {
            if enforce {
                review.errors.extend(review.conflicts);
            }
            return Err(invalid(review.errors.join("; ")));
        }
        let mut added = Vec::new();
        let mut edited = Vec::new();
        for t in &types {
            match before.iter().find(|old| old.id == t.id) {
                Some(old) if old != t => edited.push(json!({"before":old,"after":t})),
                None => added.push(t),
                _ => {}
            }
        }
        let removed: Vec<_> = before.iter().filter(|old| !requested.contains(&old.id)).collect();
        let mut result = json!({"dry_run":dry,"allowed":allowed,"review":review,"added":added,"edited":edited,"removed":removed,"via_types":types});
        if review.errors.is_empty() {
            result["portable_via_types"] = json!(portable);
        }
        if allowed && before != &types {
            let mut next = project.clone();
            let mut updated = setup.clone();
            updated.stackup.via_types = types;
            Arc::make_mut(&mut next.board).setup = Some(updated);
            let prepared = self.prepare_change(next)?;
            if !dry {
                self.publish(prepared);
                self.report_committed(SET_VIA_TYPES, params);
            }
        }
        result["revision"] = json!(self.revision());
        Ok(result)
    }
}
