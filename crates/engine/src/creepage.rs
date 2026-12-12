//! Pairwise insulation-requirement declarations per unordered pair of distinct net classes.
//!
//! Records capture designer-authored insulation intent and explicit per-field provenance
//! (`declared` or `missing`). Omitted fields remain missing and never become silent defaults
//! or zero values. No standard tables, clearance/creepage derivation, or verification runs here.

use crate::{
    CommandError, Project, Session,
    board::materials::MaterialGroup,
    net_classes,
    nets::intent::{named, named_rows},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fmt, sync::Arc};
use uuid::Uuid;

/// Bound pairwise insulation declarations independently of schematic or board size.
pub const MAX_REQUIREMENTS: usize = 2048;

/// Create, replace, or clear one pairwise net-class insulation requirement.
pub const SET_REQUIREMENT: &str = "creepage.set_requirement";

/// Inspect authored pairwise net-class insulation requirements with explicit provenance.
pub const INSPECT_REQUIREMENTS: &str = "creepage.inspect_requirements";

/// Authored insulation type between two net classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsulationType {
    Functional,
    Basic,
    Supplementary,
    Double,
    Reinforced,
}

impl InsulationType {
    /// All supported insulation types in canonical UI/schema order.
    pub const ALL: [Self; 5] = [Self::Functional, Self::Basic, Self::Supplementary, Self::Double, Self::Reinforced];

    /// Exact serialized spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Functional => "functional",
            Self::Basic => "basic",
            Self::Supplementary => "supplementary",
            Self::Double => "double",
            Self::Reinforced => "reinforced",
        }
    }

    /// Designer-facing label for editors.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Functional => "Functional",
            Self::Basic => "Basic",
            Self::Supplementary => "Supplementary",
            Self::Double => "Double",
            Self::Reinforced => "Reinforced",
        }
    }
}

/// Authored pollution degree (1 through 4). Stored as an integer, never defaulted when omitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PollutionDegree {
    One = 1,
    Two = 2,
    Three = 3,
    Four = 4,
}

impl PollutionDegree {
    /// All supported pollution degrees in ascending order.
    pub const ALL: [Self; 4] = [Self::One, Self::Two, Self::Three, Self::Four];

    /// Integer value 1..=4.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Parse from an integer 1..=4.
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::One),
            2 => Some(Self::Two),
            3 => Some(Self::Three),
            4 => Some(Self::Four),
            _ => None,
        }
    }
}

impl Serialize for PollutionDegree {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.as_u8())
    }
}

impl<'de> Deserialize<'de> for PollutionDegree {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = PollutionDegree;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an integer pollution degree from 1 to 4")
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                u8::try_from(value)
                    .ok()
                    .and_then(PollutionDegree::from_u8)
                    .ok_or_else(|| E::custom("pollution_degree must be an integer from 1 to 4"))
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                u8::try_from(value)
                    .ok()
                    .and_then(PollutionDegree::from_u8)
                    .ok_or_else(|| E::custom("pollution_degree must be an integer from 1 to 4"))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Authored overvoltage category (`I`, `II`, `III`, `IV`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum OvervoltageCategory {
    #[serde(rename = "I")]
    One,
    #[serde(rename = "II")]
    Two,
    #[serde(rename = "III")]
    Three,
    #[serde(rename = "IV")]
    Four,
}

impl OvervoltageCategory {
    /// All supported overvoltage categories in ascending order.
    pub const ALL: [Self; 4] = [Self::One, Self::Two, Self::Three, Self::Four];

    /// Exact serialized spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::One => "I",
            Self::Two => "II",
            Self::Three => "III",
            Self::Four => "IV",
        }
    }
}

/// Explicit per-field provenance reported on inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldProvenance {
    Declared,
    Missing,
}

impl FieldProvenance {
    /// Exact serialized spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Declared => "declared",
            Self::Missing => "missing",
        }
    }
}

/// Per-field provenance for one pairwise insulation requirement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementProvenance {
    pub insulation: FieldProvenance,
    pub pollution_degree: FieldProvenance,
    pub material_group: FieldProvenance,
    pub overvoltage_category: FieldProvenance,
}

