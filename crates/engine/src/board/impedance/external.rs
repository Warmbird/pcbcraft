//! Imported external impedance results from a field solver or external document.
//!
//! An imported result records a value produced outside PCBCraft together with its provenance
//! (`source`, `source_id`, `source_revision`, `method`, `date`, optional `notes`) and the exact
//! electrical stackup fingerprint (`stack_revision`) active at import time. While the board's
//! physical stackup matches that fingerprint and all referenced copper layers remain present, the
//! record reports `status: "imported"`. A change to the board-wide [`stack_revision`] marks
//! all historical records with a different fingerprint `status: "stale"`. The fingerprint covers
//! strata, masks and referenced dielectric reports, not overall board thickness or layer groups.
//!
//! Importing requires a current `stack_revision` matching the board's setup so stale authority is
//! rejected before mutation. Target-band comparison reuses [`super::compare_to_band`] and never
//! emits a `keep`, `change` or `too_close_to_call` decision for a stale record or an unqualified
//! point value.

use serde::{Deserialize, Serialize, de};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fmt, marker::PhantomData, sync::Arc};
use uuid::Uuid;

use super::{
    BandDecision, ImpedanceInterval,
    command::{parse_error_bound, parse_target},
    compare_to_band,
};
use crate::{
    CommandError, Project, Session,
    board::{
        materials::{Construction, MaterialRef},
        setup::{BoardSetup, LayerPurpose, Stratum},
    },
};

#[cfg(test)]
mod tests;

/// Import or refresh one external impedance result on a board.
pub const IMPORT_EXTERNAL_IMPEDANCE: &str = "pcb.import_external_impedance";
/// Inspect imported external impedance results on a board without changing history.
pub const INSPECT_EXTERNAL_IMPEDANCE: &str = "pcb.inspect_external_impedance";
/// Remove one imported external impedance result from a board.
pub const REMOVE_EXTERNAL_IMPEDANCE: &str = "pcb.remove_external_impedance";

/// Version of the external impedance inspection contract.
pub(crate) const REPORT_VERSION: u8 = 1;

/// Maximum imported results stored on one board.
pub const MAX_EXTERNAL_RESULTS: usize = 256;
/// Maximum characters in name and required provenance text fields.
pub const MAX_PROVENANCE_CHARS: usize = 256;
/// Maximum characters in optional provenance notes.
pub const MAX_NOTES_CHARS: usize = 512;
/// Maximum accepted dimension in nanometres (100 mm), matching stackup limits.
pub const MAX_LENGTH_NM: i64 = 100_000_000;
/// Maximum accepted impedance or uncertainty in milliohms (10 kΩ).
pub const MAX_MILLIOHM: u64 = 10_000_000;
/// Maximum accepted effective Dk in millionths (Dk 1000).
pub const MAX_DK_MILLIONTHS: u32 = 1_000_000_000;
/// Maximum accepted propagation delay in femtoseconds per millimetre (100 ns/mm).
pub const MAX_DELAY_FS_PER_MM: u64 = 100_000_000;
/// Maximum reference copper layers recorded for one cross-section.
pub const MAX_REFERENCE_LAYERS: usize = 2;

/// Prefix of canonical electrical-stackup fingerprints.
const STACK_REVISION_PREFIX: &str = "v1:";

/// Transmission-line coupling mode of an imported external impedance result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CouplingMode {
    SingleEnded,
    Differential,
}

impl CouplingMode {
    /// Stable serialized mode string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SingleEnded => "single_ended",
            Self::Differential => "differential",
        }
    }
}

/// Offline provenance of an external solver or document result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalProvenance {
    /// Field solver, fab house table or external document that produced the value.
    pub source: String,
    /// Stable identifier within that source (report ID, table row or solver run ID).
    pub source_id: String,
    /// Revision of the external document, fab stackup table or solver model.
    pub source_revision: String,
    /// Method used by the external source (for example 2D BEM field solver or fab report).
    pub method: String,
    /// Calendar date of the external result (`YYYY-MM-DD`, years 1900 through 9999).
    pub date: String,
    /// Optional short engineering note retained verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::board::setup::present")]
    pub notes: Option<String>,
}

