//! Authored voltage, current, temperature-rise and net routed-length targets per net or net
//! class. Ownership and transaction policy stay separate from future rule resolution; neither
//! class membership nor connectivity derives values here. ERC compares part ratings with voltage
//! through [`Project::declared_voltage`], and the design check measures length limits on the
//! board.

use super::{NetAddress, Record, Retirement, Scope, State, graph::Graph};
use crate::{CommandError, Project, Session};
use pcbcraft_units::quantity::{Quantity, decimal};
use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fmt, marker::PhantomData, sync::Arc};
use uuid::Uuid;

/// Replace the authored requirements on one existing net or net-class record.
pub const SET: &str = "electrical_intent.set";
/// Read the authored requirements with its source, verification and review state, not
/// effective or inherited values.
pub const INSPECT: &str = "electrical_intent.inspect";
/// Revision of the authored-value contract, not a native document format number.
pub const CONTRACT_VERSION: u8 = 1;
/// Longest length limit accepted, 10 m: far beyond any routed board net, and small enough that
/// a measured length minus a limit cannot overflow.
pub const MAX_LENGTH_NM: i64 = 10_000_000_000;

/// The authored requirement. Nothing here denotes a board default or an effective rule.
/// Saved records are read through `stored`, which accepts named fields only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntentV1 {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_named")]
    voltage: Option<WorkingVoltage>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    current_a: Option<ExactDecimal>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    rise_k: Option<ExactDecimal>,
    /// Split branches of the owning net known when current or rise was last saved.
    #[serde(default, skip_serializing_if = "is_zero")]
    sizing_net_splits_seen: u32,
    /// Shortest routed length allowed between the net's pads; only a net carries it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    min_length_nm: Option<i64>,
    /// Longest routed length allowed between the net's pads; only a net carries it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    max_length_nm: Option<i64>,
    /// Split branches of the owning net known when the length limits were last saved.
    #[serde(default, skip_serializing_if = "is_zero")]
    length_splits_seen: u32,
}

/// Which authored length limit a value or a design-check finding is about. The serialized
/// names are the rule kinds `rules.kinds` lists and the fields `electrical_intent.set` takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LengthKind {
    /// The routed length must be at least the limit.
    #[serde(rename = "min_length_nm")]
    Minimum,
    /// The routed length must be at most the limit.
    #[serde(rename = "max_length_nm")]
    Maximum,
}

impl LengthKind {
    /// The rule kind name, as serialized.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Minimum => "min_length_nm",
            Self::Maximum => "max_length_nm",
        }
    }
}

/// Validated exact decimal; the containing field supplies the dimension.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
struct ExactDecimal(String);

/// A voltage and its reference are one value: neither can be authored without the other.
/// Saved values are read through [`present_named`], which accepts named fields only.
///
/// A split can keep the owning or reference net's UUID on one branch, so a surviving active
/// identity does not prove the declaration still describes the same conductors. Each save
/// records how many split branches already named each net in the registry's lineage; a later
/// split adds a branch and flags the declaration for review until it is saved again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkingVoltage {
    magnitude_volts: ExactDecimal,
    basis: VoltageBasis,
    #[serde(deserialize_with = "named")]
    reference: Reference,
    /// Split branches of the owning net known when the declaration was last saved.
    #[serde(default, skip_serializing_if = "is_zero")]
    net_splits_seen: u32,
    /// Split branches of the reference net known when the declaration was last saved.
    #[serde(default, skip_serializing_if = "is_zero")]
    reference_splits_seen: u32,
}

/// Why one owning or reference net may no longer match the declaration that named it.
fn net_review_reason(project: &Project, net: Uuid, seen: u32, role: &str) -> Option<String> {
    match project.net_registry.record(net).map(|record| &record.state) {
        Some(State::Active {}) if splits_of(project, net) > seen => Some(format!("{role}_split")),
        Some(State::Active {}) => None,
        Some(State::Ambiguous { .. }) => Some(format!("{role}_ambiguous")),
        Some(State::Retired { reason: Retirement::Merged, .. }) => Some(format!("{role}_merged")),
        Some(State::Retired { reason: Retirement::Resolution, .. }) => Some(format!("{role}_resolved")),
        Some(State::Retired { reason: Retirement::Removed, .. }) | None => Some(format!("{role}_retired")),
    }
}

impl WorkingVoltage {
    /// Why this working voltage may no longer describe the nets it was made for: one reason for
    /// the owning net, unless a class owns it, and one for the reference net. Empty while current.
    fn review_reasons(&self, project: &Project, owner: Option<Uuid>) -> Vec<String> {
        let mut reasons = Vec::new();
        if let Some(net) = owner
            && let Some(reason) = net_review_reason(project, net, self.net_splits_seen, "net")
        {
            reasons.push(reason);
        }
        if let Reference::Net { net } = self.reference
            && let Some(reason) = net_review_reason(project, net, self.reference_splits_seen, "reference")
        {
            reasons.push(reason);
        }
        reasons
    }
}

impl IntentV1 {
    /// Why the declaration may no longer describe the nets it was made for: one reason for the
    /// owning net across authored voltage and sizing baselines, unless a class owns it, and one
    /// for a voltage reference net. Empty while every authored target group is current.
    fn review_reasons(&self, project: &Project, owner: Option<Uuid>) -> Vec<String> {
        let mut reasons = Vec::new();
        if let Some(net) = owner
            && let Some(reason) = net_review_reason(project, net, self.owner_baseline(), "net")
        {
            reasons.push(reason);
        }
        if let Some(voltage) = &self.voltage
            && let Reference::Net { net } = voltage.reference
            && let Some(reason) = net_review_reason(project, net, voltage.reference_splits_seen, "reference")
        {
            reasons.push(reason);
        }
        reasons
    }
}