impl RequirementProvenance {
    /// Provenance when no pairwise requirement is declared.
    pub const MISSING: Self = Self {
        insulation: FieldProvenance::Missing,
        pollution_degree: FieldProvenance::Missing,
        material_group: FieldProvenance::Missing,
        overvoltage_category: FieldProvenance::Missing,
    };
}

/// One typed pairwise insulation requirement keyed by canonical sorted class UUIDs (`class_a < class_b`).
///
/// Optional context fields (`pollution_degree`, `material_group`, `overvoltage_category`) are omitted
/// on disk when undeclared and always inspect with `missing` provenance rather than defaults.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsulationRequirement {
    pub class_a: Uuid,
    pub class_b: Uuid,
    #[serde(deserialize_with = "string_enum")]
    pub insulation: InsulationType,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_pollution_degree")]
    pub pollution_degree: Option<PollutionDegree>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_string_enum")]
    pub material_group: Option<MaterialGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_string_enum")]
    pub overvoltage_category: Option<OvervoltageCategory>,
}

impl InsulationRequirement {
    /// Canonical unordered pair key `(class_a, class_b)` with `class_a < class_b`.
    pub const fn pair(&self) -> (Uuid, Uuid) {
        (self.class_a, self.class_b)
    }

    /// Whether this record references `class`.
    pub fn references(&self, class: Uuid) -> bool {
        self.class_a == class || self.class_b == class
    }

    /// Explicit per-field provenance derived from authored presence; never infers defaults.
    pub const fn provenance(&self) -> RequirementProvenance {
        RequirementProvenance {
            insulation: FieldProvenance::Declared,
            pollution_degree: if self.pollution_degree.is_some() { FieldProvenance::Declared } else { FieldProvenance::Missing },
            material_group: if self.material_group.is_some() { FieldProvenance::Declared } else { FieldProvenance::Missing },
            overvoltage_category: if self.overvoltage_category.is_some() { FieldProvenance::Declared } else { FieldProvenance::Missing },
        }
    }

    /// Shared inspection JSON for one declared requirement.
    fn inspect(&self, classes: &net_classes::Catalog) -> Value {
        let class_a_name = classes.get(self.class_a).map(|c| c.name.as_str()).unwrap_or_default();
        let class_b_name = classes.get(self.class_b).map(|c| c.name.as_str()).unwrap_or_default();
        json!({
            "class_a": self.class_a,
            "class_b": self.class_b,
            "class_a_name": class_a_name,
            "class_b_name": class_b_name,
            "insulation": self.insulation,
            "pollution_degree": self.pollution_degree,
            "material_group": self.material_group,
            "overvoltage_category": self.overvoltage_category,
            "provenance": self.provenance(),
            "status": {
                "source": "authored_on_class_pair",
                "scope": "target_only",
                "verification": "unverified",
            }
        })
    }
}

/// Decode the published string representation, refusing Serde's singleton-map enum form.
fn string_enum<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    let value = String::deserialize(deserializer)?;
    T::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(value))
}

/// Decode a stored optional string enum that must be omitted rather than null.
fn present_string_enum<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    string_enum(deserializer).map(Some)
}

/// Decode a stored optional pollution degree that must be omitted rather than null.
fn present_pollution_degree<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<PollutionDegree>, D::Error> {
    PollutionDegree::deserialize(deserializer).map(Some)
}

/// Decode an optional command string enum: `null` means missing, strings must match the enum.
fn optional_string_enum<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .map(|value| T::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(value)))
        .transpose()
}

/// Decode an optional command record: null means clear, and any other value must be a named object.
fn named_or_null<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    struct Named<T>(T);
    impl<'de, T: Deserialize<'de>> Deserialize<'de> for Named<T> {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            named(deserializer).map(Named)
        }
    }
    Option::<Named<T>>::deserialize(deserializer).map(|value| value.map(|Named(inner)| inner))
}

/// Decode stored `insulation_requirements` in `project.json`: refuses null and positional arrays.
pub(crate) fn stored_requirements<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<InsulationRequirement>>, D::Error> {
    named_rows(deserializer).map(Some)
}