/// One imported external impedance result stored on a board.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalImpedanceResult {
    /// Stable board-local identity, preserved across updates, save/reopen and undo/redo.
    pub id: Uuid,
    /// Display name of the imported cross-section result.
    pub name: String,
    /// Copper signal layer UUID that was solved.
    pub layer: Uuid,
    /// Single-ended or differential coupling mode.
    pub mode: CouplingMode,
    /// Trace width in nanometres.
    pub width_nm: i64,
    /// Edge-to-edge pair spacing in nanometres (present iff `mode == Differential`).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::board::setup::present")]
    pub gap_nm: Option<i64>,
    /// Optional assumed reference copper layer UUIDs in canonical ascending order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_layers: Vec<Uuid>,
    /// Imported impedance in whole milliohms.
    pub impedance_milliohm: u64,
    /// Optional stated symmetric ± uncertainty in milliohms.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::board::setup::present")]
    pub uncertainty_milliohm: Option<u64>,
    /// Optional effective dielectric constant in millionths.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::board::setup::present")]
    pub effective_dk_millionths: Option<u32>,
    /// Optional propagation delay in femtoseconds per millimetre.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::board::setup::present")]
    pub delay_fs_per_mm: Option<u64>,
    /// Source, ID, revision, method and date of the external value.
    #[serde(deserialize_with = "named_object_de")]
    pub provenance: ExternalProvenance,
    /// Electrical stackup fingerprint active when this result was imported.
    pub stack_revision: String,
}

/// Currency status of an imported external impedance result against the board's current stackup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalImpedanceStatus {
    /// Current against the board's active stackup and referenced copper layers.
    Imported,
    /// Historical record invalidated by a subsequent stackup, material, mask or layer edit.
    Stale,
}

impl ExternalImpedanceStatus {
    /// Stable serialized status string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Imported => "imported",
            Self::Stale => "stale",
        }
    }
}