/// The working voltage that applies to a net, for checks that compare it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Declared {
    /// Neither the net nor one of its classes declares a voltage.
    Missing,
    /// The declaration needs review, or the net's classes declare different voltages.
    Unclear,
    /// Canonical decimal volts against a net, or against Earth without one. `peak` values go both ways.
    Voltage { volts: String, peak: bool, reference: Option<Uuid> },
}

impl Project {
    /// Only a current DC declaration on the net itself can supply a trial, not a class requirement.
    pub(crate) fn net_dc_volts(&self, net: Uuid) -> Option<f64> {
        let voltage = self.net_registry.record(net)?.authored_intent.voltage.as_ref()?;
        if voltage.basis != VoltageBasis::Dc || !voltage.review_reasons(self, Some(net)).is_empty() {
            return None;
        }
        voltage.magnitude_volts.0.parse().ok()
    }

    /// The voltage declared on an active net itself, else the one its classes agree on. A class
    /// that measures against this very net says nothing about it.
    pub(crate) fn declared_voltage(&self, net: Uuid) -> Declared {
        let Some(record) = self.net_registry.record(net) else { return Declared::Missing };
        let resolve = |voltage: &WorkingVoltage, owner: Option<Uuid>| {
            if !voltage.review_reasons(self, owner).is_empty() {
                return Declared::Unclear;
            }
            let reference = match voltage.reference {
                Reference::Earth {} => None,
                Reference::Net { net } => Some(net),
            };
            Declared::Voltage { volts: voltage.magnitude_volts.0.clone(), peak: voltage.basis == VoltageBasis::PeakAc, reference }
        };
        if let Some(voltage) = &record.authored_intent.voltage {
            return resolve(voltage, Some(net));
        }
        let mut agreed = Declared::Missing;
        for binding in &record.class_bindings {
            let Some(class) = self.net_classes.get(binding.class) else { continue };
            let Some(voltage) = &class.authored_intent.voltage else { continue };
            if matches!(voltage.reference, Reference::Net { net: reference } if reference == net) {
                continue;
            }
            let declared = resolve(voltage, None);
            match &agreed {
                Declared::Missing => agreed = declared,
                earlier if *earlier != declared => return Declared::Unclear,
                _ => {}
            }
        }
        agreed
    }
}

/// Omit an empty split baseline so declarations on unsplit nets keep their saved shape.
fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// Count registry records whose split or merge lineage names this net. Records are never
/// removed and lineage is immutable, so the count only grows as the net is split again.
fn splits_of(project: &Project, net: Uuid) -> u32 {
    splits_in(&project.net_registry.records, net)
}

/// Count the records whose immutable lineage names this net, including historical descendants.
pub(crate) fn splits_in(records: &[Record], net: Uuid) -> u32 {
    let count = records.iter().filter(|record| record.lineage.iter().any(|source| source.net == Some(net))).count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum VoltageBasis {
    Dc,
    PeakAc,
}

/// Store the net identity, not its current label or owner spelling. First-board adoption changes
/// the registry address, not the UUID; an unresolved or retired identity is not silently rebound.
/// Earth is an empty struct variant, so a saved Earth reference with extra fields is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Reference {
    Earth {},
    Net { net: Uuid },
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Target {
    Net {
        #[serde(deserialize_with = "named_address")]
        address: NetAddress,
    },
    NetClass {
        project: Uuid,
        class: Uuid,
    },
}

/// Earth is an empty struct variant, so a leftover address is refused rather than ignored.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ReferenceInput {
    Earth {},
    Net {
        #[serde(deserialize_with = "named_address")]
        address: NetAddress,
    },
}

/// A command's net address, decoded only through [`named_address`]. The shared saved type
/// would also read the address or its scope from a positional array.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddressInput {
    project: Uuid,
    scope: Named<Scope>,
    net: Uuid,
}

/// Decoded only through [`named`]; positional arrays are refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QuantityInput {
    value: String,
    unit: String,
}

/// Decoded only through [`named_or_null`]; positional arrays are refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VoltageInput {
    #[serde(deserialize_with = "named")]
    magnitude: QuantityInput,
    basis: VoltageBasis,
    #[serde(deserialize_with = "named")]
    reference: ReferenceInput,
}

/// Optional subset of `IntentV1` for `electrical_intent.set`. Omitted replaces voltage
/// (preserving sizing when both sizing keys are omitted and length limits when both length keys
/// are omitted); when supplied, only that section is updated and the other section keeps its
/// stored values and split-review baseline untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum IntentSection {
    WorkingVoltage,
    LengthLimits,
}

/// Decoded only through [`named`]; positional arrays are refused. Set distinguishes omitted
/// fields from explicit `null` before publishing.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IntentInput {
    #[serde(default, deserialize_with = "present_named_or_null")]
    working_voltage: Option<Option<VoltageInput>>,
    #[serde(default, deserialize_with = "present_named_or_null")]
    maximum_continuous_current: Option<Option<QuantityInput>>,
    #[serde(default, deserialize_with = "present_named_or_null")]
    allowed_temperature_rise: Option<Option<QuantityInput>>,
    #[serde(default, deserialize_with = "present_option")]
    min_length_nm: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present_option")]
    max_length_nm: Option<Option<i64>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetInput {
    version: u8,
    expected_revision: u64,
    #[serde(deserialize_with = "named")]
    target: Target,
    #[serde(deserialize_with = "named")]
    intent: IntentInput,
    #[serde(default, deserialize_with = "crate::persistence::present")]
    only: Option<IntentSection>,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectInput {
    version: u8,
    #[serde(deserialize_with = "named")]
    target: Target,
}

/// Admits only a map, then applies the record's derived field rules (unknown, duplicate and
/// missing fields) to its entries.
struct NamedFields<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for NamedFields<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("an object with named fields")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
        T::deserialize(MapAccessDeserializer::new(map))
    }
}

