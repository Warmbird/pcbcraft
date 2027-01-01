//! Named definitions are not placed geometry. Resolve selectors once, on explicit import.
use super::{BoardSetup, CopperRole, Stackup, Stratum};
use crate::{
    CommandError, SET_VIA_TYPES, Session,
    board::{
        drc::capability::profile,
        fabrication_profile::FabricationProfile,
        padstack::CopperSelector,
        track::{MAX_VIA_DIAMETER_NM, MIN_VIA_DRILL_NM, Via},
        via_span::ViaSpan,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;
#[cfg(test)]
mod integration_tests;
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

/// Authoritative resolved construction for a placed via or named via type on the current board stack.
/// Shared by placement (`pcb.add_via` / `pcb.add_via_array`), explicit type application
/// (`pcb.apply_via_type`), routing, fan-out, DRC, and inspection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedViaConstruction {
    pub via_type_id: Option<Uuid>,
    pub kind: Kind,
    /// Explicit partial span, or `None` when the construction spans every copper layer (through).
    pub span: Option<ViaSpan>,
    /// Inclusive copper layer IDs in top-to-bottom stack order spanned by this construction.
    pub layers: Vec<Uuid>,
    pub diameter_nm: i64,
    pub drill_nm: i64,
    /// Manufacturing requirement note from the matching named type, or empty for custom/modified vias.
    pub requirements: String,
    /// `true` when `via_type_id` is `Some(_)` and the placed geometry matches that named type on the board stack.
    pub matches_type: bool,
}

pub(crate) fn kind_for_indices(start: usize, end: usize, copper_count: usize) -> Kind {
    match (start == 0, end + 1 == copper_count) {
        (true, true) => Kind::Through,
        (false, false) => Kind::Buried,
        _ => Kind::Blind,
    }
}

/// JSON snapshot of one placed via's construction fields for preview and apply reports.
pub(crate) fn via_geometry_json(via: &Via) -> Value {
    json!({
        "via_type_id": via.via_type_id,
        "span": via.span.as_ref().map(|span| json!({"start": span.start(), "end": span.end()})),
        "diameter_nm": via.diameter_nm,
        "drill_nm": via.drill_nm,
    })
}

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
    pub(crate) fn endpoints(&self, layers: &[Uuid]) -> Result<(usize, usize), String> {
        let index =
            |id| layers.iter().position(|&layer| layer == id).ok_or_else(|| format!("{}: {id} is not a copper layer of this board", self.name));
        let (start, end) = (index(self.start)?, index(self.end)?);
        if start >= end {
            return Err(format!("{}: start and end must be distinct and ordered top to bottom", self.name));
        }
        let kind = kind_for_indices(start, end, layers.len());
        if kind != self.kind {
            return Err(format!("{}: incompatible {:?} construction; destination span is {kind:?}", self.name, self.kind));
        }
        Ok((start, end))
    }

    /// Resolve this named via type to the explicit `Option<ViaSpan>` stored on placed vias (`None` for through).
    pub fn resolve_span(&self, layers: &[Uuid]) -> Result<Option<ViaSpan>, String> {
        let _ = self.endpoints(layers)?;
        if self.kind == Kind::Through { Ok(None) } else { ViaSpan::between(self.start, self.end, layers) }
    }

    /// Resolve this named via type to a concrete construction on `layers`.
    pub fn resolve(&self, layers: &[Uuid]) -> Result<ResolvedViaConstruction, String> {
        let (start, end) = self.endpoints(layers)?;
        let span = if self.kind == Kind::Through { None } else { ViaSpan::between(self.start, self.end, layers)? };
        Ok(ResolvedViaConstruction {
            via_type_id: Some(self.id),
            kind: self.kind,
            span,
            layers: layers[start..=end].to_vec(),
            diameter_nm: self.diameter_nm,
            drill_nm: self.drill_nm,
            requirements: self.requirements.clone(),
            matches_type: true,
        })
    }

    /// Whether explicit placed geometry `(span, diameter_nm, drill_nm)` matches this named type on `layers`.
    pub fn matches_geometry(&self, span: Option<&ViaSpan>, diameter_nm: i64, drill_nm: i64, layers: &[Uuid]) -> bool {
        self.diameter_nm == diameter_nm
            && self.drill_nm == drill_nm
            && self.resolve_span(layers).ok().is_some_and(|expected| expected.as_ref() == span)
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

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Review {
    pub(crate) mappings: Vec<Value>,
    pub(crate) errors: Vec<String>,
    pub(crate) conflicts: Vec<String>,
    pub(crate) unverified: Vec<String>,
    /// Limits the profile does not state.
    pub(crate) not_checked: Vec<String>,
}

/// Evaluate a resolved via construction against an optional fabrication profile.
pub(crate) fn review_construction(
    subject: &str,
    resolved: &ResolvedViaConstruction,
    setup: &BoardSetup,
    p: &FabricationProfile,
) -> Result<Review, String> {
    let layers = order(setup.stackup());
    let (start, end) = match &resolved.span {
        None => (0, layers.len().checked_sub(1).ok_or_else(|| "board setup needs at least two copper layers".to_owned())?),
        Some(span) => {
            let s = layers.iter().position(|&id| id == span.start()).ok_or_else(|| "via start layer is not in the board stackup".to_owned())?;
            let e = layers.iter().position(|&id| id == span.end()).ok_or_else(|| "via end layer is not in the board stackup".to_owned())?;
            (s, e)
        }
    };
    let mut review = Review::default();
    review.check_construction(subject, resolved.kind, start, end, resolved.diameter_nm, resolved.drill_nm, &resolved.requirements, p, setup);
    Ok(review)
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
        let detach_in_use = params["detach_in_use"] == true;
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
        let mut added = Vec::new();
        let mut edited = Vec::new();
        let mut edited_by_id = std::collections::BTreeMap::new();
        for t in &types {
            match before.iter().find(|old| old.id == t.id) {
                Some(old) if old != t => {
                    edited.push(json!({"before":old,"after":t}));
                    edited_by_id.insert(t.id, t);
                }
                None => added.push(t),
                _ => {}
            }
        }
        let removed: Vec<_> = before.iter().filter(|old| !requested.contains(&old.id)).collect();
        let removed_by_id: std::collections::BTreeMap<Uuid, &ViaType> = removed.iter().map(|t| (t.id, *t)).collect();
        let mut affected_vias = Vec::new();
        let mut detached_vias = BTreeSet::new();
        let mut blocked_by_type: std::collections::BTreeMap<Uuid, Vec<Uuid>> = std::collections::BTreeMap::new();
        for via in &project.board.vias {
            let Some(type_id) = via.via_type_id else {
                continue;
            };
            if removed_by_id.contains_key(&type_id) {
                let before_geom = via_geometry_json(via);
                let mut after_via = via.clone();
                if detach_in_use {
                    after_via.via_type_id = None;
                    detached_vias.insert(via.id);
                } else {
                    blocked_by_type.entry(type_id).or_default().push(via.id);
                }
                affected_vias.push(json!({
                    "via_id": via.id,
                    "via_type_id": type_id,
                    "change": "type_removed",
                    "detached": detach_in_use,
                    "before": before_geom,
                    "after": via_geometry_json(&after_via),
                }));
            } else if let Some(updated_type) = edited_by_id.get(&type_id) {
                let via_geom = via_geometry_json(via);
                let type_span = updated_type.resolve_span(&layers).ok().flatten().map(|span| json!({"start": span.start(), "end": span.end()}));
                affected_vias.push(json!({
                    "via_id": via.id,
                    "via_type_id": type_id,
                    "change": "type_edited",
                    "detached": false,
                    "before": via_geom,
                    "after": via_geom,
                    "type_after": {
                        "via_type_id": updated_type.id,
                        "span": type_span,
                        "diameter_nm": updated_type.diameter_nm,
                        "drill_nm": updated_type.drill_nm,
                    },
                }));
            }
        }
        for (type_id, via_ids) in &blocked_by_type {
            let name = removed_by_id.get(type_id).map_or("unknown", |t| t.name.as_str());
            let sample: Vec<String> = via_ids.iter().take(5).map(Uuid::to_string).collect();
            let suffix = if via_ids.len() > 5 { format!(", and {} more", via_ids.len() - 5) } else { String::new() };
            review.errors.push(format!(
                "Via type {name} ({type_id}) is referenced by {} placed via(s) ({}{suffix}); pass detach_in_use: true to detach them without changing their geometry, or detach or reassign them first",
                via_ids.len(),
                sample.join(", ")
            ));
        }
        let allowed = review.errors.is_empty() && (!enforce || review.conflicts.is_empty());
        if !allowed && !dry {
            if enforce {
                review.errors.extend(review.conflicts);
            }
            return Err(invalid(review.errors.join("; ")));
        }
        let mut result = json!({
            "dry_run": dry,
            "allowed": allowed,
            "review": review,
            "added": added,
            "edited": edited,
            "removed": removed,
            "affected_vias": affected_vias,
            "via_types": types,
        });
        if review.errors.is_empty() {
            result["portable_via_types"] = json!(portable);
        }
        if allowed && (before != &types || !detached_vias.is_empty()) {
            let mut next = project.clone();
            let mut updated = setup.clone();
            updated.stackup.via_types = types;
            let board = Arc::make_mut(&mut next.board);
            board.setup = Some(updated);
            if !detached_vias.is_empty() {
                for via in &mut board.vias {
                    if detached_vias.contains(&via.id) {
                        via.via_type_id = None;
                    }
                }
            }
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