/// Compute the canonical electrical-stackup fingerprint (`v1:<64 hex>`) of `setup`.
///
/// Covers physical strata (layer order, copper thicknesses/tolerances/basis/base_copper/roles,
/// dielectric thicknesses/tolerances/material/constructions), front and back solder masks, and
/// the dielectric reports of every embedded material referenced by a dielectric stratum.
/// Display-only layer renames, documentation layers, layer groups and board copper edits do not
/// alter this fingerprint.
#[must_use]
pub fn stack_revision(setup: &BoardSetup) -> String {
    let stackup = setup.stackup();
    let mut referenced = BTreeSet::new();
    for stratum in &stackup.strata {
        if let Stratum::Dielectric { construction: Some(construction), .. } = stratum {
            match construction {
                Construction::Core { material: Some(mat), .. } => {
                    referenced.insert(*mat);
                }
                Construction::Core { material: None, .. } => {}
                Construction::Prepreg { plies } => {
                    for ply in plies {
                        if let Some(mat) = ply.material {
                            referenced.insert(mat);
                        }
                    }
                }
            }
        }
    }
    let materials: Vec<(MaterialRef, &[crate::board::materials::DielectricReport])> = referenced
        .into_iter()
        .filter_map(|reference| {
            setup.materials().iter().find(|material| material.reference() == reference).map(|material| (reference, material.dielectric.as_slice()))
        })
        .collect();
    let canonical = json!({
        "version": 1,
        "strata": &stackup.strata,
        "front_solder_mask": &stackup.front_solder_mask,
        "back_solder_mask": &stackup.back_solder_mask,
        "materials": materials,
    });
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string().as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(STACK_REVISION_PREFIX.len() + 64);
    out.push_str(STACK_REVISION_PREFIX);
    for byte in digest {
        use fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Validate a trimmed single-line text field.
fn valid_text(value: &str, max_chars: usize) -> bool {
    !value.is_empty() && value.trim() == value && value.chars().count() <= max_chars && !value.chars().any(char::is_control)
}

/// Validate a strict Gregorian `YYYY-MM-DD` calendar date.
fn valid_iso_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    if !bytes[..4].iter().chain(&bytes[5..7]).chain(&bytes[8..]).all(u8::is_ascii_digit) {
        return false;
    }
    let Ok(year) = value[0..4].parse::<u32>() else { return false };
    let Ok(month) = value[5..7].parse::<u32>() else { return false };
    let Ok(day) = value[8..10].parse::<u32>() else { return false };
    if !(1900..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    day <= max_day
}

/// Validate the syntax of a `v1:<64 lowercase hex>` stackup fingerprint.
pub(crate) fn valid_stack_revision(value: &str) -> bool {
    value.strip_prefix(STACK_REVISION_PREFIX).is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// Validate one provenance block.
fn validate_provenance(provenance: &ExternalProvenance) -> Result<(), String> {
    for (field, value) in [
        ("provenance.source", provenance.source.as_str()),
        ("provenance.source_id", provenance.source_id.as_str()),
        ("provenance.source_revision", provenance.source_revision.as_str()),
        ("provenance.method", provenance.method.as_str()),
    ] {
        if !valid_text(value, MAX_PROVENANCE_CHARS) {
            return Err(format!("{field} requires 1 to {MAX_PROVENANCE_CHARS} characters without surrounding whitespace or control characters"));
        }
    }
    if !valid_iso_date(&provenance.date) {
        return Err("provenance.date must be a valid calendar date in YYYY-MM-DD format".into());
    }
    if let Some(notes) = &provenance.notes
        && !valid_text(notes, MAX_NOTES_CHARS)
    {
        return Err(format!("provenance.notes requires 1 to {MAX_NOTES_CHARS} characters without surrounding whitespace or control characters"));
    }
    Ok(())
}

/// Validate one stored or incoming external impedance record's internal invariants.
///
/// Layer membership in the board's current stackup is checked only at import time; stored
/// historical records remain valid if the stackup or layers later change, and report `stale`.
pub(crate) fn validate_record(record: &ExternalImpedanceResult) -> Result<(), String> {
    if record.id.is_nil() {
        return Err("external impedance result id must be a non-nil UUID".into());
    }
    if !valid_text(&record.name, MAX_PROVENANCE_CHARS) {
        return Err(format!("name requires 1 to {MAX_PROVENANCE_CHARS} characters without surrounding whitespace or control characters"));
    }
    if record.layer.is_nil() {
        return Err("layer must be a non-nil copper layer UUID".into());
    }
    if !(1..=MAX_LENGTH_NM).contains(&record.width_nm) {
        return Err(format!("width_nm must be between 1 and {MAX_LENGTH_NM}"));
    }
    match (record.mode, record.gap_nm) {
        (CouplingMode::SingleEnded, Some(_)) => {
            return Err("gap_nm is only allowed when mode is differential".into());
        }
        (CouplingMode::SingleEnded, None) => {}
        (CouplingMode::Differential, None) => {
            return Err("gap_nm is required when mode is differential".into());
        }
        (CouplingMode::Differential, Some(gap)) if !(1..=MAX_LENGTH_NM).contains(&gap) => {
            return Err(format!("gap_nm must be between 1 and {MAX_LENGTH_NM}"));
        }
        (CouplingMode::Differential, Some(_)) => {}
    }
    if record.reference_layers.len() > MAX_REFERENCE_LAYERS {
        return Err(format!("reference_layers supports at most {MAX_REFERENCE_LAYERS} copper layers"));
    }
    for &reference in &record.reference_layers {
        if reference.is_nil() {
            return Err("reference_layers must contain only non-nil UUIDs".into());
        }
        if reference == record.layer {
            return Err("reference_layers cannot include the signal layer itself".into());
        }
    }
    if record.reference_layers.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err("reference_layers must contain distinct UUIDs in canonical ascending order".into());
    }
    if !(1..=MAX_MILLIOHM).contains(&record.impedance_milliohm) {
        return Err(format!("impedance_milliohm must be between 1 and {MAX_MILLIOHM}"));
    }
    if let Some(uncertainty) = record.uncertainty_milliohm
        && (uncertainty == 0 || uncertainty >= record.impedance_milliohm)
    {
        return Err("uncertainty_milliohm must be at least 1 and strictly less than impedance_milliohm".into());
    }
    if let Some(dk) = record.effective_dk_millionths
        && !(1_000_001..=MAX_DK_MILLIONTHS).contains(&dk)
    {
        return Err(format!("effective_dk_millionths must be above 1000000 and at most {MAX_DK_MILLIONTHS}"));
    }
    if let Some(delay) = record.delay_fs_per_mm
        && !(1..=MAX_DELAY_FS_PER_MM).contains(&delay)
    {
        return Err(format!("delay_fs_per_mm must be between 1 and {MAX_DELAY_FS_PER_MM}"));
    }
    validate_provenance(&record.provenance)?;
    if !valid_stack_revision(&record.stack_revision) {
        return Err("stack_revision must be a canonical v1:<64 lowercase hex> stackup fingerprint".into());
    }
    Ok(())
}

/// Validate a board's full external impedance result list for persistence and commits.
pub(crate) fn validate(project: &Project) -> Result<(), String> {
    let results = &project.board.external_impedance_results;
    if results.len() > MAX_EXTERNAL_RESULTS {
        return Err(format!("a board supports at most {MAX_EXTERNAL_RESULTS} external impedance results"));
    }
    let mut previous: Option<Uuid> = None;
    for result in results.iter() {
        if previous.is_some_and(|id| id >= result.id) {
            return Err("external_impedance_results must have unique UUIDs in ascending order".into());
        }
        validate_record(result)?;
        previous = Some(result.id);
    }
    Ok(())
}

/// Deserialize a named JSON object only (refuses positional arrays).
fn named_object_de<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: de::Deserializer<'de>,
    T: de::DeserializeOwned,
{
    struct Visitor<T>(PhantomData<T>);
    impl<'de, T: de::DeserializeOwned> de::Visitor<'de> for Visitor<T> {
        type Value = T;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a JSON object with named fields")
        }
        fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            T::deserialize(de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(Visitor(PhantomData))
}

/// Deserialize a JSON array whose items are strictly named JSON objects (refuses positional arrays).
fn named_object_list<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: de::Deserializer<'de>,
    T: de::DeserializeOwned,
{
    struct Wrapper<T>(T);
    impl<'de, T: de::DeserializeOwned> Deserialize<'de> for Wrapper<T> {
        fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            named_object_de(deserializer).map(Self)
        }
    }
    let items: Vec<Wrapper<T>> = Vec::deserialize(deserializer)?;
    Ok(items.into_iter().map(|item| item.0).collect())
}

/// Deserialize `external_impedance_results` on `BoardDocument`: must be omitted when empty, never
/// null or empty, and every entry must be a named JSON object.
pub(crate) fn stored_results<'de, D>(deserializer: D) -> Result<Option<Vec<ExternalImpedanceResult>>, D::Error>
where
    D: de::Deserializer<'de>,
{
    let items: Vec<ExternalImpedanceResult> = named_object_list(deserializer)?;
    if items.is_empty() {
        return Err(de::Error::custom("external_impedance_results must be omitted when empty"));
    }
    Ok(Some(items))
}

/// Evaluate one stored result's status and staleness reasons against the board's current setup.
#[must_use]
pub fn evaluate_status(record: &ExternalImpedanceResult, setup: Option<&BoardSetup>) -> (ExternalImpedanceStatus, Option<String>, Vec<String>) {
    let Some(setup) = setup else {
        return (ExternalImpedanceStatus::Stale, None, vec!["board has no stackup setup".into()]);
    };
    let current = stack_revision(setup);
    let mut reasons = Vec::new();
    if record.stack_revision != current {
        reasons.push(format!("the board stackup changed since import (recorded {}, current {current})", record.stack_revision));
    }
    let has_copper = |id: Uuid| setup.layers().iter().any(|layer| layer.id == id && layer.purpose == LayerPurpose::Copper);
    if !has_copper(record.layer) {
        reasons.push(format!("signal copper layer {} is no longer present in the stackup", record.layer));
    }
    for &reference in &record.reference_layers {
        if !has_copper(reference) {
            reasons.push(format!("reference copper layer {reference} is no longer present in the stackup"));
        }
    }
    let status = if reasons.is_empty() { ExternalImpedanceStatus::Imported } else { ExternalImpedanceStatus::Stale };
    (status, Some(current), reasons)
}

/// Convert a [`BandDecision`] to its stable JSON string.
const fn decision_name(decision: BandDecision) -> &'static str {
    match decision {
        BandDecision::Keep => "keep",
        BandDecision::Change => "change",
        BandDecision::TooCloseToCall => "too_close_to_call",
    }
}

/// Build the optional band-comparison block for one inspected external impedance record.
fn band_report(record: &ExternalImpedanceResult, stale_reasons: &[String], target: ImpedanceInterval, error_bound_millionths: Option<u32>) -> Value {
    let (target_low, target_high) = target.endpoints();
    let target_json = json!({"min_ohms": target_low, "max_ohms": target_high});
    if !stale_reasons.is_empty() {
        return json!({
            "target_ohms": target_json,
            "interval_ohms": Value::Null,
            "decision": Value::Null,
            "reason": format!("imported result is stale: {}", stale_reasons.join("; ")),
        });
    }
    let z_ohms = record.impedance_milliohm as f64 / 1e3;
    let base_interval = match record.uncertainty_milliohm {
        Some(uncertainty) => {
            let low = (record.impedance_milliohm - uncertainty) as f64 / 1e3;
            let high = (record.impedance_milliohm + uncertainty) as f64 / 1e3;
            Some((low, high))
        }
        None => None,
    };
    let qualified = match (base_interval, error_bound_millionths) {
        (None, None) => {
            return json!({
                "target_ohms": target_json,
                "interval_ohms": Value::Null,
                "decision": Value::Null,
                "reason": "no stated uncertainty or error bound: record uncertainty_milliohm or pass error_bound_millionths; an unqualified point value is not compared",
            });
        }
        (Some((low, high)), None) => ImpedanceInterval::new(low, high),
        (None, Some(bound)) => {
            let rel = f64::from(bound) / 1_000_000.0;
            ImpedanceInterval::new(z_ohms / (1.0 + rel), z_ohms / (1.0 - rel))
        }
        (Some((low, high)), Some(bound)) => {
            let rel = f64::from(bound) / 1_000_000.0;
            ImpedanceInterval::new(low / (1.0 + rel), high / (1.0 - rel))
        }
    };
    let Some(interval) = qualified else {
        return json!({
            "target_ohms": target_json,
            "interval_ohms": Value::Null,
            "decision": Value::Null,
            "reason": "qualified impedance interval is invalid",
        });
    };
    let (low, high) = interval.endpoints();
    let decision = compare_to_band(interval, target);
    json!({
        "target_ohms": target_json,
        "interval_ohms": {"low": low, "high": high},
        "decision": decision_name(decision),
    })
}

/// Format one external impedance result for inspection, commands and `inspect_project`.
fn format_result(
    record: &ExternalImpedanceResult,
    setup: Option<&BoardSetup>,
    target: Option<ImpedanceInterval>,
    error_bound_millionths: Option<u32>,
) -> Value {
    let (status, current_stack_revision, stale_reasons) = evaluate_status(record, setup);
    let layer_name = setup.and_then(|setup| setup.layers().iter().find(|layer| layer.id == record.layer).map(|layer| layer.name.clone()));
    let label = match status {
        ExternalImpedanceStatus::Imported => "imported external value for this cross-section; not computed by PCBCraft",
        ExternalImpedanceStatus::Stale => "stale imported external value; see stale_reasons",
    };
    let mut value = json!({
        "id": record.id,
        "name": record.name,
        "status": status.as_str(),
        "label": label,
        "stale": status == ExternalImpedanceStatus::Stale,
        "stale_reasons": stale_reasons,
        "layer": record.layer,
        "layer_name": layer_name,
        "mode": record.mode.as_str(),
        "width_nm": record.width_nm,
        "reference_layers": record.reference_layers,
        "impedance_milliohm": record.impedance_milliohm,
        "impedance_ohms": record.impedance_milliohm as f64 / 1e3,
        "provenance": record.provenance,
        "stack_revision": record.stack_revision,
        "current_stack_revision": current_stack_revision,
    });
    if let Some(gap_nm) = record.gap_nm {
        value["gap_nm"] = json!(gap_nm);
    }
    if let Some(uncertainty_milliohm) = record.uncertainty_milliohm {
        value["uncertainty_milliohm"] = json!(uncertainty_milliohm);
        value["uncertainty_ohms"] = json!(uncertainty_milliohm as f64 / 1e3);
    }
    if let Some(dk) = record.effective_dk_millionths {
        value["effective_dk_millionths"] = json!(dk);
        value["effective_dk"] = json!(f64::from(dk) / 1_000_000.0);
    }
    if let Some(delay) = record.delay_fs_per_mm {
        value["delay_fs_per_mm"] = json!(delay);
        value["delay_ps_per_mm"] = json!(delay as f64 / 1_000.0);
    }
    if let Some(target) = target {
        value["band"] = band_report(record, &stale_reasons, target, error_bound_millionths);
    }
    value
}

impl crate::board::view::BoardView<'_> {
    /// Imported external impedance results in UUID order, each evaluated against the board's current stackup.
    pub fn inspect_external_impedance(self) -> Vec<Value> {
        let project = self.project();
        let setup = project.board.setup.as_ref();
        project.board.external_impedance_results.iter().map(|record| format_result(record, setup, None, None)).collect()
    }
}