/// Validate a stored requirement list against the project's net-class catalog.
///
/// Requires canonical ascending `(class_a, class_b)` order, distinct non-nil class UUIDs with
/// `class_a < class_b`, no duplicates, bounded length, and existing net-class references.
pub(crate) fn validate_stored(requirements: &[InsulationRequirement], classes: &net_classes::Catalog) -> Result<(), String> {
    if requirements.len() > MAX_REQUIREMENTS {
        return Err(format!("insulation_requirements supports at most {MAX_REQUIREMENTS} entries."));
    }
    for (index, req) in requirements.iter().enumerate() {
        if req.class_a.is_nil() || req.class_b.is_nil() {
            return Err("insulation_requirements entries require non-nil net-class UUIDs.".into());
        }
        if req.class_a >= req.class_b {
            return Err("insulation_requirements entries must store distinct class UUIDs with class_a < class_b.".into());
        }
        if classes.get(req.class_a).is_none() || classes.get(req.class_b).is_none() {
            return Err("insulation_requirements entries must reference existing net classes.".into());
        }
        if let Some(prev) = index.checked_sub(1).and_then(|i| requirements.get(i))
            && prev.pair() >= req.pair()
        {
            return Err("insulation_requirements entries must be unique and sorted by (class_a, class_b).".into());
        }
    }
    Ok(())
}

/// Canonicalize an unordered pair of distinct non-nil net-class UUIDs so `(A, B) == (B, A)`.
pub fn canonical_pair(a: Uuid, b: Uuid) -> Result<(Uuid, Uuid), CommandError> {
    if a.is_nil() || b.is_nil() {
        return Err(CommandError::InvalidParams("Net-class UUIDs must be non-nil.".into()));
    }
    if a == b {
        return Err(CommandError::InvalidParams("An insulation requirement requires two distinct net classes.".into()));
    }
    Ok(if a < b { (a, b) } else { (b, a) })
}

/// Input object for the `requirement` parameter of `creepage.set_requirement`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RequirementInput {
    #[serde(default, deserialize_with = "optional_string_enum")]
    insulation: Option<InsulationType>,
    #[serde(default)]
    pollution_degree: Option<PollutionDegree>,
    #[serde(default, deserialize_with = "optional_string_enum")]
    material_group: Option<MaterialGroup>,
    #[serde(default, deserialize_with = "optional_string_enum")]
    overvoltage_category: Option<OvervoltageCategory>,
}