/// Decode a record from an object only. A positional array is refused rather than read in field
/// declaration order (or, for an internally tagged enum, with its first element as the tag),
/// which is not part of the command contract or the native format.
pub(crate) fn named<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<T, D::Error> {
    de.deserialize_map(NamedFields(PhantomData))
}

/// A record decoded through [`named`], for use inside generic containers such as `Option`.
struct Named<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Named<T> {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        named(de).map(Named)
    }
}

/// Decode a command net address and its scope from objects only; positional arrays are refused.
fn named_address<'de, D: serde::Deserializer<'de>>(de: D) -> Result<NetAddress, D::Error> {
    let AddressInput { project, scope: Named(scope), net } = named(de)?;
    Ok(NetAddress { project, scope, net })
}

/// Decode an optional input record: null means unset, and any other value must be an object.
fn named_or_null<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    Option::<Named<T>>::deserialize(de).map(|value| value.map(|Named(value)| value))
}

/// Distinguish an omitted scalar/option field (`None`) from an explicit `null` (`Some(None)`) or
/// value (`Some(Some(T))`).
fn present_option<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(de).map(Some)
}

/// Distinguish an omitted named record (`None`) from an explicit `null` (`Some(None)`) or object
/// (`Some(Some(T))`).
fn present_named_or_null<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<Option<T>>, D::Error> {
    named_or_null(de).map(Some)
}

/// Decode an array of named records without permitting positional arrays for its elements.
pub(crate) fn named_rows<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Vec<T>, D::Error> {
    Vec::<Named<T>>::deserialize(de).map(|rows| rows.into_iter().map(|Named(row)| row).collect())
}

/// Decode a saved field that is present only when authored; null is refused and the value must be
/// an object.
pub(crate) fn present_named<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    named(de).map(Some)
}

/// Check one length limit pair: each limit from 1 nm to [`MAX_LENGTH_NM`], and a minimum no
/// longer than the maximum. Equal limits ask for one exact length.
fn valid_lengths(min: Option<i64>, max: Option<i64>) -> Result<(), &'static str> {
    let in_range = |limit: Option<i64>| limit.is_none_or(|limit| (1..=MAX_LENGTH_NM).contains(&limit));
    if !in_range(min) || !in_range(max) {
        return Err("A length limit must be a whole number of nanometres from 1 to 10000000000.");
    }
    if min.zip(max).is_some_and(|(min, max)| min > max) {
        return Err("The minimum length cannot exceed the maximum length.");
    }
    Ok(())
}

/// Describe the closed object shape shared by authoring and inspection targets.
fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

/// Describe a project-qualified saved net; display names are never authority.
fn net_address_schema() -> Value {
    let uuid = json!({"type":"string","format":"uuid"});
    let scope = object(json!({"kind":{"enum":["schematic","board"]},"id":uuid}), &["kind", "id"]);
    object(json!({"project":uuid,"scope":scope,"net":uuid}), &["project", "scope", "net"])
}

/// Describe selectors for authored UUIDs, not derived nets or rule-resolution selectors.
pub(crate) fn target_schema() -> Value {
    let uuid = json!({"type":"string","format":"uuid"});
    json!({"oneOf":[
        object(json!({"kind":{"const":"net"},"address":net_address_schema()}), &["kind","address"]),
        object(json!({"kind":{"const":"net_class"},"project":uuid,"class":uuid}), &["kind","project","class"]),
    ]})
}

/// Publish exact voltage (including basis and reference), current, rise and optional net length
/// limits in whole nanometres.
pub(crate) fn intent_schema() -> Value {
    let quantity = |unit| object(json!({"value":{"type":"string","maxLength":38},"unit":{"const":unit}}), &["value", "unit"]);
    let optional = |field| json!({"oneOf":[field,{"type":"null"}]});
    let reference = json!({"oneOf":[
        object(json!({"kind":{"const":"earth"}}), &["kind"]),
        object(json!({"kind":{"const":"net"},"address":net_address_schema()}), &["kind","address"]),
    ]});
    let voltage =
        object(json!({"magnitude":quantity("V"),"basis":{"enum":["dc","peak_ac"]},"reference":reference}), &["magnitude", "basis", "reference"]);
    let length = json!({"type":"integer","minimum":1,"maximum":MAX_LENGTH_NM});
    object(
        json!({
            "working_voltage":optional(voltage),
            "maximum_continuous_current":optional(quantity("A")),
            "allowed_temperature_rise":optional(quantity("K")),
            "min_length_nm":optional(length.clone()),
            "max_length_nm":optional(length),
        }),
        &[],
    )
}

/// Validate the target shape independently of any current project.
pub(crate) fn validate_target(value: &Value) -> Result<(), &'static str> {
    named::<_, Target>(value.clone()).map(|_| ()).map_err(|_| "requires a scoped net or net-class target")
}

/// Validate the input shape. Units, canonical decimals and ownership are checked by the edit.
pub(crate) fn validate_intent(value: &Value) -> Result<(), &'static str> {
    named::<_, IntentInput>(value.clone())
        .map(|_| ())
        .map_err(|_| "requires an object with only optional working_voltage, sizing and length limit fields")
}