/// Catalog schema for `name`.
pub(crate) fn name_schema() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": MAX_PROVENANCE_CHARS,
    })
}

/// Catalog schema for `mode`.
pub(crate) fn mode_schema() -> Value {
    json!({"type": "string", "enum": ["single_ended", "differential"]})
}

/// Catalog schema for positive cross-section lengths (`width_nm`, `gap_nm`).
pub(crate) fn length_schema() -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": MAX_LENGTH_NM})
}

/// Catalog schema for `reference_layers`.
pub(crate) fn reference_layers_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 0,
        "maxItems": MAX_REFERENCE_LAYERS,
        "uniqueItems": true,
        "items": {"type": "string", "format": "uuid"},
    })
}

/// Catalog schema for milliohm values (`impedance_milliohm`, `uncertainty_milliohm`).
pub(crate) fn milliohm_schema() -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": MAX_MILLIOHM})
}

/// Catalog schema for `effective_dk_millionths`.
pub(crate) fn effective_dk_schema() -> Value {
    json!({"type": "integer", "exclusiveMinimum": 1_000_000, "maximum": MAX_DK_MILLIONTHS})
}

/// Catalog schema for `delay_fs_per_mm`.
pub(crate) fn delay_schema() -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": MAX_DELAY_FS_PER_MM})
}