impl RequirementInput {
    fn is_empty(&self) -> bool {
        self.insulation.is_none()
            && self.pollution_degree.is_none()
            && self.material_group.is_none()
            && self.overvoltage_category.is_none()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetInput {
    expected_revision: u64,
    class_a: Uuid,
    class_b: Uuid,
    #[serde(deserialize_with = "named_or_null")]
    requirement: Option<RequirementInput>,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectInput {
    #[serde(default)]
    class: Option<Uuid>,
    #[serde(default)]
    class_a: Option<Uuid>,
    #[serde(default)]
    class_b: Option<Uuid>,
}

/// JSON schema for the `requirement` parameter of `creepage.set_requirement`.
pub(crate) fn requirement_schema() -> Value {
    let optional = |schema: Value| json!({"oneOf": [schema, {"type": "null"}]});
    let object = json!({
        "type": "object",
        "properties": {
            "insulation": optional(json!({"type": "string", "enum": ["functional", "basic", "supplementary", "double", "reinforced"]})),
            "pollution_degree": optional(json!({"type": "integer", "minimum": 1, "maximum": 4})),
            "material_group": optional(json!({"type": "string", "enum": ["I", "II", "IIIa", "IIIb"]})),
            "overvoltage_category": optional(json!({"type": "string", "enum": ["I", "II", "III", "IV"]}))
        },
        "additionalProperties": false
    });
    json!({"oneOf": [object, {"type": "null"}]})
}

/// Validate the `requirement` parameter shape independently of any open project.
pub(crate) fn validate_requirement_param(value: &Value) -> Result<(), &'static str> {
    let parsed: Option<RequirementInput> = named_or_null(value.clone())
        .map_err(|_| "must be null or an object with optional insulation, pollution_degree (1..=4), material_group (I, II, IIIa, IIIb), and overvoltage_category (I, II, III, IV)")?;
    if let Some(input) = parsed
        && input.insulation.is_none()
        && !input.is_empty()
    {
        return Err("insulation is required when declaring a pairwise insulation requirement");
    }
    Ok(())
}

impl Project {
    /// All authored pairwise insulation requirements in canonical `(class_a, class_b)` order.
    pub fn insulation_requirements(&self) -> &[InsulationRequirement] {
        &self.insulation_requirements
    }

    /// Look up the authored insulation requirement for an unordered pair of distinct classes.
    pub fn insulation_requirement(&self, a: Uuid, b: Uuid) -> Option<&InsulationRequirement> {
        let pair = canonical_pair(a, b).ok()?;
        self.insulation_requirements.binary_search_by_key(&pair, InsulationRequirement::pair).ok().map(|i| &self.insulation_requirements[i])
    }

    /// Inspect all authored insulation requirements in canonical order for `project.inspect()` and editors.
    pub fn inspect_insulation_requirements_list(&self) -> Vec<Value> {
        self.insulation_requirements.iter().map(|req| req.inspect(&self.net_classes)).collect()
    }

    /// Inspect one unordered pair of distinct classes through the same report shape as `creepage.inspect_requirements`.
    pub fn inspect_insulation_requirement(&self, class_a: Uuid, class_b: Uuid) -> Result<Value, CommandError> {
        let (a, b) = canonical_pair(class_a, class_b)?;
        let def_a = self.net_classes.get(a).ok_or_else(|| CommandError::NotFound(format!("Unknown net class {a}.")))?;
        let def_b = self.net_classes.get(b).ok_or_else(|| CommandError::NotFound(format!("Unknown net class {b}.")))?;
        let found = self.insulation_requirements.binary_search_by_key(&(a, b), InsulationRequirement::pair).ok().map(|i| &self.insulation_requirements[i]);
        let requirement = found.map(|req| req.inspect(&self.net_classes));
        let provenance = found.map_or(RequirementProvenance::MISSING, InsulationRequirement::provenance);
        let requirements = requirement.iter().cloned().collect::<Vec<_>>();
        Ok(json!({
            "project": self.id(),
            "scope": "target_only",
            "verification": "unverified",
            "pair": {
                "class_a": a,
                "class_b": b,
                "class_a_name": def_a.name,
                "class_b_name": def_b.name,
            },
            "requirement": requirement,
            "provenance": provenance,
            "requirements": requirements,
        }))
    }
}

/// Prepared result of `creepage.set_requirement` before publication.
struct PreparedSet {
    pair: (Uuid, Uuid),
    names: (String, String),
    target: Option<InsulationRequirement>,
    candidate: Option<Project>,
}

impl Session {
    /// Validate and prepare `creepage.set_requirement` without mutating session state.
    fn prepare_set_insulation_requirement(&self, params: &Value) -> Result<(SetInput, PreparedSet), CommandError> {
        let request: SetInput = named(params.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        self.check_revision(&json!({"expected_revision": request.expected_revision}))?;
        let original = self.open_project()?;
        let (a, b) = canonical_pair(request.class_a, request.class_b)?;
        let def_a = original.net_classes.get(a).ok_or_else(|| CommandError::NotFound(format!("Unknown net class {a}.")))?;
        let def_b = original.net_classes.get(b).ok_or_else(|| CommandError::NotFound(format!("Unknown net class {b}.")))?;
        let target = match &request.requirement {
            None => None,
            Some(input) if input.is_empty() => None,
            Some(input) => {
                let Some(insulation) = input.insulation else {
                    return Err(CommandError::InvalidParams(
                        "Insulation type is required when declaring a pairwise insulation requirement.".into(),
                    ));
                };
                Some(InsulationRequirement {
                    class_a: a,
                    class_b: b,
                    insulation,
                    pollution_degree: input.pollution_degree,
                    material_group: input.material_group,
                    overvoltage_category: input.overvoltage_category,
                })
            }
        };
        let slot = original.insulation_requirements.binary_search_by_key(&(a, b), InsulationRequirement::pair);
        let existing = slot.ok().map(|i| &original.insulation_requirements[i]);
        let candidate = if existing == target.as_ref() {
            None
        } else {
            let mut next = (*original.insulation_requirements).clone();
            match (slot, &target) {
                (Ok(index), Some(req)) => next[index] = req.clone(),
                (Ok(index), None) => {
                    next.remove(index);
                }
                (Err(index), Some(req)) => {
                    if next.len() >= MAX_REQUIREMENTS {
                        return Err(CommandError::CapExceeded(format!(
                            "At most {MAX_REQUIREMENTS} pairwise insulation requirements are supported."
                        )));
                    }
                    next.insert(index, req.clone());
                }
                (Err(_), None) => {}
            }
            validate_stored(&next, &original.net_classes).map_err(CommandError::InvalidParams)?;
            let mut candidate = if original.layout.is_none() {
                original.with_board_folders(".").map_err(CommandError::InvalidParams)?
            } else {
                original.clone()
            };
            if !candidate.has_sheet_occurrences() {
                candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
            }
            candidate.insulation_requirements = Arc::new(next);
            Some(candidate)
        };
        Ok((
            request,
            PreparedSet { pair: (a, b), names: (def_a.name.clone(), def_b.name.clone()), target, candidate },
        ))
    }

    /// Execute `creepage.set_requirement` for `apply` (mutating unless dry_run or unchanged).
    pub(crate) fn set_insulation_requirement(&mut self, params: &Value) -> Result<(), CommandError> {
        let (request, prepared) = self.prepare_set_insulation_requirement(params)?;
        if !request.dry_run
            && let Some(candidate) = prepared.candidate
        {
            self.publish_prepared_change(candidate, 0);
        }
        Ok(())
    }

    /// Preview `creepage.set_requirement` when `dry_run: true`, returning the prospective record and provenance without mutating state.
    pub(crate) fn preview_set_insulation_requirement(&self, params: &Value) -> Result<Value, CommandError> {
        let (_, prepared) = self.prepare_set_insulation_requirement(params)?;
        let project = self.open_project()?;
        let (a, b) = prepared.pair;
        let requirement = prepared.target.as_ref().map(|req| req.inspect(&project.net_classes));
        let provenance = prepared.target.as_ref().map_or(RequirementProvenance::MISSING, InsulationRequirement::provenance);
        Ok(json!({
            "revision": self.revision(),
            "dry_run": true,
            "changed": prepared.candidate.is_some(),
            "project": project.id(),
            "scope": "target_only",
            "verification": "unverified",
            "pair": {
                "class_a": a,
                "class_b": b,
                "class_a_name": prepared.names.0,
                "class_b_name": prepared.names.1,
            },
            "requirement": requirement,
            "provenance": provenance,
        }))
    }

    /// Read-only inspection of pairwise insulation requirements (`creepage.inspect_requirements`).
    pub(crate) fn inspect_insulation_requirements(&self, params: &Value) -> Result<Value, CommandError> {
        let request: InspectInput = named(params.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let project = self.open_project()?;
        match (request.class, request.class_a, request.class_b) {
            (None, None, None) => Ok(json!({
                "revision": self.revision(),
                "project": project.id(),
                "scope": "target_only",
                "verification": "unverified",
                "requirements": project.inspect_insulation_requirements_list(),
            })),
            (Some(class), None, None) => {
                if class.is_nil() {
                    return Err(CommandError::InvalidParams("Net-class UUID must be non-nil.".into()));
                }
                if project.net_classes.get(class).is_none() {
                    return Err(CommandError::NotFound(format!("Unknown net class {class}.")));
                }
                let rows: Vec<Value> = project
                    .insulation_requirements
                    .iter()
                    .filter(|req| req.references(class))
                    .map(|req| req.inspect(&project.net_classes))
                    .collect();
                Ok(json!({
                    "revision": self.revision(),
                    "project": project.id(),
                    "scope": "target_only",
                    "verification": "unverified",
                    "class": class,
                    "requirements": rows,
                }))
            }
            (None, Some(class_a), Some(class_b)) => {
                let mut report = project.inspect_insulation_requirement(class_a, class_b)?;
                report["revision"] = json!(self.revision());
                Ok(report)
            }
            _ => Err(CommandError::InvalidParams(
                "Supply no filter, `class`, or both `class_a` and `class_b`.".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests;