/// Describe the optional section selector for partial `electrical_intent.set` updates.
pub(crate) fn section_schema() -> Value {
    json!({"type": "string", "enum": ["working_voltage", "length_limits"]})
}

/// Validate the optional section selector independently of any current project.
pub(crate) fn validate_section(value: &Value) -> Result<(), &'static str> {
    serde_json::from_value::<IntentSection>(value.clone()).map(|_| ()).map_err(|_| "must be working_voltage or length_limits")
}

impl ExactDecimal {
    /// Accept only the field's explicit canonical unit and an exact, in-range decimal spelling.
    /// A peak magnitude cannot be negative; DC may be signed.
    fn checked(input: QuantityInput, quantity: Quantity, signed: bool) -> Result<Self, CommandError> {
        let value = Self(input.value);
        if input.unit != quantity.unit() || !value.valid(signed) {
            return Err(CommandError::InvalidParams(format!(
                "Expected an exact {}canonical decimal in {}.",
                if signed { "" } else { "nonnegative " },
                quantity.unit()
            )));
        }
        Ok(value)
    }

    /// Check the unit and canonical unsigned decimal, rejecting zero for sizing quantities.
    fn positive(input: QuantityInput, quantity: Quantity) -> Result<Self, CommandError> {
        let value = Self::checked(input, quantity, false)?;
        if value.0 == "0" {
            return Err(CommandError::InvalidParams(format!("Expected a positive value in {}.", quantity.unit())));
        }
        Ok(value)
    }

    /// Check canonical precision and whether this field can hold signed values.
    fn valid(&self, signed: bool) -> bool {
        (signed || !self.0.starts_with('-')) && decimal(&self.0)
    }

    /// Return the exact authored number with its explicit unit; no float conversion or rounding.
    fn inspect(&self, quantity: Quantity) -> Value {
        json!({"value": self.0, "unit": quantity.unit()})
    }
}

impl IntentV1 {
    /// Empty intent is omitted from native storage; explicit zero is not empty.
    pub(crate) fn is_empty(&self) -> bool {
        self.voltage.is_none() && !self.has_sizing() && !self.has_lengths()
    }

    /// Whether either current or temperature-rise sizing target is authored.
    pub(crate) fn has_sizing(&self) -> bool {
        self.current_a.is_some() || self.rise_k.is_some()
    }

    /// Whether either minimum or maximum routed length is authored.
    pub(crate) fn has_lengths(&self) -> bool {
        self.min_length_nm.is_some() || self.max_length_nm.is_some()
    }

    /// The authored length limits in nanometres, minimum first; empty when none is set.
    pub(crate) fn length_limits(&self) -> impl Iterator<Item = (LengthKind, i64)> {
        [(LengthKind::Minimum, self.min_length_nm), (LengthKind::Maximum, self.max_length_nm)]
            .into_iter()
            .filter_map(|(kind, limit)| limit.map(|limit| (kind, limit)))
    }

    /// Return the lowest owner split count among authored target groups so inspection keeps
    /// reporting `net_split` until voltage, sizing and length limits (when present) are reviewed.
    fn owner_baseline(&self) -> u32 {
        let mut seen = None;
        let mut include = |splits: u32| seen = Some(seen.map_or(splits, |cur: u32| cur.min(splits)));
        if let Some(voltage) = &self.voltage {
            include(voltage.net_splits_seen);
        }
        if self.has_sizing() {
            include(self.sizing_net_splits_seen);
        }
        if self.has_lengths() {
            include(self.length_splits_seen);
        }
        seen.unwrap_or(0)
    }

    /// Exact values for the resolver. Never combine incomplete targets from different owners.
    pub(crate) fn width_inputs(&self) -> Option<(Option<&str>, Option<&str>)> {
        let current = self.current_a.as_ref().map(|v| v.0.as_str());
        let rise = self.rise_k.as_ref().map(|v| v.0.as_str());
        (current.is_some() || rise.is_some()).then_some((current, rise))
    }

    /// A new split of the owning net makes its sizing targets uncertain until sizing is reviewed.
    pub(crate) fn needs_width_review(&self, project: &Project, net: Uuid) -> bool {
        splits_of(project, net) > self.sizing_net_splits_seen
    }

    /// Validate saved references using the local registry, retaining historical IDs but refusing
    /// foreign/missing/self references instead of guessing from labels or descendants. A class
    /// owner (`owner` is `None`) cannot carry length limits, which belong to one net.
    pub(crate) fn validate_reference(&self, owner: Option<Uuid>, mut contains: impl FnMut(Uuid) -> bool) -> Result<(), String> {
        if owner.is_none() && self.length_limits().next().is_some() {
            return Err("Authored length limits belong to a net, not a net class.".into());
        }
        if let Some(Reference::Net { net }) = self.reference()
            && (net.is_nil() || owner == Some(net) || !contains(net))
        {
            return Err("Authored voltage requires a distinct reference in the local net registry.".into());
        }
        Ok(())
    }

    /// Refuse saved split baselines above the lineage counts in `records`. Lineage only grows,
    /// so a save never records more branches than exist, and a larger baseline would hide a later
    /// split. A smaller one is a pending review and stays valid across reopening. A class owner
    /// has no lineage of its own.
    pub(crate) fn validate_split_baselines(&self, owner: Option<Uuid>, records: &[Record]) -> Result<(), String> {
        self.validate_split_baselines_with(owner, |net| splits_in(records, net))
    }