/// Catalog schema for `provenance`.
pub(crate) fn provenance_schema() -> Value {
    let field = json!({"type": "string", "minLength": 1, "maxLength": MAX_PROVENANCE_CHARS});
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["source", "source_id", "source_revision", "method", "date"],
        "properties": {
            "source": field,
            "source_id": field,
            "source_revision": field,
            "method": field,
            "date": {"type": "string", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$"},
            "notes": {"type": "string", "minLength": 1, "maxLength": MAX_NOTES_CHARS},
        }
    })
}

/// Catalog schema for `stack_revision`.
pub(crate) fn stack_revision_schema() -> Value {
    json!({"type": "string", "pattern": "^v1:[0-9a-f]{64}$"})
}

/// Validate `name` before dispatch.
pub(crate) fn validate_name_param(value: &Value) -> Result<(), &'static str> {
    value
        .as_str()
        .filter(|text| valid_text(text, MAX_PROVENANCE_CHARS))
        .map(|_| ())
        .ok_or("must be 1 to 256 characters without surrounding whitespace or control characters")
}

/// Validate `mode` before dispatch.
pub(crate) fn validate_mode_param(value: &Value) -> Result<(), &'static str> {
    match value.as_str() {
        Some("single_ended" | "differential") => Ok(()),
        _ => Err("must be single_ended or differential"),
    }
}

/// Validate `width_nm` / `gap_nm` before dispatch.
pub(crate) fn validate_length_param(value: &Value) -> Result<(), &'static str> {
    value.as_i64().filter(|length| (1..=MAX_LENGTH_NM).contains(length)).map(|_| ()).ok_or("must be a whole number of nanometres from 1 to 100000000")
}

/// Validate `reference_layers` before dispatch.
pub(crate) fn validate_reference_layers_param(value: &Value) -> Result<(), &'static str> {
    let Some(items) = value.as_array() else {
        return Err("must be an array of at most 2 distinct non-nil copper layer UUIDs");
    };
    if items.len() > MAX_REFERENCE_LAYERS {
        return Err("must contain at most 2 copper layer UUIDs");
    }
    let mut seen = BTreeSet::new();
    for item in items {
        let Some(id) = item.as_str().and_then(|s| Uuid::parse_str(s).ok()).filter(|id| !id.is_nil()) else {
            return Err("each reference layer must be a non-nil UUID");
        };
        if !seen.insert(id) {
            return Err("reference_layers must not repeat a layer UUID");
        }
    }
    Ok(())
}

/// Validate `impedance_milliohm` / `uncertainty_milliohm` before dispatch.
pub(crate) fn validate_milliohm_param(value: &Value) -> Result<(), &'static str> {
    value.as_u64().filter(|v| (1..=MAX_MILLIOHM).contains(v)).map(|_| ()).ok_or("must be a whole number of milliohms from 1 to 10000000")
}

/// Validate `effective_dk_millionths` before dispatch.
pub(crate) fn validate_effective_dk_param(value: &Value) -> Result<(), &'static str> {
    value
        .as_u64()
        .filter(|&v| v > 1_000_000 && v <= u64::from(MAX_DK_MILLIONTHS))
        .map(|_| ())
        .ok_or("must be a whole number of millionths above 1000000 and at most 1000000000")
}

/// Validate `delay_fs_per_mm` before dispatch.
pub(crate) fn validate_delay_param(value: &Value) -> Result<(), &'static str> {
    value
        .as_u64()
        .filter(|v| (1..=MAX_DELAY_FS_PER_MM).contains(v))
        .map(|_| ())
        .ok_or("must be a whole number of femtoseconds per mm from 1 to 100000000")
}

/// Validate `provenance` before dispatch.
pub(crate) fn validate_provenance_param(value: &Value) -> Result<(), &'static str> {
    if !value.is_object() {
        return Err("must be an object with source, source_id, source_revision, method and date");
    }
    let parsed: ExternalProvenance = serde_json::from_value(value.clone())
        .map_err(|_| "must be an object with source, source_id, source_revision, method, date and optional notes")?;
    validate_provenance(&parsed).map_err(|_| "provenance fields must be trimmed non-control strings and date must be a valid YYYY-MM-DD")
}

/// Validate `stack_revision` before dispatch.
pub(crate) fn validate_stack_revision_param(value: &Value) -> Result<(), &'static str> {
    value.as_str().filter(|text| valid_stack_revision(text)).map(|_| ()).ok_or("must be a canonical v1:<64 lowercase hex> stackup fingerprint")
}

/// Parse a non-nil UUID parameter.
fn parse_uuid(value: &Value, field: &str) -> Result<Uuid, CommandError> {
    value
        .as_str()
        .and_then(|text| Uuid::parse_str(text).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| CommandError::InvalidParams(format!("`{field}` must be a non-nil UUID")))
}

/// Check that the candidate board fits within the native board document size limit.
fn check_board_size(candidate: &Project) -> Result<(), CommandError> {
    let mut check = crate::persistence::BoardSizeCheck::new(true);
    while !check.step(candidate, 256).map_err(CommandError::InvalidParams)? {}
    Ok(())
}