    /// Share the baseline checks with incremental registry validation's indexed counts.
    pub(super) fn validate_split_baselines_with(&self, owner: Option<Uuid>, mut splits: impl FnMut(Uuid) -> u32) -> Result<(), String> {
        if self.is_empty() && self.sizing_net_splits_seen == 0 && self.length_splits_seen == 0 {
            return Ok(());
        }
        let owner_splits = owner.map_or(0, &mut splits);
        if self.sizing_net_splits_seen > owner_splits {
            return Err("Authored intent records more net splits than the local net registry.".into());
        }
        if self.length_splits_seen > owner_splits {
            return Err("Authored length limits record more net splits than the local net registry.".into());
        }
        if let Some(voltage) = &self.voltage {
            let reference_splits = match voltage.reference {
                Reference::Net { net } => splits(net),
                Reference::Earth {} => 0,
            };
            if voltage.net_splits_seen > owner_splits || voltage.reference_splits_seen > reference_splits {
                return Err("Authored voltage records more net splits than the local net registry.".into());
            }
        }
        Ok(())
    }

    /// Validate a working-voltage input against the current registry, recording current split
    /// baselines so saving marks the working voltage as reviewed.
    fn checked_voltage(input: Option<VoltageInput>, project: &Project, target: Target) -> Result<Option<WorkingVoltage>, CommandError> {
        let owner_splits = match target {
            Target::Net { address } => splits_of(project, address.net),
            Target::NetClass { .. } => 0,
        };
        input
            .map(|input| {
                let magnitude_volts = ExactDecimal::checked(input.magnitude, Quantity::Voltage, input.basis == VoltageBasis::Dc)?;
                let reference = match input.reference {
                    ReferenceInput::Earth {} => Reference::Earth {},
                    ReferenceInput::Net { address } => Reference::Net { net: local_net(project, address)? },
                };
                let net_splits_seen = owner_splits;
                let reference_splits_seen = match reference {
                    Reference::Net { net } => splits_of(project, net),
                    Reference::Earth {} => 0,
                };
                Ok(WorkingVoltage { magnitude_volts, basis: input.basis, reference, net_splits_seen, reference_splits_seen })
            })
            .transpose()
    }

    /// Validate current and temperature-rise inputs and compute their owner split baseline.
    fn checked_sizing(
        current: Option<QuantityInput>,
        rise: Option<QuantityInput>,
        project: &Project,
        target: Target,
    ) -> Result<(Option<ExactDecimal>, Option<ExactDecimal>, u32), CommandError> {
        let current_a = current.map(|v| ExactDecimal::positive(v, Quantity::Current)).transpose()?;
        let rise_k = rise.map(|v| ExactDecimal::positive(v, Quantity::Temperature)).transpose()?;
        let sizing_net_splits_seen = match target {
            Target::Net { address } if current_a.is_some() || rise_k.is_some() => splits_of(project, address.net),
            _ => 0,
        };
        Ok((current_a, rise_k, sizing_net_splits_seen))
    }

    /// Validate length-limit inputs and compute the current split baseline. Length limits are
    /// refused on a net class and outside [`valid_lengths`].
    fn checked_lengths(
        min_length_nm: Option<i64>,
        max_length_nm: Option<i64>,
        project: &Project,
        target: Target,
    ) -> Result<(Option<i64>, Option<i64>, u32), CommandError> {
        if (min_length_nm.is_some() || max_length_nm.is_some()) && matches!(target, Target::NetClass { .. }) {
            return Err(CommandError::InvalidParams("Length limits are authored on a net, not a net class.".into()));
        }
        valid_lengths(min_length_nm, max_length_nm).map_err(|error| CommandError::InvalidParams(error.into()))?;
        let length_splits_seen = match target {
            Target::Net { address } if min_length_nm.is_some() || max_length_nm.is_some() => splits_of(project, address.net),
            _ => 0,
        };
        Ok((min_length_nm, max_length_nm, length_splits_seen))
    }