/// Parse one incoming `pcb.import_external_impedance` record, normalizing `reference_layers`.
fn parse_import(id: Uuid, params: &Value) -> Result<ExternalImpedanceResult, CommandError> {
    let name = params["name"].as_str().ok_or_else(|| CommandError::InvalidParams("missing `name`".into()))?.to_owned();
    let layer = parse_uuid(&params["layer"], "layer")?;
    let mode: CouplingMode = serde_json::from_value(params["mode"].clone())
        .map_err(|_| CommandError::InvalidParams("`mode` must be single_ended or differential".into()))?;
    let width_nm = params["width_nm"].as_i64().ok_or_else(|| CommandError::InvalidParams("missing `width_nm`".into()))?;
    let gap_nm = match params.get("gap_nm") {
        None => None,
        Some(value) => Some(value.as_i64().ok_or_else(|| CommandError::InvalidParams("`gap_nm` must be an integer".into()))?),
    };
    let mut reference_layers = match params.get("reference_layers") {
        None => Vec::new(),
        Some(value) => {
            let items = value.as_array().ok_or_else(|| CommandError::InvalidParams("`reference_layers` must be an array".into()))?;
            items.iter().map(|item| parse_uuid(item, "reference_layers")).collect::<Result<Vec<_>, _>>()?
        }
    };
    reference_layers.sort();
    let impedance_milliohm =
        params["impedance_milliohm"].as_u64().ok_or_else(|| CommandError::InvalidParams("missing `impedance_milliohm`".into()))?;
    let uncertainty_milliohm = match params.get("uncertainty_milliohm") {
        None => None,
        Some(value) => Some(value.as_u64().ok_or_else(|| CommandError::InvalidParams("`uncertainty_milliohm` must be an integer".into()))?),
    };
    let effective_dk_millionths = match params.get("effective_dk_millionths") {
        None => None,
        Some(value) => {
            let raw = value.as_u64().ok_or_else(|| CommandError::InvalidParams("`effective_dk_millionths` must be an integer".into()))?;
            let dk = u32::try_from(raw).map_err(|_| CommandError::InvalidParams("`effective_dk_millionths` out of range".into()))?;
            Some(dk)
        }
    };
    let delay_fs_per_mm = match params.get("delay_fs_per_mm") {
        None => None,
        Some(value) => Some(value.as_u64().ok_or_else(|| CommandError::InvalidParams("`delay_fs_per_mm` must be an integer".into()))?),
    };
    if !params["provenance"].is_object() {
        return Err(CommandError::InvalidParams("`provenance` must be an object with named fields".into()));
    }
    let provenance: ExternalProvenance =
        serde_json::from_value(params["provenance"].clone()).map_err(|error| CommandError::InvalidParams(format!("`provenance`: {error}")))?;
    let stack_revision = params["stack_revision"].as_str().ok_or_else(|| CommandError::InvalidParams("missing `stack_revision`".into()))?.to_owned();
    let record = ExternalImpedanceResult {
        id,
        name,
        layer,
        mode,
        width_nm,
        gap_nm,
        reference_layers,
        impedance_milliohm,
        uncertainty_milliohm,
        effective_dk_millionths,
        delay_fs_per_mm,
        provenance,
        stack_revision,
    };
    validate_record(&record).map_err(CommandError::InvalidParams)?;
    Ok(record)
}

impl Session {
    /// Import or replace one external impedance result on the addressed board.
    ///
    /// Requires a configured board stackup, verifies that `layer` and `reference_layers` are
    /// active copper layers in that stackup, and refuses stale `stack_revision` authority before
    /// publishing. Supports `dry_run: true` and single-step Undo.
    pub(crate) fn import_external_impedance(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.resolve_board(params.get("board").and_then(Value::as_str))?;
        let setup = snapshot.board.setup.as_ref().ok_or_else(|| {
            CommandError::Unavailable("board has no stackup setup; initialize the board setup before importing external impedance results".into())
        })?;
        let current_stack = stack_revision(setup);
        let replace_id = match params.get("replace_id") {
            None => None,
            Some(value) => Some(parse_uuid(value, "replace_id")?),
        };
        let mut results = (*snapshot.board.external_impedance_results).clone();
        let existing_index = if let Some(id) = replace_id {
            let index = results
                .iter()
                .position(|existing| existing.id == id)
                .ok_or_else(|| CommandError::NotFound(format!("unknown external impedance result `{id}`")))?;
            Some(index)
        } else {
            if results.len() >= MAX_EXTERNAL_RESULTS {
                return Err(CommandError::CapExceeded(format!("a board can store at most {MAX_EXTERNAL_RESULTS} external impedance results")));
            }
            None
        };
        let id = replace_id.map_or_else(crate::fresh_id, Ok)?;
        let record = parse_import(id, params)?;
        if record.stack_revision != current_stack {
            return Err(CommandError::InvalidParams(format!(
                "stale stack_revision: expected current stackup fingerprint {current_stack}, got {}",
                record.stack_revision
            )));
        }
        let is_copper = |layer_id: Uuid| setup.layers().iter().any(|layer| layer.id == layer_id && layer.purpose == LayerPurpose::Copper);
        if !is_copper(record.layer) {
            return Err(CommandError::InvalidParams(format!("layer `{}` is not a copper layer in the board stackup", record.layer)));
        }
        for &reference in &record.reference_layers {
            if !is_copper(reference) {
                return Err(CommandError::InvalidParams(format!("reference layer `{reference}` is not a copper layer in the board stackup")));
            }
        }
        let dry_run = params["dry_run"].as_bool().unwrap_or(false);
        let unchanged = existing_index.is_some_and(|index| results[index] == record);
        if !unchanged {
            match existing_index {
                Some(index) => results[index] = record.clone(),
                None => {
                    let insert_at = results.partition_point(|existing| existing.id < record.id);
                    results.insert(insert_at, record.clone());
                }
            }
            let mut candidate = (*snapshot).clone();
            Arc::make_mut(&mut candidate.board).external_impedance_results = Arc::new(results);
            validate(&candidate).map_err(CommandError::InvalidParams)?;
            check_board_size(&candidate)?;
            if !dry_run {
                self.adopt_change(Arc::new(candidate), 0);
            }
        }
        let entry = format_result(&record, Some(setup), None, None);
        Ok(json!({
            "revision": self.revision(),
            "board": target.board,
            "dry_run": dry_run,
            "current_stack_revision": current_stack,
            "external_impedance_result": entry,
        }))
    }