    /// Validate local values and foreign scopes, check target state, and build the candidate
    /// intent alongside the existing record. When `only` selects one section, fields from the
    /// other section are refused, the untouched section keeps its stored values and split-review
    /// baseline verbatim, and clearing the selected section on an inactive net is permitted
    /// without allowing new historical values.
    fn prepare_set(input: IntentInput, only: Option<IntentSection>, project: &Project, target: Target) -> Result<(&Self, Self), CommandError> {
        let sizing_omitted = input.maximum_continuous_current.is_none() && input.allowed_temperature_rise.is_none();
        let lengths_omitted = input.min_length_nm.is_none() && input.max_length_nm.is_none();
        match only {
            None => {
                let (min_length_nm, max_length_nm, length_splits_seen) =
                    Self::checked_lengths(input.min_length_nm.flatten(), input.max_length_nm.flatten(), project, target)?;
                let voltage = Self::checked_voltage(input.working_voltage.flatten(), project, target)?;
                let (current_a, rise_k, sizing_net_splits_seen) =
                    Self::checked_sizing(input.maximum_continuous_current.flatten(), input.allowed_temperature_rise.flatten(), project, target)?;
                let mut intent = Self { voltage, current_a, rise_k, sizing_net_splits_seen, min_length_nm, max_length_nm, length_splits_seen };
                let before = target.existing(project, !intent.is_empty())?;
                // A v1 voltage editor reviews or replaces voltage without reviewing or clearing
                // sizing or length limits it does not know about.
                let keep_sizing = sizing_omitted && before.has_sizing();
                let keep_lengths = lengths_omitted && before.has_lengths();
                if keep_sizing || keep_lengths {
                    if intent.is_empty() {
                        // A historical owner only accepts a complete clear, not retained sizing or length limits.
                        target.existing(project, true)?;
                    }
                    if keep_sizing {
                        intent.current_a.clone_from(&before.current_a);
                        intent.rise_k.clone_from(&before.rise_k);
                        intent.sizing_net_splits_seen = before.sizing_net_splits_seen;
                    }
                    if keep_lengths {
                        intent.min_length_nm = before.min_length_nm;
                        intent.max_length_nm = before.max_length_nm;
                        intent.length_splits_seen = before.length_splits_seen;
                    }
                }
                Ok((before, intent))
            }
            Some(IntentSection::WorkingVoltage) => {
                if input.min_length_nm.is_some() || input.max_length_nm.is_some() {
                    return Err(CommandError::InvalidParams("A working_voltage-only update cannot include length limits.".into()));
                }
                let voltage = Self::checked_voltage(input.working_voltage.flatten(), project, target)?;
                let (current_a, rise_k, sizing_net_splits_seen) =
                    Self::checked_sizing(input.maximum_continuous_current.flatten(), input.allowed_temperature_rise.flatten(), project, target)?;
                let declaring = voltage.is_some() || current_a.is_some() || rise_k.is_some();
                let before = target.existing(project, declaring)?;
                let (current_a, rise_k, sizing_net_splits_seen) = if sizing_omitted {
                    (before.current_a.clone(), before.rise_k.clone(), before.sizing_net_splits_seen)
                } else {
                    (current_a, rise_k, sizing_net_splits_seen)
                };
                let intent = Self {
                    voltage,
                    current_a,
                    rise_k,
                    sizing_net_splits_seen,
                    min_length_nm: before.min_length_nm,
                    max_length_nm: before.max_length_nm,
                    length_splits_seen: before.length_splits_seen,
                };
                Ok((before, intent))
            }
            Some(IntentSection::LengthLimits) => {
                if input.working_voltage.is_some() || !sizing_omitted {
                    return Err(CommandError::InvalidParams("A length_limits-only update cannot include working_voltage or sizing targets.".into()));
                }
                if matches!(target, Target::NetClass { .. }) {
                    return Err(CommandError::InvalidParams("Length limits are authored on a net, not a net class.".into()));
                }
                // A scoped edit patches just the named bounds. Explicit null clears one;
                // an empty section still clears both, including on a historical owner.
                let previous = target.existing(project, false)?;
                let (min, max) = match (input.min_length_nm, input.max_length_nm) {
                    (None, None) => (None, None),
                    (min, max) => (min.unwrap_or(previous.min_length_nm), max.unwrap_or(previous.max_length_nm)),
                };
                let (min_length_nm, max_length_nm, length_splits_seen) = Self::checked_lengths(min, max, project, target)?;
                let before = target.existing(project, min_length_nm.is_some() || max_length_nm.is_some())?;
                let intent = Self {
                    voltage: before.voltage.clone(),
                    current_a: before.current_a.clone(),
                    rise_k: before.rise_k.clone(),
                    sizing_net_splits_seen: before.sizing_net_splits_seen,
                    min_length_nm,
                    max_length_nm,
                    length_splits_seen,
                };
                Ok((before, intent))
            }
        }
    }

    /// Read only authored intent. A null working voltage is explicitly unset, including on a
    /// historical net; sizing targets and length limits are listed only when authored, so the
    /// reply of a net without them keeps its earlier shape. The address of a reference is
    /// qualified for the current registry without following lineage.
    fn inspect(&self, project: &Project) -> Value {
        let voltage = self.voltage.as_ref().map(|voltage| {
            let reference = match voltage.reference {
                Reference::Earth {} => json!({"kind": "earth"}),
                Reference::Net { net } => json!({"kind": "net", "address": NetAddress { project: project.id(), scope: project.net_scope(), net }}),
            };
            json!({"magnitude": voltage.magnitude_volts.inspect(Quantity::Voltage), "basis": voltage.basis, "reference": reference})
        });
        let mut result = json!({"working_voltage": voltage});
        if let Some(current) = &self.current_a {
            result["maximum_continuous_current"] = current.inspect(Quantity::Current);
        }
        if let Some(rise) = &self.rise_k {
            result["allowed_temperature_rise"] = rise.inspect(Quantity::Temperature);
        }
        for (kind, limit) in self.length_limits() {
            result[kind.as_str()] = json!(limit);
        }
        result
    }

    /// Read one authored working voltage with its review state, without guessing inheritance.
    pub(crate) fn working_voltage_view(&self, project: &Project, owner_net: Option<Uuid>) -> Option<WorkingVoltageView> {
        let voltage = self.voltage.as_ref()?;
        let reasons = voltage.review_reasons(project, owner_net);
        let basis = match voltage.basis {
            VoltageBasis::Dc => "dc",
            VoltageBasis::PeakAc => "peak_ac",
        };
        let reference = match voltage.reference {
            Reference::Earth {} => VoltageReference::Earth,
            Reference::Net { net } => VoltageReference::Net(net),
        };
        Some(WorkingVoltageView {
            magnitude_volts: voltage.magnitude_volts.0.clone(),
            basis,
            reference,
            review: if reasons.is_empty() { "current" } else { "needs_review" },
            reasons,
        })
    }

    /// Report where an authored requirement came from and whether it still describes current
    /// nets. Inspection itself does not verify board compliance (the design check measures length
    /// limits on a board, while ERC uses the declared voltage for rating checks). An owner or reference that
    /// was split (even when one branch kept its UUID), merged, left ambiguous, retired by
    /// resolution or removed keeps the original declaration and reference but flags it for review;
    /// nothing is redirected.
    fn requirement(&self, project: &Project, target: Target) -> Value {
        if self.is_empty() {
            return Value::Null;
        }
        let (source, owner) = match target {
            Target::Net { address } => ("authored_on_net", Some(address.net)),
            Target::NetClass { .. } => ("authored_on_net_class", None),
        };
        requirement_json(source, self.review_reasons(project, owner))
    }

    /// Report review state for working voltage and current-sizing targets alone, without
    /// conflating an unreviewed split baseline on length limits. Used by the Working voltage
    /// editor so it never prompts to reaffirm length limits that it does not edit.
    fn voltage_requirement(&self, project: &Project, target: Target) -> Value {
        let owner_seen = match (&self.voltage, self.has_sizing()) {
            (Some(voltage), true) => voltage.net_splits_seen.min(self.sizing_net_splits_seen),
            (Some(voltage), false) => voltage.net_splits_seen,
            (None, true) => self.sizing_net_splits_seen,
            (None, false) => return Value::Null,
        };
        let (source, owner) = match target {
            Target::Net { address } => ("authored_on_net", Some(address.net)),
            Target::NetClass { .. } => ("authored_on_net_class", None),
        };
        let mut reasons = Vec::new();
        if let Some(net) = owner
            && let Some(reason) = net_review_reason(project, net, owner_seen, "net")
        {
            reasons.push(reason);
        }
        if let Some(voltage) = &self.voltage
            && let Reference::Net { net } = voltage.reference
            && let Some(reason) = net_review_reason(project, net, voltage.reference_splits_seen, "reference")
        {
            reasons.push(reason);
        }
        requirement_json(source, reasons)
    }

    /// A selected reference is not inherited or changed when other intent fields change.
    fn reference(&self) -> Option<Reference> {
        self.voltage.as_ref().map(|voltage| voltage.reference)
    }

    /// Return the local net UUID referenced by an authored working voltage, if any.
    pub(crate) fn referenced_net(&self) -> Option<Uuid> {
        match self.reference()? {
            Reference::Net { net } => Some(net),
            Reference::Earth {} => None,
        }
    }
}

/// Format one requirement review block with its shared unverified status.
fn requirement_json(source: &'static str, reasons: Vec<String>) -> Value {
    json!({
        "source": source,
        "verification": "unverified",
        "review": if reasons.is_empty() { "current" } else { "needs_review" },
        "reasons": reasons,
    })
}

/// Read-only projection of one authored working voltage for internal consumers such as the
/// power tree, reusing the exact review rules of [`IntentV1::requirement`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkingVoltageView {
    pub magnitude_volts: String,
    pub basis: &'static str,
    pub reference: VoltageReference,
    pub review: &'static str,
    pub reasons: Vec<String>,
}

/// Voltage reference identity without formatting it into a full command address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum VoltageReference {
    Earth,
    Net(Uuid),
}

/// Validate a presented net address against the project's current authority, without attaching it.
fn local_net(project: &Project, address: NetAddress) -> Result<Uuid, CommandError> {
    if address.project != project.id() || address.scope != project.net_scope() || address.net.is_nil() {
        return Err(CommandError::InvalidParams("Unknown or foreign scoped net identity.".into()));
    }
    Ok(address.net)
}

/// Refuse newer or unknown command interpretations rather than applying a partial edit.
fn check_version(version: u8) -> Result<(), CommandError> {
    if version != CONTRACT_VERSION {
        return Err(CommandError::InvalidParams("Unsupported authored electrical intent version.".into()));
    }
    Ok(())
}

impl Target {
    /// Load the exact authored record. A historical net's declaration can be inspected and
    /// cleared, but not replaced: `declaring` refuses a nonempty edit of an inactive identity.
    fn existing(self, project: &Project, declaring: bool) -> Result<&IntentV1, CommandError> {
        match self {
            Self::Net { address } => {
                let record = project
                    .net_registry
                    .record(local_net(project, address)?)
                    .ok_or_else(|| CommandError::InvalidParams("Unknown net identity.".into()))?;
                if declaring && !matches!(record.state, State::Active {}) {
                    return Err(CommandError::Unavailable("A net that no longer exists can only have its declaration cleared.".into()));
                }
                Ok(&record.authored_intent)
            }
            Self::NetClass { project: owner, class } => {
                if owner != project.id() {
                    return Err(CommandError::InvalidParams("Foreign net class owner.".into()));
                }
                let class = project.net_classes.get(class).ok_or_else(|| CommandError::InvalidParams("Unknown net class.".into()))?;
                Ok(&class.authored_intent)
            }
        }
    }

    /// Prepare one sparse replacement on a private snapshot; no session state is touched here.
    fn replace(self, project: &Project, intent: IntentV1) -> Result<Project, CommandError> {
        let mut candidate = project.clone();
        match self {
            Self::Net { address } => {
                let registry = Arc::make_mut(&mut candidate.net_registry);
                let record = Arc::make_mut(&mut registry.records)
                    .iter_mut()
                    .find(|record| record.id == address.net)
                    .ok_or_else(|| CommandError::InvalidParams("Unknown net identity.".into()))?;
                record.authored_intent = intent;
                registry.validate_encoded_size().map_err(CommandError::InvalidParams)?;
            }
            Self::NetClass { class, .. } => {
                let catalog = Arc::make_mut(&mut candidate.net_classes);
                let class = catalog
                    .definitions
                    .iter_mut()
                    .find(|entry| entry.id == class)
                    .ok_or_else(|| CommandError::InvalidParams("Unknown net class.".into()))?;
                class.revision = class.revision.checked_add(1).ok_or_else(|| CommandError::Unavailable("Class revision exhausted.".into()))?;
                class.authored_intent = intent;
            }
        }
        Ok(candidate)
    }
}