    /// Remove one imported external impedance result from the addressed board.
    pub(crate) fn remove_external_impedance(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.resolve_board(params.get("board").and_then(Value::as_str))?;
        let id = parse_uuid(&params["id"], "id")?;
        let mut results = (*snapshot.board.external_impedance_results).clone();
        let index = results
            .iter()
            .position(|existing| existing.id == id)
            .ok_or_else(|| CommandError::NotFound(format!("unknown external impedance result `{id}`")))?;
        let removed = results.remove(index);
        let dry_run = params["dry_run"].as_bool().unwrap_or(false);
        let mut candidate = (*snapshot).clone();
        Arc::make_mut(&mut candidate.board).external_impedance_results = Arc::new(results);
        validate(&candidate).map_err(CommandError::InvalidParams)?;
        check_board_size(&candidate)?;
        if !dry_run {
            self.adopt_change(Arc::new(candidate), 0);
        }
        let setup = snapshot.board.setup.as_ref();
        let entry = format_result(&removed, setup, None, None);
        Ok(json!({
            "revision": self.revision(),
            "board": target.board,
            "dry_run": dry_run,
            "removed": entry,
        }))
    }

    /// Inspect imported external impedance results on the addressed board, optionally filtering
    /// to one `id` and/or comparing against a requested `target` band. Read-only.
    pub(crate) fn inspect_external_impedance_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target_board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let filter_id = match params.get("id") {
            None => None,
            Some(value) => Some(parse_uuid(value, "id")?),
        };
        let target_band = match params.get("target") {
            None => None,
            Some(value) => Some(parse_target(value).map_err(|msg| CommandError::InvalidParams(format!("`target`: {msg}")))?),
        };
        let error_bound = match params.get("error_bound_millionths") {
            None => None,
            Some(value) => Some(parse_error_bound(value).map_err(|msg| CommandError::InvalidParams(format!("`error_bound_millionths`: {msg}")))?),
        };
        if target_band.is_none() && error_bound.is_some() {
            return Err(CommandError::InvalidParams("`error_bound_millionths` requires `target`".into()));
        }
        let setup = project.board.setup.as_ref();
        let current_stack_revision = setup.map(stack_revision);
        let records = &project.board.external_impedance_results;
        let selected: Vec<&ExternalImpedanceResult> = if let Some(id) = filter_id {
            let found = records
                .iter()
                .find(|record| record.id == id)
                .ok_or_else(|| CommandError::NotFound(format!("unknown external impedance result `{id}`")))?;
            vec![found]
        } else {
            records.iter().collect()
        };
        let mut imported_count = 0usize;
        let mut stale_count = 0usize;
        let mut formatted = Vec::with_capacity(selected.len());
        for record in selected {
            let entry = format_result(record, setup, target_band, error_bound);
            if entry["status"] == "imported" {
                imported_count += 1;
            } else {
                stale_count += 1;
            }
            formatted.push(entry);
        }
        Ok(json!({
            "revision": self.revision(),
            "external_impedance": {
                "version": REPORT_VERSION,
                "board": target_board.board,
                "current_stack_revision": current_stack_revision,
                "counts": {
                    "total": formatted.len(),
                    "imported": imported_count,
                    "stale": stale_count,
                },
                "results": formatted,
            }
        }))
    }
}