/// A newly selected reference must be a different, current named net. An unchanged historical
/// reference is kept as authored (even after its label is removed); no descendant is guessed.
fn check_new_reference(project: &Project, target: Target, net: Uuid) -> Result<(), CommandError> {
    if matches!(target, Target::Net { address } if address.net == net) {
        return Err(CommandError::InvalidParams("A net cannot be its own voltage reference.".into()));
    }
    let record = project
        .net_registry
        .record(net)
        .filter(|r| matches!(r.state, State::Active {}))
        .ok_or_else(|| CommandError::InvalidParams("Choose an active reference net.".into()))?;
    let graph = Graph::build(project).map_err(CommandError::InvalidParams)?;
    if graph.network(&record.primary).is_none_or(|i| graph.networks[i].names.is_empty()) {
        return Err(CommandError::InvalidParams("Choose a named reference net.".into()));
    }
    Ok(())
}

impl Session {
    /// Replace the addressed authored values as one engine transaction. No-ops and dry runs
    /// preserve the revision, history, observer and project Arc. Dry run validates the same
    /// metadata candidate, including the native document-size preflight when schematic directives
    /// are present. The edit cannot change topology or adopt generated net numbers.
    pub(crate) fn set_electrical_intent(&mut self, params: &Value) -> Result<(), CommandError> {
        let request: SetInput = serde_json::from_value(params.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        check_version(request.version)?;
        self.check_revision(&json!({"expected_revision": request.expected_revision}))?;
        let project = self.open_project()?;
        let (before, intent) = IntentV1::prepare_set(request.intent, request.only, project, request.target)?;
        if before == &intent {
            return Ok(());
        }
        if let Some(Reference::Net { net }) = intent.reference().filter(|reference| Some(*reference) != before.reference()) {
            check_new_reference(project, request.target, net)?;
        }
        let candidate = request.target.replace(project, intent)?;
        candidate.carry_net_proof_after_intent_edit(project);
        let candidate = Arc::new(candidate);
        if !candidate.schematic_directives.is_empty() {
            crate::persistence::check_documents_size(candidate.clone()).map_err(CommandError::InvalidParams)?;
        }
        if !request.dry_run {
            self.adopt_change(candidate, 0);
        }
        Ok(())
    }

    /// Inspect authored values and the current revision, without resolving class or board policy.
    pub(crate) fn inspect_electrical_intent(&self, params: &Value) -> Result<Value, CommandError> {
        let request: InspectInput = serde_json::from_value(params.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        check_version(request.version)?;
        let project = self.open_project()?;
        let mut result = project.electrical_intent(request.target)?;
        result["version"] = json!(CONTRACT_VERSION);
        result["revision"] = json!(self.revision());
        Ok(result)
    }
}

impl Project {
    /// Read one record's authored values and requirement state exactly as
    /// `electrical_intent.inspect` reports them, for in-process editors that hold a snapshot.
    pub fn inspect_electrical_intent(&self, target: &Value) -> Result<Value, CommandError> {
        let target: Target = named(target.clone()).map_err(|error: serde_json::Error| CommandError::InvalidParams(error.to_string()))?;
        self.electrical_intent(target)
    }

    /// Read the working-voltage portion of one record's requirement state, independent of
    /// length-limit split review, for the Working voltage editor.
    pub fn inspect_working_voltage_requirement(&self, target: &Value) -> Result<Value, CommandError> {
        let target: Target = named(target.clone()).map_err(|error: serde_json::Error| CommandError::InvalidParams(error.to_string()))?;
        Ok(target.existing(self, false)?.voltage_requirement(self, target))
    }

    /// Share one read path between the command adapter and in-process editors.
    fn electrical_intent(&self, target: Target) -> Result<Value, CommandError> {
        let intent = target.existing(self, false)?;
        let mut report = json!({"target":target, "intent": intent.inspect(self), "requirement": intent.requirement(self, target)});
        // Keep the aggregate for existing clients. A scoped save can acknowledge the owner's
        // split for length without acknowledging it for sizing or voltage (or vice versa).
        if let Target::Net { address } = target
            && intent.has_lengths()
        {
            let reasons = net_review_reason(self, address.net, intent.length_splits_seen, "net").into_iter().collect();
            report["length_requirement"] = requirement_json("authored_on_net", reasons);
        }
        Ok(report)
    }
}

/// Decode only a nonempty canonical payload with named fields. Older project headers
/// additionally refuse its presence, and older builds refuse it as an unknown field.
pub(crate) fn stored<'de, D: serde::Deserializer<'de>>(de: D) -> Result<IntentV1, D::Error> {
    let intent: IntentV1 = named(de)?;
    if intent.is_empty()
        || (!intent.has_sizing() && intent.sizing_net_splits_seen != 0)
        || (!intent.has_lengths() && intent.length_splits_seen != 0)
        || [&intent.current_a, &intent.rise_k].into_iter().flatten().any(|v| !v.valid(false) || v.0 == "0")
        || intent.voltage.as_ref().is_some_and(|v| !v.magnitude_volts.valid(v.basis == VoltageBasis::Dc))
        || valid_lengths(intent.min_length_nm, intent.max_length_nm).is_err()
    {
        return Err(serde::de::Error::custom("Saved electrical intent must be nonempty and contain canonical values."));
    }
    Ok(intent)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod length_tests;
